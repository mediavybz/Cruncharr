//! Series, seasons and episodes, in the form the rest of the app and its API use.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

fn is_none<T>(value: &Option<T>) -> bool {
    value.is_none()
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Series {
    pub id: String,
    /// `series`, `movie_listing`, or `episode` for a single episode found by a search.
    pub content_type: String,
    pub title: String,
    /// The show an episode belongs to.
    #[serde(skip_serializing_if = "is_none")]
    pub series_id: Option<String>,
    #[serde(skip_serializing_if = "is_none")]
    pub series_title: Option<String>,
    #[serde(skip_serializing_if = "is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "is_none")]
    pub cover_art_url: Option<String>,
    #[serde(skip_serializing_if = "is_none")]
    pub thumbnail_url: Option<String>,
    pub images: Vec<String>,
    pub seasons: Vec<Season>,
    pub audio_locales: Vec<String>,
    pub maturity_ratings: Vec<String>,
    #[serde(skip_serializing_if = "is_none")]
    pub episode_count: Option<i32>,
    pub on_crunchyroll: bool,
    /// The day a season starts, as `2026-10-04`.
    #[serde(skip_serializing_if = "is_none")]
    pub start_date: Option<String>,
    #[serde(skip_serializing_if = "is_none")]
    pub next_episode_number: Option<i32>,
    #[serde(skip_serializing_if = "is_none")]
    pub next_air_utc: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Season {
    pub id: String,
    pub title: String,
    pub season_number: i32,
    #[serde(skip_serializing_if = "is_none")]
    pub identifier: Option<String>,
    pub episodes: Vec<Episode>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Episode {
    pub is_music_video: bool,
    #[serde(skip_serializing_if = "is_none")]
    pub video_quality: Option<String>,
    pub id: String,
    /// The id of the version in the original language.
    pub guid: String,
    pub title: String,
    pub series_title: String,
    #[serde(skip_serializing_if = "is_none")]
    pub series_id: Option<String>,
    #[serde(skip_serializing_if = "is_none")]
    pub season_title: Option<String>,
    #[serde(skip_serializing_if = "is_none")]
    pub season_id: Option<String>,
    /// 0 for specials, and for episodes that were queued without a season.
    pub season_number: i32,
    pub episode_number: i32,
    #[serde(skip_serializing_if = "is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "is_none")]
    pub thumbnail_url: Option<String>,
    #[serde(skip_serializing_if = "is_none")]
    pub cover_art_url: Option<String>,
    pub images: Vec<String>,
    pub locale: String,
    pub is_premium: bool,
    #[serde(skip_serializing_if = "is_none")]
    pub release_date: Option<String>,
    #[serde(skip_serializing_if = "is_none")]
    pub versions: Option<Vec<EpisodeVersion>>,
    pub audio_locale: String,
    pub subtitle_locales: Vec<String>,
    #[serde(skip_serializing_if = "is_none")]
    pub identifier: Option<String>,
    /// The number as it is shown, such as `13.5`, `11-12` or `OVA`.
    #[serde(skip_serializing_if = "is_none")]
    pub episode: Option<String>,
    pub duration_ms: i64,
    #[serde(skip_serializing_if = "is_none")]
    pub selected_dubs: Option<Vec<String>>,
    #[serde(skip_serializing_if = "is_none")]
    pub selected_subs: Option<Vec<String>>,
}

impl Default for Episode {
    fn default() -> Self {
        Self {
            is_music_video: false,
            video_quality: None,
            id: String::new(),
            guid: String::new(),
            title: String::new(),
            series_title: String::new(),
            series_id: None,
            season_title: None,
            season_id: None,
            season_number: 0,
            episode_number: 0,
            description: None,
            thumbnail_url: None,
            cover_art_url: None,
            images: Vec::new(),
            locale: "ja-JP".into(),
            is_premium: false,
            release_date: None,
            versions: None,
            audio_locale: "ja-JP".into(),
            subtitle_locales: Vec::new(),
            identifier: None,
            episode: None,
            duration_ms: 0,
            selected_dubs: None,
            selected_subs: None,
        }
    }
}

/// The same episode in another language. Crunchyroll gives each its own id and season.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct EpisodeVersion {
    #[serde(alias = "audio_locale")]
    pub audio_locale: String,
    pub guid: String,
    #[serde(
        rename = "media_guid",
        alias = "mediaGuid",
        skip_serializing_if = "is_none"
    )]
    pub media_guid: Option<String>,
    pub original: bool,
    #[serde(alias = "season_guid")]
    pub season_guid: String,
    #[serde(skip_serializing_if = "is_none")]
    pub roles: Option<Vec<String>>,
}

impl EpisodeVersion {
    /// Whether a narrator describes the picture. Such a version is never the dub that is meant by
    /// a language.
    pub fn is_description(&self) -> bool {
        let mut roles = self.roles.iter().flatten();
        roles.any(|role| role.eq_ignore_ascii_case("description"))
    }
}
