//! Remembers which shows the user follows and what has been downloaded.

mod evidence;
mod file;
mod links;
mod matching;
mod model;
mod refresh;

use std::cmp::Ordering;
use std::collections::HashSet;
use std::sync::Arc;

use chrono::{Local, NaiveDate, Utc};

use crate::catalog;
use crate::config::{ConfigStore, Sorting};
use crate::crunchyroll::{numbering, Catalog};
use crate::sonarr::{Age, Identities, Sonarr};

use file::ListFile;
pub use links::{CurrentFiles, SeriesMatches};
pub use matching::is_film;
pub use model::{has_language, Download, Episode, Overrides, Season, Series};

pub struct History {
    config: Arc<ConfigStore>,
    sonarr: Arc<Sonarr>,
    identities: Arc<Identities>,
    catalog: Arc<Catalog>,
    shows: ListFile<Series>,
    downloads: ListFile<Download>,
}

/// Where an episode is in History.
#[derive(Debug, Clone, Copy)]
pub struct Place<'a> {
    pub series: &'a str,
    pub season: &'a str,
    pub episode: &'a str,
}

/// The languages a download contains.
pub struct Languages<'a> {
    pub dubs: &'a [String],
    pub subs: &'a [String],
}

impl History {
    pub fn new(
        config: Arc<ConfigStore>,
        sonarr: Arc<Sonarr>,
        identities: Arc<Identities>,
        catalog: Arc<Catalog>,
    ) -> Self {
        let folder = config.dir();
        Self {
            shows: ListFile::new(folder.join("history.json")),
            downloads: ListFile::new(folder.join("history-flat.json")),
            config,
            sonarr,
            identities,
            catalog,
        }
    }

    pub fn shows(&self) -> Result<Vec<Series>, String> {
        self.shows.read(<[Series]>::to_vec)
    }

    pub fn show(&self, id: &str) -> Result<Option<Series>, String> {
        self.shows
            .read(|shows| shows.iter().find(|show| show.id == id).cloned())
    }

    /// An episode, and the settings that apply to it.
    pub fn episode(&self, place: Place) -> Result<(Option<Episode>, Overrides), String> {
        self.shows.read(|shows| {
            let Some(show) = shows.iter().find(|show| show.id == place.series) else {
                return (None, Overrides::default());
            };
            let Some(season) = show.season(place.season) else {
                return (None, show.overrides());
            };
            let mut episodes = season.episodes.iter();
            let episode = episodes.find(|episode| episode.id == place.episode);
            (episode.cloned(), season.overrides().or(&show.overrides()))
        })
    }

    /// What is set for the show of an episode, which may have been queued by its id alone.
    pub fn overrides(&self, episode: &catalog::Episode) -> Result<Overrides, String> {
        let has_episode = |season: &&Season| {
            let mut episodes = season.episodes.iter();
            episodes.any(|known| known.id == episode.id)
        };
        self.shows.read(|shows| {
            let by_id = |show: &&Series| Some(&show.id) == episode.series_id.as_ref();
            let by_episode = |show: &&Series| show.seasons.iter().any(|s| has_episode(&s));
            let show = shows.iter().find(by_id);
            let Some(show) = show.or_else(|| shows.iter().find(by_episode)) else {
                return Overrides::default();
            };
            let season = show.season(episode.season_id.as_deref().unwrap_or_default());
            let season = season.or_else(|| show.seasons.iter().find(has_episode));
            let own = season.map(Season::overrides).unwrap_or_default();
            own.or(&show.overrides())
        })
    }

    /// The season that an episode of a show is listed in, if it is known.
    pub fn season_of(&self, series: &str, episode: &str) -> Result<Option<String>, String> {
        self.shows.read(|shows| {
            let show = shows.iter().find(|show| show.id == series)?;
            let has_episode = |season: &&Season| season.episodes.iter().any(|e| e.id == episode);
            let season = show.seasons.iter().find(has_episode)?;
            Some(season.id.clone())
        })
    }

    /// Adds episodes of one season, or updates them if they are known.
    pub fn update(&self, episodes: &[catalog::Episode]) -> Result<(), String> {
        self.shows.change(|shows| add_season(shows, episodes))
    }

    /// Without languages, the user says that nothing of the episode is missing.
    pub fn mark_downloaded(
        &self,
        place: Place,
        languages: Option<Languages>,
    ) -> Result<(), String> {
        let is_known = self.shows.change(|shows| {
            let Some(show) = shows.iter_mut().find(|show| show.id == place.series) else {
                return false;
            };
            let seasons = show.seasons.iter_mut();
            let mut episodes = seasons
                .filter(|season| season.id == place.season)
                .flat_map(|season| &mut season.episodes);
            let Some(episode) = episodes.find(|episode| episode.id == place.episode) else {
                return false;
            };
            match languages {
                Some(Languages { dubs, subs }) => episode.add_download(dubs, subs),
                None => {
                    episode.was_downloaded = true;
                    episode.downloaded_dubs = episode.available_dubs.clone();
                    episode.downloaded_subs = episode.available_subs.clone();
                }
            }
            show.count();
            true
        })?;
        if !is_known {
            tracing::warn!("Episode {} is not in History", place.episode);
        }
        Ok(())
    }

    /// Forgets a show and its downloads. The files stay.
    pub fn remove(&self, series_id: &str) -> Result<bool, String> {
        let is_removed = self.shows.change(|shows| {
            let before = shows.len();
            shows.retain(|show| show.id != series_id);
            shows.len() < before
        })?;
        self.downloads
            .change(|downloads| downloads.retain(|download| download.series_id != series_id))?;
        Ok(is_removed)
    }

    /// Forgets everything that Crunchyroll no longer has.
    pub fn remove_unavailable(&self) -> Result<(), String> {
        self.shows.change(|shows| {
            shows.iter_mut().for_each(remove_unavailable);
            shows.retain(|show| !show.seasons.is_empty());
        })
    }

    pub fn set_show_overrides(
        &self,
        series_id: &str,
        languages: Languages,
        quality: String,
    ) -> Result<(), String> {
        self.shows.change_saved(|shows| {
            let show = shows.iter_mut().find(|show| show.id == series_id);
            let show = show.ok_or("History series was not found.")?;
            show.dubs_override = distinct(languages.dubs);
            show.subs_override = distinct(languages.subs);
            show.quality_override = quality;
            Ok(())
        })
    }

    pub fn set_season_overrides(
        &self,
        season_id: &str,
        languages: Languages,
        quality: String,
    ) -> Result<(), String> {
        self.shows.change_saved(|shows| {
            let mut seasons = shows.iter_mut().flat_map(|show| &mut show.seasons);
            let season = seasons.find(|season| season.id == season_id);
            let season = season.ok_or("History season was not found.")?;
            season.dubs_override = distinct(languages.dubs);
            season.subs_override = distinct(languages.subs);
            season.quality_override = quality;
            Ok(())
        })
    }

    /// Orders the shows as the settings say.
    pub fn sort(&self) -> Result<(), String> {
        let order = self.config.get().history_page_properties.clone();
        self.shows.change(|shows| {
            shows.sort_by(|a, b| compare(a, b, order.selected_sorting, order.ascending))
        })
    }

    pub fn add_download(&self, download: Download) -> Result<(), String> {
        self.downloads.change(|downloads| {
            downloads.retain(|other| {
                other.episode_id != download.episode_id
                    || !other
                        .audio_language
                        .eq_ignore_ascii_case(&download.audio_language)
            });
            downloads.push(download);
        })
    }

    pub fn downloads(&self, skip: usize, most: usize) -> Result<Vec<Download>, String> {
        self.downloads
            .read(|downloads| downloads.iter().skip(skip).take(most).cloned().collect())
    }

    /// The episodes whose downloaded file is still where it was saved.
    pub fn local_files(&self) -> Result<HashSet<String>, String> {
        let downloads = self.downloads(0, usize::MAX)?;
        Ok(downloads
            .into_iter()
            .filter(|download| !download.episode_id.trim().is_empty() && download.file_exists())
            .map(|download| download.episode_id)
            .collect())
    }

    /// Whether there is a file of this episode, downloaded here or known to Sonarr.
    pub async fn is_downloaded(&self, episode_id: &str, language: &str) -> Result<bool, String> {
        let is_local = self.downloads(0, usize::MAX)?.iter().any(|download| {
            download.episode_id == episode_id
                && download.audio_language.eq_ignore_ascii_case(language)
                && download.file_exists()
        });
        if is_local {
            return Ok(true);
        }
        let mut shows = self.shows()?;
        shows.retain(|show| show.episodes().any(|episode| episode.id == episode_id));
        let files = self.current_files(&mut shows, Age::Now).await;
        match files.unavailable.values().next() {
            Some(reason) => Err(reason.clone()),
            None => Ok(files.episodes.contains(episode_id)),
        }
    }
}

fn distinct(locales: &[String]) -> Vec<String> {
    let mut found = Vec::new();
    model::add_new(&mut found, locales);
    found
}

fn add_season(shows: &mut Vec<Series>, episodes: &[catalog::Episode]) {
    let Some(first) = episodes.first() else {
        return;
    };
    let series_id = first.series_id.as_deref().unwrap_or_default();
    if series_id.is_empty() {
        return;
    }
    let position = shows.iter().position(|show| show.id == series_id);
    let position = position.unwrap_or_else(|| {
        shows.push(Series {
            id: series_id.to_owned(),
            title: first.series_title.clone(),
            kind: model::SHOW,
            service: "Crunchyroll".into(),
            ..Series::default()
        });
        shows.len() - 1
    });
    let show = &mut shows[position];
    show.added.get_or_insert_with(Utc::now);
    // The picture of an episode is no cover. It stays empty until the show itself is loaded.
    if show.cover.is_empty() {
        show.cover = first.cover_art_url.clone().unwrap_or_default();
    }

    let season_id = first.season_id.as_deref().unwrap_or_default();
    let known = show
        .seasons
        .iter()
        .position(|season| season.id == season_id);
    let known = known.unwrap_or_else(|| {
        show.seasons.push(Season {
            id: season_id.to_owned(),
            number: first.season_number.to_string(),
            ..Season::default()
        });
        show.seasons.len() - 1
    });
    let season = &mut show.seasons[known];
    season.title = first.season_title.clone().unwrap_or_default();
    season.is_special = matching::is_special_season_title(&season.title);
    for episode in episodes {
        if episode.season_id.as_deref().unwrap_or_default() != season_id {
            continue;
        }
        let known = season.episodes.iter().position(|e| e.id == episode.id);
        let known = known.unwrap_or_else(|| {
            season.episodes.push(Episode::default());
            season.episodes.len() - 1
        });
        update_episode(&mut season.episodes[known], episode);
    }
    sort_episodes(season);
    show.count();
}

fn update_episode(known: &mut Episode, episode: &catalog::Episode) {
    let number = Some(episode.episode_number).filter(|number| *number > 0);
    known.id = episode.id.clone();
    known.title = episode.title.clone();
    known.description = episode.description.clone().unwrap_or_default();
    known.label = label(episode, number);
    known.season_number = episode.season_number.to_string();
    known.is_special = numbering::is_special(episode.episode.as_deref(), number);
    known.is_available = true;
    known.thumbnail = episode.thumbnail_url.clone().unwrap_or_default();
    if episode.duration_ms > 0 {
        known.duration_ms = episode.duration_ms.try_into().unwrap_or(i32::MAX);
    }
    model::add_new(&mut known.available_dubs, &dubs(episode));
    model::add_new(&mut known.available_subs, &episode.subtitle_locales);
}

/// Labels such as `5.5`, `11-12` or `OVA` say more than the number. A code such as `FMI1` is only
/// another name for it.
fn label(episode: &catalog::Episode, number: Option<i32>) -> String {
    let given = episode.episode.as_deref().map(str::trim);
    let says_more = |label: &&str| {
        !label.is_empty()
            && (numbering::is_regular_number(label) || numbering::is_special(Some(label), number))
    };
    match (given.filter(says_more), number) {
        (Some(label), _) => label.to_owned(),
        (None, Some(number)) => number.to_string(),
        (None, None) => given.unwrap_or("0").to_owned(),
    }
}

fn dubs(episode: &catalog::Episode) -> Vec<String> {
    let versions = episode.versions.as_deref().unwrap_or_default();
    if versions.is_empty() {
        return vec![episode.audio_locale.clone()];
    }
    let with_locale = versions
        .iter()
        .filter(|version| !version.audio_locale.trim().is_empty());
    with_locale
        .map(|version| {
            let mut roles = version.roles.iter().flatten();
            match roles.any(|role| role.eq_ignore_ascii_case("description")) {
                true => format!("{}*", version.audio_locale),
                false => version.audio_locale.clone(),
            }
        })
        .collect()
}

/// A label such as `11-12` counts by its first number. Labels without a number come last.
fn place_of(label: &str) -> f64 {
    let number = |text: &str| text.trim().parse::<f64>().ok();
    let first_of_range = || {
        let (first, last) = label.split_once('-')?;
        number(last)?;
        number(first)
    };
    number(label).or_else(first_of_range).unwrap_or(f64::MAX)
}

fn sort_episodes(season: &mut Season) {
    season.episodes.sort_by(|a, b| {
        let places = place_of(&a.label).total_cmp(&place_of(&b.label));
        places.then_with(|| a.label.cmp(&b.label))
    });
}

fn remove_unavailable(show: &mut Series) {
    for season in &mut show.seasons {
        season.episodes.retain(|episode| episode.is_available);
        sort_episodes(season);
    }
    show.seasons.retain(|season| !season.episodes.is_empty());
    show.count();
}

/// `reversed` is what the page calls ascending.
fn compare(a: &Series, b: &Series, order: Sorting, reversed: bool) -> Ordering {
    let titles = || a.title.to_lowercase().cmp(&b.title.to_lowercase());
    match order {
        Sorting::SeriesTitle if reversed => titles().reverse(),
        Sorting::SeriesTitle => titles(),
        Sorting::NextAirDate => {
            let today = Local::now().date_naive();
            by_date(air_date(a, today), air_date(b, today), reversed).then_with(titles)
        }
        Sorting::HistorySeriesAddDate => {
            let day = |show: &Series| Some(show.added?.with_timezone(&Local).date_naive());
            by_date(day(a), day(b), reversed).then_with(titles)
        }
    }
}

/// Shows without a date come last either way.
fn by_date(a: Option<NaiveDate>, b: Option<NaiveDate>, reversed: bool) -> Ordering {
    match (a, b) {
        (Some(a), Some(b)) if reversed => b.cmp(&a),
        (Some(a), Some(b)) => a.cmp(&b),
        _ => b.is_some().cmp(&a.is_some()),
    }
}

/// A date in the past says nothing about the next episode.
fn air_date(show: &Series, today: NaiveDate) -> Option<NaiveDate> {
    let date = match show.next_air_date.as_str() {
        "Today" => Some(today),
        date => NaiveDate::parse_from_str(date, "%d.%m.%Y").ok(),
    };
    date.filter(|date| *date >= today)
}

#[cfg(test)]
mod tests;
