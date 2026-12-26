//! Shows in the calendar which episodes the user has.

use std::collections::HashMap;
use std::sync::Arc;

use serde::Serialize;

use super::Entry;
use crate::config::Config;
use crate::crunchyroll::Release;
use crate::history;

/// The ids an episode and its season have in every language.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Ids {
    pub seasons: Vec<String>,
    pub episodes: Vec<String>,
}

impl Ids {
    pub fn of(release: &Release) -> Self {
        let details = &release.details;
        let original = details.versions.iter().find(|version| version.original);
        let seasons = original.map(|version| version.season_guid.clone());
        let versions = details.versions.iter().map(|version| version.guid.clone());
        let not_empty = |ids: Vec<String>| {
            let ids = ids.into_iter().filter(|id| !id.trim().is_empty());
            ids.map(|id| id.to_lowercase()).collect()
        };
        Self {
            seasons: not_empty(
                seasons
                    .into_iter()
                    .chain([details.season_id.clone()])
                    .collect(),
            ),
            episodes: not_empty(versions.chain([release.id.clone()]).collect()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub enum Downloaded {
    /// The show is not in History.
    #[serde(rename = "None")]
    Unknown,
    #[serde(rename = "NotDownloaded")]
    No,
    #[serde(rename = "PartlyDownloaded")]
    Partly,
    #[serde(rename = "Downloaded")]
    Yes,
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Mark {
    is_in_history: bool,
    show_history_mark: bool,
    history_download_state: Downloaded,
}

/// History, ready to be compared with a whole week.
pub struct Marks {
    config: Arc<Config>,
    shows: HashMap<String, history::Series>,
}

impl Marks {
    pub fn new(config: Arc<Config>, shows: Vec<history::Series>) -> Self {
        let mut by_id = HashMap::new();
        if config.history.enabled {
            for show in shows {
                by_id.entry(show.id.to_lowercase()).or_insert(show);
            }
        }
        Self {
            config,
            shows: by_id,
        }
    }

    pub fn of(&self, entry: &Entry) -> Mark {
        let state = self.state(entry);
        Mark {
            is_in_history: state != Downloaded::Unknown,
            show_history_mark: self.config.calendar.show_history_mark,
            history_download_state: state,
        }
    }

    pub fn state(&self, entry: &Entry) -> Downloaded {
        let id = entry.series_id.as_deref().unwrap_or_default();
        let Some(show) = self.shows.get(&id.to_lowercase()) else {
            return Downloaded::Unknown;
        };
        let Some((season, episode)) = find(show, &entry.ids) else {
            return Downloaded::No;
        };
        let settings = &self.config.history;
        if !episode.was_downloaded {
            // Sonarr does not say which languages its file has, so it always counts as complete.
            return match settings.count_sonarr && episode.sonarr_has_file {
                true => Downloaded::Yes,
                false => Downloaded::No,
            };
        }
        let wanted = season
            .overrides()
            .or(&show.overrides())
            .or(&history::Overrides {
                dubs: self.config.download.dub_languages.clone(),
                subs: self.config.download.soft_subs.clone(),
                ..history::Overrides::default()
            });
        match settings.check_partial_downloads && episode.is_incomplete(&wanted) {
            true => Downloaded::Partly,
            false => Downloaded::Yes,
        }
    }
}

/// Looks in the season of the release first. Some shows have the same episode in several.
fn find<'a>(
    show: &'a history::Series,
    ids: &Ids,
) -> Option<(&'a history::Season, &'a history::Episode)> {
    let is_named = |ids: &[String], id: &str| ids.contains(&id.to_lowercase());
    let find_in = |season: &'a history::Season| {
        let mut episodes = season.episodes.iter();
        let episode = episodes.find(|episode| is_named(&ids.episodes, &episode.id))?;
        Some((season, episode))
    };
    let mut own = show
        .seasons
        .iter()
        .filter(|season| is_named(&ids.seasons, &season.id));
    own.find_map(find_in)
        .or_else(|| show.seasons.iter().find_map(find_in))
}
