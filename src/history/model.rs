//! What History knows about each show. The names are those in `history.json`, which the C# app
//! can still read.

use std::path::Path;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Deserializer, Serialize};

use crate::{moment, sonarr};

/// Older files hold `null` where there is no text or list.
fn or_default<'de, D: Deserializer<'de>, T: Default + Deserialize<'de>>(
    source: D,
) -> Result<T, D::Error> {
    Ok(Option::deserialize(source)?.unwrap_or_default())
}

/// Numbers of Sonarr are written as text.
mod number {
    use super::*;

    pub fn serialize<S: serde::Serializer>(value: &Option<i32>, out: S) -> Result<S::Ok, S::Error> {
        value.map(|number| number.to_string()).serialize(out)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(source: D) -> Result<Option<i32>, D::Error> {
        let text = Option::<String>::deserialize(source)?;
        Ok(text.and_then(|text| text.trim().parse().ok()))
    }
}

/// Settings for one show or season that take the place of the general ones. Empty means that the
/// general ones apply.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Overrides {
    pub dubs: Vec<String>,
    pub subs: Vec<String>,
    pub quality: String,
    pub folder: String,
}

impl Overrides {
    /// These settings, and those of `wider` for everything that is not set here.
    pub fn or(self, wider: &Overrides) -> Overrides {
        let list = |own: Vec<String>, other: &Vec<String>| match own.is_empty() {
            true => other.clone(),
            false => own,
        };
        let text = |own: String, other: &String| match own.is_empty() {
            true => other.clone(),
            false => own,
        };
        Overrides {
            dubs: list(self.dubs, &wider.dubs),
            subs: list(self.subs, &wider.subs),
            quality: text(self.quality, &wider.quality),
            folder: text(self.folder, &wider.folder),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Series {
    #[serde(rename = "SeriesId", deserialize_with = "or_default")]
    pub id: String,
    #[serde(rename = "SeriesTitle", deserialize_with = "or_default")]
    pub title: String,
    #[serde(rename = "SeriesDescription", deserialize_with = "or_default")]
    pub description: String,
    #[serde(rename = "ThumbnailImageUrl", deserialize_with = "or_default")]
    pub cover: String,
    #[serde(rename = "Seasons", deserialize_with = "or_default")]
    pub seasons: Vec<Season>,
    #[serde(rename = "HistorySeriesAddDate", with = "moment::option")]
    pub added: Option<DateTime<Utc>>,
    #[serde(rename = "SeriesType")]
    pub kind: u8,
    #[serde(rename = "SeriesStreamingService", deserialize_with = "or_default")]
    pub service: String,
    #[serde(rename = "HasNewEpisodes")]
    pub has_new_episodes: bool,
    #[serde(rename = "DownloadedEpisodes")]
    pub downloaded_episodes: usize,
    #[serde(rename = "TotalEpisodes")]
    pub total_episodes: usize,
    #[serde(
        rename = "HistorySeriesDubLangOverride",
        deserialize_with = "or_default"
    )]
    pub dubs_override: Vec<String>,
    #[serde(
        rename = "HistorySeriesSoftSubsOverride",
        deserialize_with = "or_default"
    )]
    pub subs_override: Vec<String>,
    #[serde(
        rename = "HistorySeriesVideoQualityOverride",
        deserialize_with = "or_default"
    )]
    pub quality_override: String,
    #[serde(rename = "SeriesDownloadPath", deserialize_with = "or_default")]
    pub folder_override: String,
    #[serde(rename = "SonarrSeriesId", with = "number")]
    pub sonarr_id: Option<i32>,
    #[serde(rename = "SonarrTvDbId", with = "number")]
    pub tvdb_id: Option<i32>,
    #[serde(rename = "SonarrSlugTitle", deserialize_with = "or_default")]
    pub sonarr_slug: String,
    /// `Today`, a date such as `31.12.2026`, or empty.
    #[serde(rename = "SonarrNextAirDate", deserialize_with = "or_default")]
    pub next_air_date: String,
    /// The user chose the series in Sonarr, or said that there is none.
    #[serde(
        rename = "SonarrMatchChosen",
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub sonarr_is_chosen: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Season {
    #[serde(rename = "SeasonId", deserialize_with = "or_default")]
    pub id: String,
    #[serde(rename = "SeasonTitle", deserialize_with = "or_default")]
    pub title: String,
    #[serde(rename = "SeasonNum", deserialize_with = "or_default")]
    pub number: String,
    #[serde(rename = "EpisodesList", deserialize_with = "or_default")]
    pub episodes: Vec<Episode>,
    #[serde(rename = "SpecialSeason")]
    pub is_special: bool,
    #[serde(rename = "DownloadedEpisodes")]
    pub downloaded_episodes: usize,
    #[serde(
        rename = "HistorySeasonDubLangOverride",
        deserialize_with = "or_default"
    )]
    pub dubs_override: Vec<String>,
    #[serde(
        rename = "HistorySeasonSoftSubsOverride",
        deserialize_with = "or_default"
    )]
    pub subs_override: Vec<String>,
    #[serde(
        rename = "HistorySeasonVideoQualityOverride",
        deserialize_with = "or_default"
    )]
    pub quality_override: String,
    #[serde(rename = "SeasonDownloadPath", deserialize_with = "or_default")]
    pub folder_override: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Episode {
    #[serde(rename = "EpisodeId", deserialize_with = "or_default")]
    pub id: String,
    #[serde(rename = "EpisodeTitle", deserialize_with = "or_default")]
    pub title: String,
    #[serde(rename = "EpisodeDescription", deserialize_with = "or_default")]
    pub description: String,
    /// The number as it is shown, such as `13.5`, `11-12` or `OVA`.
    #[serde(rename = "Episode", deserialize_with = "or_default")]
    pub label: String,
    #[serde(rename = "EpisodeSeasonNum", deserialize_with = "or_default")]
    pub season_number: String,
    #[serde(rename = "SpecialEpisode")]
    pub is_special: bool,
    /// A `*` at the end marks an audio description.
    #[serde(
        rename = "HistoryEpisodeAvailableDubLang",
        deserialize_with = "or_default"
    )]
    pub available_dubs: Vec<String>,
    #[serde(
        rename = "HistoryEpisodeAvailableSoftSubs",
        deserialize_with = "or_default"
    )]
    pub available_subs: Vec<String>,
    #[serde(rename = "DownloadedDubLang", deserialize_with = "or_default")]
    pub downloaded_dubs: Vec<String>,
    #[serde(rename = "DownloadedSoftSubs", deserialize_with = "or_default")]
    pub downloaded_subs: Vec<String>,
    #[serde(rename = "IsEpisodeAvailableOnStreamingService")]
    pub is_available: bool,
    #[serde(rename = "ThumbnailImageUrl", deserialize_with = "or_default")]
    pub thumbnail: String,
    #[serde(rename = "WasDownloaded")]
    pub was_downloaded: bool,
    /// 0 if it is not known.
    #[serde(rename = "DurationMs")]
    pub duration_ms: i32,
    #[serde(rename = "SonarrEpisodeId", with = "number")]
    pub sonarr_id: Option<i32>,
    #[serde(rename = "SonarrEpisodeNumber", with = "number")]
    pub sonarr_number: Option<i32>,
    #[serde(rename = "SonarrSeasonNumber", with = "number")]
    pub sonarr_season: Option<i32>,
    #[serde(rename = "SonarrAbsolutNumber", with = "number")]
    pub sonarr_absolute_number: Option<i32>,
    #[serde(rename = "SonarrHasFile")]
    pub sonarr_has_file: bool,
    #[serde(rename = "SonarrIsMonitored")]
    pub sonarr_is_monitored: bool,
    /// The user chose the episode in Sonarr, or said that there is none.
    #[serde(
        rename = "SonarrMatchChosen",
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub sonarr_is_chosen: bool,
}

/// One finished download.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct Download {
    #[serde(alias = "episodeId", deserialize_with = "or_default")]
    pub episode_id: String,
    #[serde(alias = "seriesId", deserialize_with = "or_default")]
    pub series_id: String,
    #[serde(alias = "seriesTitle", deserialize_with = "or_default")]
    pub series_title: String,
    #[serde(alias = "episodeTitle", deserialize_with = "or_default")]
    pub episode_title: String,
    #[serde(alias = "seasonNumber")]
    pub season_number: i32,
    #[serde(alias = "episodeNumber")]
    pub episode_number: i32,
    #[serde(alias = "episode")]
    pub episode: Option<String>,
    #[serde(alias = "audioLanguage", deserialize_with = "or_default")]
    pub audio_language: String,
    #[serde(alias = "audioLanguages", deserialize_with = "or_default")]
    pub audio_languages: Vec<String>,
    #[serde(alias = "subtitleLanguages", deserialize_with = "or_default")]
    pub subtitle_languages: Vec<String>,
    #[serde(alias = "downloadedAt", with = "moment")]
    pub downloaded_at: DateTime<Utc>,
    #[serde(alias = "outputPath", deserialize_with = "or_default")]
    pub output_path: String,
    #[serde(alias = "fileSizeBytes")]
    pub file_size_bytes: i64,
}

impl Download {
    /// Whether the file contains all of these languages.
    pub fn has(&self, dubs: &[String], subs: &[String]) -> bool {
        let is_in = |locales: &[String], locale: &String| {
            locales
                .iter()
                .any(|known| known.eq_ignore_ascii_case(locale))
        };
        let recorded = match self.audio_languages.is_empty() {
            true => std::slice::from_ref(&self.audio_language),
            false => &self.audio_languages,
        };
        dubs.iter().all(|dub| is_in(recorded, dub))
            && subs.iter().all(|sub| is_in(&self.subtitle_languages, sub))
    }

    pub fn file_exists(&self) -> bool {
        !self.output_path.trim().is_empty() && Path::new(&self.output_path).is_file()
    }
}

/// Numbers used in `SeriesType`.
pub const SHOW: u8 = 1;
const ARTIST: u8 = 3;

impl Series {
    pub fn is_artist(&self) -> bool {
        self.kind == ARTIST
    }

    pub fn season(&self, id: &str) -> Option<&Season> {
        self.seasons.iter().find(|season| season.id == id)
    }

    pub fn episodes(&self) -> impl Iterator<Item = &Episode> {
        self.seasons.iter().flat_map(|season| &season.episodes)
    }

    pub fn episodes_mut(&mut self) -> impl Iterator<Item = &mut Episode> {
        self.seasons
            .iter_mut()
            .flat_map(|season| &mut season.episodes)
    }

    pub fn overrides(&self) -> Overrides {
        Overrides {
            dubs: self.dubs_override.clone(),
            subs: self.subs_override.clone(),
            quality: self.quality_override.clone(),
            folder: self.folder_override.clone(),
        }
    }

    pub fn count(&mut self) {
        for season in &mut self.seasons {
            let downloaded = season.episodes.iter().filter(|e| e.was_downloaded);
            season.downloaded_episodes = downloaded.count();
        }
        self.total_episodes = self.episodes().count();
        self.downloaded_episodes = self.episodes().filter(|e| e.was_downloaded).count();
        let mut episodes = self.episodes();
        let has_new = episodes.any(|e| e.is_available && !e.was_downloaded);
        drop(episodes);
        self.has_new_episodes = has_new;
    }

    pub fn link(&mut self, series: &sonarr::Series) {
        self.sonarr_id = Some(series.id);
        self.tvdb_id = Some(series.tvdb_id);
        self.sonarr_slug = series.title_slug.clone();
    }

    pub fn episode_mut(&mut self, season: &str, episode: &str) -> Option<&mut Episode> {
        let seasons = self.seasons.iter_mut().filter(|item| item.id == season);
        let mut episodes = seasons.flat_map(|season| &mut season.episodes);
        episodes.find(|item| item.id == episode)
    }

    /// Links the show to this series, or to none. Matches in another series say nothing about it.
    pub fn change_link(&mut self, series: Option<&sonarr::Series>) {
        if self.sonarr_id != series.map(|series| series.id) {
            for episode in self.episodes_mut() {
                episode.unlink();
                episode.sonarr_is_chosen = false;
            }
            self.sonarr_id = None;
            self.tvdb_id = None;
            self.sonarr_slug.clear();
            self.next_air_date.clear();
        }
        if let Some(series) = series {
            self.link(series);
        }
    }

    /// Whether the user said that Sonarr does not have this show.
    pub fn is_kept_out_of_sonarr(&self) -> bool {
        self.sonarr_is_chosen && self.sonarr_id.is_none()
    }
}

impl Season {
    pub fn overrides(&self) -> Overrides {
        Overrides {
            dubs: self.dubs_override.clone(),
            subs: self.subs_override.clone(),
            quality: self.quality_override.clone(),
            folder: self.folder_override.clone(),
        }
    }
}

impl Episode {
    pub fn link(&mut self, episode: &sonarr::Episode) {
        self.sonarr_id = Some(episode.id);
        self.sonarr_number = Some(episode.episode_number);
        self.sonarr_season = Some(episode.season_number);
        self.sonarr_absolute_number = episode.absolute_episode_number;
        self.sonarr_has_file = episode.has_file;
        self.sonarr_is_monitored = episode.monitored;
        // Crunchyroll sometimes gives a special a plain number. TVDB knows better.
        self.is_special |= episode.season_number == 0;
    }

    pub fn unlink(&mut self) {
        self.sonarr_id = None;
        self.sonarr_number = None;
        self.sonarr_season = None;
        self.sonarr_absolute_number = None;
        self.sonarr_has_file = false;
        self.sonarr_is_monitored = false;
    }

    /// The number in Sonarr, as `S01E05`.
    pub fn sonarr_label(&self) -> Option<String> {
        let (season, episode) = (self.sonarr_season?, self.sonarr_number?);
        Some(format!("S{season:02}E{episode:02}"))
    }

    /// Notes what was downloaded, together with what was there before.
    pub fn add_download(&mut self, dubs: &[String], subs: &[String]) {
        self.was_downloaded = true;
        add_new(&mut self.downloaded_dubs, dubs);
        add_new(&mut self.downloaded_subs, subs);
    }

    /// Whether a downloaded episode lacks a language that is wanted.
    pub fn is_incomplete(&self, wanted: &Overrides) -> bool {
        let lacks = |wanted: &[String], downloaded: &[String]| {
            wanted
                .iter()
                .any(|locale| !has_language(downloaded, locale))
        };
        self.was_downloaded
            && (lacks(&wanted.dubs, &self.downloaded_dubs)
                || lacks(&wanted.subs, &self.downloaded_subs))
    }

    /// Whether a downloaded episode lacks a wanted language that Crunchyroll has by now.
    pub fn lacks_available(&self, wanted: &Overrides) -> bool {
        let of = |wanted: &[String], available: &[String]| {
            let is_available = |locale: &&String| has_language(available, locale);
            wanted.iter().filter(is_available).cloned().collect()
        };
        self.is_incomplete(&Overrides {
            dubs: of(&wanted.dubs, &self.available_dubs),
            subs: of(&wanted.subs, &self.available_subs),
            ..Overrides::default()
        })
    }
}

fn without_mark(locale: &str) -> &str {
    locale.strip_suffix('*').unwrap_or(locale)
}

/// Whether a language is in the list, with or without its audio description.
pub fn has_language(locales: &[String], wanted: &str) -> bool {
    let wanted = without_mark(wanted);
    let same = |locale: &String| without_mark(locale).eq_ignore_ascii_case(wanted);
    locales.iter().any(same)
}

/// Adds the languages that are not in the list yet. Empty ones are left out.
pub fn add_new(locales: &mut Vec<String>, more: &[String]) {
    for locale in more.iter().filter(|locale| !locale.trim().is_empty()) {
        if !locales
            .iter()
            .any(|known| known.eq_ignore_ascii_case(locale))
        {
            locales.push(locale.clone());
        }
    }
}
