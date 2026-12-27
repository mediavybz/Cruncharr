//! What the scheduler remembers. The C# app reads the names in `subscriptions.json` in either
//! spelling.

use std::collections::BTreeSet;
use std::io::ErrorKind;
use std::path::Path;

use chrono::{DateTime, TimeDelta, Utc};
use serde::{Deserialize, Serialize};

use crate::{files, json};

pub const INTERVALS: std::ops::RangeInclusive<i32> = 1..=1440;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct State {
    pub enabled: bool,
    pub interval_minutes: i32,
    pub last_run: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
    pub last_queued_count: usize,
    pub last_run_summary: Option<Summary>,
    /// Shows that begin in one of these languages are subscribed to on their own.
    pub auto_add_new_series: bool,
    pub auto_add_languages: Vec<String>,
    pub auto_add_subtitles: Vec<String>,
    /// When that was turned on. Shows that began earlier are not added.
    pub auto_add_since: Option<DateTime<Utc>>,
    /// A show is added once. If the user removes it, it stays removed.
    pub auto_added_series_ids: BTreeSet<String>,
    pub subscriptions: Vec<Subscription>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Subscription {
    pub series_id: String,
    pub title: String,
    pub enabled: bool,
    pub created_at: DateTime<Utc>,
    /// Episodes that were out before the subscription, or that were queued or requested by it.
    pub handled_episode_ids: BTreeSet<String>,
}

/// What one check did.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Summary {
    pub backfill: bool,
    pub started_at: DateTime<Utc>,
    pub finished_at: DateTime<Utc>,
    pub added: usize,
    pub failed: usize,
    pub auto_added: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_add_error: Option<String>,
    pub shows: Vec<ShowResult>,
}

/// Each episode counts once, so "nothing added" always comes with the reason.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ShowResult {
    pub series_id: String,
    pub title: String,
    /// Queued here, or requested from Sonarr.
    pub added: usize,
    pub already_queued: usize,
    pub have_file: usize,
    /// Without a file, but released before the subscription.
    pub missing_from_baseline: usize,
    pub waiting_for_language: usize,
    pub not_released: usize,
    /// Specials, if they are turned off, and episodes that are not monitored in Sonarr.
    pub excluded: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            enabled: true,
            interval_minutes: 15,
            last_run: None,
            last_error: None,
            last_queued_count: 0,
            last_run_summary: None,
            auto_add_new_series: false,
            auto_add_languages: Vec::new(),
            auto_add_subtitles: Vec::new(),
            auto_add_since: None,
            auto_added_series_ids: BTreeSet::new(),
            subscriptions: Vec::new(),
        }
    }
}

impl State {
    /// A file that cannot be read is an error: with an empty list, old episodes would look new.
    pub fn read(path: &Path) -> Result<Self, String> {
        let error = |reason: String| {
            format!(
                "Could not read subscriptions.json. Restore the file from a backup before \
                 changing schedules. {reason}"
            )
        };
        let content = match std::fs::read(path) {
            Ok(content) => content,
            Err(missing) if missing.kind() == ErrorKind::NotFound => return Ok(Self::default()),
            Err(failure) => return Err(error(failure.to_string())),
        };
        let state: Self = json::from_slice(&content).map_err(|e| error(e.to_string()))?;
        let mut subscriptions = state.subscriptions.iter();
        let is_valid = INTERVALS.contains(&state.interval_minutes)
            && subscriptions.all(|subscription| !subscription.series_id.trim().is_empty());
        match is_valid {
            true => Ok(state),
            false => Err(error("It holds invalid values.".into())),
        }
    }

    pub fn write(&self, path: &Path) -> Result<(), String> {
        let content = serde_json::to_vec_pretty(self).map_err(|error| error.to_string())?;
        files::write(path, &content).map_err(|e| format!("The schedule cannot be saved: {e}"))
    }

    pub fn subscription(&mut self, series_id: &str) -> Option<&mut Subscription> {
        let mut subscriptions = self.subscriptions.iter_mut();
        subscriptions.find(|subscription| subscription.series_id == series_id)
    }

    pub fn has_work(&self) -> bool {
        self.auto_add_new_series || self.subscriptions.iter().any(|s| s.enabled)
    }

    pub fn next_run(&self) -> DateTime<Utc> {
        let interval = TimeDelta::minutes(self.interval_minutes.into());
        self.last_run.map_or_else(Utc::now, |last| last + interval)
    }
}

impl Subscription {
    pub fn new(series_id: &str, title: &str) -> Self {
        Self {
            series_id: series_id.to_owned(),
            title: title.to_owned(),
            enabled: true,
            created_at: Utc::now(),
            handled_episode_ids: BTreeSet::new(),
        }
    }
}

impl Summary {
    pub fn start(is_backfill: bool) -> Self {
        Self {
            backfill: is_backfill,
            started_at: Utc::now(),
            ..Self::default()
        }
    }

    pub fn finish(&mut self) {
        self.finished_at = Utc::now();
        self.added = self.shows.iter().map(|show| show.added).sum();
        let shows = self.shows.iter().filter(|show| show.error.is_some());
        self.failed = shows.count() + usize::from(self.auto_add_error.is_some());
    }
}
