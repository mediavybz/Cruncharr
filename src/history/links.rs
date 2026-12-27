//! Connects the shows in History with their series in Sonarr.

use std::collections::{HashMap, HashSet};

use chrono::Utc;

use super::matching::{guess_episode, is_film, match_episodes};
use super::{History, Place, Series};
use crate::catalog;
use crate::sonarr::titles::TitleIndex;
use crate::sonarr::{self, Age};

/// How many shows were found in Sonarr.
#[derive(Debug, Default, PartialEq)]
pub struct SeriesMatches {
    pub shows: usize,
    pub matched: usize,
    pub in_sonarr: usize,
}

/// What Sonarr has at this moment.
#[derive(Default)]
pub struct CurrentFiles {
    /// Episodes on Crunchyroll whose file is in Sonarr.
    pub episodes: HashSet<String>,
    /// Series that could not be read, with the reason.
    pub unavailable: HashMap<i32, String>,
}

/// What the user says about a show or an episode in Sonarr.
#[derive(Debug, Clone, Copy)]
pub enum Choice<T> {
    /// Cruncharr finds it.
    Automatic,
    /// Sonarr does not have it.
    Nothing,
    This(T),
}

impl<T> Choice<T> {
    fn chosen(self) -> (Option<T>, bool) {
        match self {
            Self::Automatic => (None, false),
            Self::Nothing => (None, true),
            Self::This(target) => (Some(target), true),
        }
    }
}

impl History {
    /// Looks for the shows that are not linked yet. `renew` also updates the ids of the others.
    pub async fn link_shows(&self, renew: bool) -> Result<SeriesMatches, String> {
        if !self.sonarr.is_enabled() {
            return Ok(SeriesMatches::default());
        }
        let library = match self.sonarr.series().await {
            Ok(library) => library,
            Err(failure) => {
                tracing::warn!("Shows could not be matched with Sonarr: {failure}");
                return Ok(SeriesMatches::default());
            }
        };
        let index = TitleIndex::new(&library);
        let mut found = HashMap::new();
        let mut unverified = 0;
        for show in self.shows()? {
            let is_open = show.sonarr_id.is_none() && !show.sonarr_is_chosen;
            if !is_open || show.is_artist() {
                continue;
            }
            // The description of the show itself is not always loaded.
            let film = show.episodes().next().filter(|_| is_film(&show));
            let about = film.map_or("", |film| &film.description);
            let mut series = index.find(&show.title).cloned();
            if series.is_none() && !index.candidates_with(&show.title, about).is_empty() {
                // One show that cannot be checked must not keep the others from being linked.
                let resolved = self.identities.resolve(&show.id, &show.title, about);
                match resolved.await {
                    Ok(resolved) => series = resolved,
                    Err(failure) => {
                        unverified += 1;
                        tracing::warn!("{} could not be matched yet: {failure}", show.title);
                    }
                }
            }
            if let Some(series) = series {
                found.insert((show.id, show.title), series);
            }
        }
        if unverified > 0 {
            tracing::info!("{unverified} shows will be matched with Sonarr later");
        }

        self.shows.change(|shows| {
            let mut result = SeriesMatches {
                in_sonarr: library.len(),
                ..SeriesMatches::default()
            };
            for show in shows.iter_mut().filter(|show| !show.is_artist()) {
                let series = match show.sonarr_id {
                    None if show.sonarr_is_chosen => None,
                    None => found.get(&(show.id.clone(), show.title.clone())),
                    Some(id) if renew => library.iter().find(|series| series.id == id),
                    Some(_) => None,
                };
                if let Some(series) = series {
                    show.link(series);
                }
                result.shows += 1;
                result.matched += usize::from(show.sonarr_id.is_some());
            }
            result
        })
    }

    /// Links the episodes of a show to those of its series in Sonarr.
    pub async fn link_episodes(&self, series_id: &str, anew: bool) -> Result<(), String> {
        if !self.sonarr.is_enabled() {
            return Ok(());
        }
        let Some(show) = self.show(series_id)? else {
            return Ok(());
        };
        let Some(sonarr_id) = show.sonarr_id else {
            return Ok(());
        };
        let age = if anew { Age::Now } else { Age::Status };
        let episodes = self.sonarr.episodes(sonarr_id, age).await;
        let episodes = episodes.map_err(|failure| {
            tracing::warn!("{} could not be matched with Sonarr: {failure}", show.title);
            "Could not load Sonarr episodes. Existing matches were preserved."
        })?;
        if episodes.is_empty() {
            return Err("Sonarr returned no episodes. Existing matches were preserved.".into());
        }
        // Only a film is looked for by its name without that of the show.
        let mut sonarr_title = String::new();
        if is_film(&show) {
            let library = self.sonarr.series().await.map_err(|e| e.to_string())?;
            let series = library.iter().find(|series| series.id == sonarr_id);
            sonarr_title = series.map_or_else(String::new, |series| series.title.clone());
        }
        self.shows.change(|shows| {
            let Some(show) = shows.iter_mut().find(|show| show.id == series_id) else {
                return Ok(());
            };
            if show.sonarr_id != Some(sonarr_id) {
                return Err(
                    "The Sonarr series match changed. Please retry episode matching.".into(),
                );
            }
            show.next_air_date = next_air_date(&episodes);
            match_episodes(show, &episodes, &sonarr_title, anew);
            Ok(())
        })?
    }

    /// The series and the episode in Sonarr, as far as Sonarr has them. An error means that they
    /// are linked, but cannot be read now.
    pub async fn find_in_sonarr(
        &self,
        episode: &catalog::Episode,
    ) -> Result<(Option<sonarr::Series>, Option<sonarr::Episode>), String> {
        let show_id = episode.series_id.as_deref().unwrap_or_default();
        let show = self.show(show_id)?.filter(|show| show.sonarr_is_chosen);
        let chosen_series = show.as_ref().map(|show| show.sonarr_id);
        if chosen_series == Some(None) {
            return Ok((None, None));
        }
        let link = || -> Result<_, String> {
            let show = self.show(show_id)?;
            let known = show.as_ref().and_then(|show| {
                // A dub is listed under the id of its original version.
                let ids = [&episode.id, &episode.guid];
                show.episodes().find(|known| ids.contains(&&known.id))
            });
            Ok(known.map(|known| {
                (
                    show.as_ref().and_then(|show| show.sonarr_id),
                    known.sonarr_id,
                )
            }))
        };
        if let Some((Some(_), None)) = link()? {
            // Sonarr may have learned about it since. The other episodes help to recognize it.
            if let Err(reason) = self.link_episodes(show_id, false).await {
                tracing::warn!("{} could not be linked: {reason}", episode.id);
            }
        }
        if let Some((Some(series_id), Some(episode_id))) = link()? {
            if let Some(found) = self.linked(series_id, episode_id).await? {
                return Ok(found);
            }
        }

        let guess = async {
            let series = match chosen_series {
                Some(id) => {
                    let library = self.sonarr.series().await?;
                    let mut library = library.iter();
                    library.find(|series| Some(series.id) == id).cloned()
                }
                None => self.identities.resolve_show_of(episode).await?,
            };
            let Some(series) = series else {
                return Ok((None, None));
            };
            let episodes = self.sonarr.episodes(series.id, Age::Names).await?;
            let found = guess_episode(episode, &episodes).cloned();
            Ok((Some(series), found))
        };
        let guess: Result<_, crate::http::Failure> = guess.await;
        Ok(guess.unwrap_or_else(|failure| {
            tracing::warn!("{} gets no names from Sonarr: {failure}", episode.id);
            (None, None)
        }))
    }

    /// Reads a linked episode. Returns nothing if Sonarr no longer has it.
    async fn linked(
        &self,
        series_id: i32,
        episode_id: i32,
    ) -> Result<Option<(Option<sonarr::Series>, Option<sonarr::Episode>)>, String> {
        let library = self.sonarr.series().await?;
        let Some(series) = library.iter().find(|series| series.id == series_id) else {
            return Ok(None);
        };
        // The list may be older than the episode.
        for age in [Age::Names, Age::Now] {
            let episodes = self.sonarr.episodes(series_id, age).await?;
            if let Some(found) = episodes.iter().find(|episode| episode.id == episode_id) {
                return Ok(Some((Some(series.clone()), Some(found.clone()))));
            }
        }
        Ok(None)
    }

    /// Links a show to the series it was requested in.
    pub fn set_sonarr_series(
        &self,
        series_id: &str,
        series: &sonarr::Series,
    ) -> Result<(), String> {
        self.shows.change_saved(|shows| {
            if let Some(show) = shows.iter_mut().find(|show| show.id == series_id) {
                show.sonarr_is_chosen &= show.sonarr_id.is_some();
                show.change_link(Some(series));
            }
            Ok(())
        })
    }

    /// Links a show as the user says. Later matching does not change it.
    pub fn choose_series(
        &self,
        show_id: &str,
        choice: Choice<&sonarr::Series>,
    ) -> Result<(), String> {
        let (series, is_chosen) = choice.chosen();
        self.shows.change_saved(|shows| {
            let show = shows.iter_mut().find(|show| show.id == show_id);
            let show = show.ok_or("This series is not in History.")?;
            show.change_link(series);
            show.sonarr_is_chosen = is_chosen;
            Ok(())
        })
    }

    /// Links an episode as the user says. Later matching does not change it.
    pub async fn choose_episode(
        &self,
        place: Place<'_>,
        choice: Choice<i32>,
    ) -> Result<(), String> {
        let series = self.show(place.series)?.and_then(|show| show.sonarr_id);
        let series = series.ok_or("This series is not matched with Sonarr.")?;
        let targets = self.sonarr.episodes(series, Age::Now).await?;
        let (id, is_chosen) = choice.chosen();
        let target = targets.iter().find(|target| Some(target.id) == id);
        if id.is_some() && target.is_none() {
            return Err("Sonarr no longer has this episode.".into());
        }
        self.shows.change_saved(|shows| {
            let is_same =
                |show: &&mut Series| show.id == place.series && show.sonarr_id == Some(series);
            let show = shows.iter_mut().find(is_same);
            let episode = show.and_then(|show| show.episode_mut(place.season, place.episode));
            let episode = episode.ok_or("This episode is not in History.")?;
            match target {
                Some(target) => episode.link(target),
                None => episode.unlink(),
            }
            episode.sonarr_is_chosen = is_chosen;
            Ok(())
        })?;
        match is_chosen {
            true => Ok(()),
            false => self.link_episodes(place.series, false).await,
        }
    }

    /// Whether the user said that the show of this episode is not in Sonarr.
    pub fn is_kept_out_of_sonarr(&self, episode: &catalog::Episode) -> Result<bool, String> {
        let is_same = |show: &Series| match episode.series_id.as_deref() {
            Some(id) if !id.is_empty() => show.id == id,
            _ => show.episodes().any(|known| known.id == episode.id),
        };
        self.shows.read(|shows| {
            let mut shows = shows.iter().filter(|show| show.is_kept_out_of_sonarr());
            shows.any(is_same)
        })
    }

    /// Asks Sonarr which episodes it has. The answer also brings the next air date and what is
    /// monitored up to date in `shows`, which is a copy.
    pub async fn current_files(&self, shows: &mut [Series], age: Age) -> CurrentFiles {
        let mut files = CurrentFiles::default();
        if !self.sonarr.is_enabled() {
            return files;
        }
        for show in shows {
            let Some(sonarr_id) = show.sonarr_id else {
                continue;
            };
            let episodes = match self.sonarr.episodes(sonarr_id, age).await {
                Ok(episodes) => episodes,
                Err(failure) => {
                    if files.unavailable.is_empty() {
                        tracing::warn!("Sonarr's files could not be read: {failure}");
                    }
                    show.next_air_date.clear();
                    files.unavailable.insert(sonarr_id, failure.to_string());
                    continue;
                }
            };
            show.next_air_date = next_air_date(&episodes);
            let by_id: HashMap<_, _> = episodes.iter().map(|e| (Some(e.id), e)).collect();
            for episode in show.episodes_mut() {
                let Some(current) = by_id.get(&episode.sonarr_id) else {
                    continue;
                };
                episode.sonarr_is_monitored = current.monitored;
                if current.has_file && !episode.id.trim().is_empty() {
                    files.episodes.insert(episode.id.clone());
                }
            }
        }
        files
    }

    /// Notes which episodes Sonarr has and monitors.
    pub async fn refresh_file_status(&self) -> Result<(), String> {
        let mut current = self.shows()?;
        let files = self.current_files(&mut current, Age::Now).await;
        let monitored: HashMap<_, _> = current
            .iter()
            .filter(|show| {
                !show
                    .sonarr_id
                    .is_some_and(|id| files.unavailable.contains_key(&id))
            })
            .flat_map(Series::episodes)
            .filter_map(|episode| Some((episode.sonarr_id?, episode.sonarr_is_monitored)))
            .collect();
        self.shows.change_saved(|shows| {
            for episode in shows.iter_mut().flat_map(Series::episodes_mut) {
                let id = episode.sonarr_id;
                if let Some(is_monitored) = id.and_then(|id| monitored.get(&id)) {
                    episode.sonarr_has_file = files.episodes.contains(&episode.id);
                    episode.sonarr_is_monitored = *is_monitored;
                }
            }
            Ok(())
        })
    }
}

fn next_air_date(episodes: &[sonarr::Episode]) -> String {
    let today = Utc::now().date_naive();
    let dates = episodes.iter().filter_map(|episode| episode.air_date_utc);
    let next = dates
        .map(|date| date.date_naive())
        .filter(|date| *date >= today)
        .min();
    match next {
        Some(date) if date == today => "Today".into(),
        Some(date) => date.format("%d.%m.%Y").to_string(),
        None => String::new(),
    }
}
