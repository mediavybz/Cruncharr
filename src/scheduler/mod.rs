//! Downloads new episodes without being asked: those of subscribed shows, and those that are
//! missing in History if the user wants that too.
//!
//! Looking at a show or downloading from it never subscribes to it.

mod missing;
mod rounds;
mod shows;
mod state;
#[cfg(test)]
mod tests;

use std::collections::HashSet;
use std::fmt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};
use serde::Serialize;

use crate::catalog;
use crate::config::ConfigStore;
use crate::crunchyroll::{Catalog, Session};
use crate::history::{Episode, History, Season, Series};
use crate::notifications::Notifier;
use crate::queue::Queue;
use crate::requests::Requests;
pub use state::{ShowResult, Summary};
use state::{State, Subscription, INTERVALS};

/// What the scheduler works with.
#[derive(Clone)]
pub struct Services {
    pub config: Arc<ConfigStore>,
    pub session: Arc<Session>,
    pub catalog: Arc<Catalog>,
    pub history: Arc<History>,
    pub queue: Arc<Queue>,
    pub requests: Arc<Requests>,
    pub notifier: Arc<Notifier>,
}

pub struct Scheduler {
    services: Services,
    path: PathBuf,
    /// Or why the file could not be read. It is left alone then.
    state: Mutex<Result<State, String>>,
    /// Held during a check, so that there is only one at a time.
    running: tokio::sync::Mutex<()>,
    /// Releases whose show was loaded because of them, even if History did not take them.
    looked_at: Mutex<HashSet<String>>,
}

#[derive(Debug, PartialEq)]
pub enum Problem {
    /// The request cannot be fulfilled as it is.
    Invalid(String),
    /// It could work at another time.
    NotNow(String),
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (Self::Invalid(reason) | Self::NotNow(reason)) = self;
        f.write_str(reason)
    }
}

/// How episodes are obtained.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Way {
    Download,
    /// Without Premium, Sonarr searches for them.
    Sonarr,
}

/// What to change. Missing values stay as they are.
#[derive(Debug, Default)]
pub struct Settings {
    pub enabled: Option<bool>,
    pub interval_minutes: Option<i32>,
    pub adds_new_shows: Option<bool>,
    pub languages: Option<Vec<String>>,
    pub subtitles: Option<Vec<String>>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    enabled: bool,
    interval_minutes: i32,
    is_running: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_run: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_error: Option<String>,
    last_queued_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_run_summary: Option<Summary>,
    auto_add_new_series: bool,
    auto_add_languages: Vec<String>,
    auto_add_subtitles: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    next_run: Option<DateTime<Utc>>,
    history_enabled: bool,
    can_download: bool,
    destination: &'static str,
    /// Whether the queue starts downloads on its own.
    auto_download: bool,
    subscriptions: Vec<SubscriptionView>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct SubscriptionView {
    series_id: String,
    title: String,
    enabled: bool,
    created_at: DateTime<Utc>,
}

impl Scheduler {
    pub fn open(services: Services) -> Self {
        let path = services.config.dir().join("subscriptions.json");
        let state = State::read(&path);
        if let Err(error) = &state {
            tracing::error!("{error}");
        }
        Self {
            services,
            path,
            state: Mutex::new(state),
            running: Default::default(),
            looked_at: Default::default(),
        }
    }

    pub fn status(&self) -> Status {
        let state = self.state.lock().unwrap().clone();
        let state = state.unwrap_or_else(|error| State {
            enabled: false,
            last_error: Some(error),
            ..State::default()
        });
        let config = self.services.config.get();
        let is_active = state.enabled && config.history.enabled && state.has_work();
        let way = self.way();
        Status {
            is_running: self.running.try_lock().is_err(),
            next_run: is_active.then(|| state.next_run()),
            history_enabled: config.history.enabled,
            can_download: way.is_ok(),
            destination: match way {
                Ok(Way::Download) => "cruncharr",
                _ => "sonarr",
            },
            auto_download: config.queue.auto_download,
            enabled: state.enabled,
            interval_minutes: state.interval_minutes,
            last_run: state.last_run,
            last_error: state.last_error,
            last_queued_count: state.last_queued_count,
            last_run_summary: state.last_run_summary,
            auto_add_new_series: state.auto_add_new_series,
            auto_add_languages: state.auto_add_languages,
            auto_add_subtitles: state.auto_add_subtitles,
            subscriptions: state.subscriptions.into_iter().map(view).collect(),
        }
    }

    /// Like [`Self::way`], after asking Crunchyroll again if it did not answer before.
    async fn way_now(&self) -> Result<Way, &'static str> {
        self.services.session.account().await;
        self.way()
    }

    /// How episodes are fetched, or why that cannot be decided. Sonarr is not used only because
    /// Crunchyroll does not answer for a while: it would search for everything a second time.
    fn way(&self) -> Result<Way, &'static str> {
        let sonarr = &self.services.config.get().sonarr;
        match self.services.session.status().premium {
            Some(true) => Ok(Way::Download),
            None => Err("Crunchyroll did not confirm your subscription. It is tried again later."),
            Some(false) if sonarr.enabled && sonarr.search_without_premium => Ok(Way::Sonarr),
            Some(false) => Err("sign in with Premium or enable Sonarr requests."),
        }
    }

    pub fn configure(&self, settings: Settings) -> Result<(), Problem> {
        let interval = settings.interval_minutes;
        if interval.is_some_and(|minutes| !INTERVALS.contains(&minutes)) {
            let reason = "Check interval must be 1–1440 minutes.";
            return Err(Problem::Invalid(reason.into()));
        }
        self.change(|state| {
            let languages = settings.languages.map(tidy);
            let has_none = languages
                .as_ref()
                .unwrap_or(&state.auto_add_languages)
                .is_empty();
            if settings.adds_new_shows == Some(true) && has_none {
                let reason = "Choose at least one audio language for new shows.";
                return Err(Problem::Invalid(reason.into()));
            }
            state.enabled = settings.enabled.unwrap_or(state.enabled);
            state.interval_minutes = interval.unwrap_or(state.interval_minutes);
            if let Some(languages) = languages {
                state.auto_add_languages = languages;
            }
            if let Some(subtitles) = settings.subtitles {
                state.auto_add_subtitles = tidy(subtitles);
            }
            let adds_new_shows = settings.adds_new_shows.unwrap_or(state.auto_add_new_series);
            if adds_new_shows != state.auto_add_new_series {
                state.auto_add_new_series = adds_new_shows;
                state.auto_add_since = adds_new_shows.then(Utc::now);
            }
            Ok(())
        })?
    }

    /// Episodes that are out already count as handled. Only later ones are downloaded.
    pub async fn subscribe(&self, series_id: &str, is_enabled: bool) -> Result<(), Problem> {
        let is_known = self.change(|state| {
            let subscription = state.subscription(series_id);
            subscription.map(|it| it.enabled = is_enabled).is_some()
        })?;
        if is_known || !is_enabled {
            return Ok(());
        }
        let config = self.services.config.get();
        if !config.history.enabled {
            let reason = "Enable History before scheduling a series.";
            return Err(Problem::Invalid(reason.into()));
        }
        let show = self.load(series_id).await.map_err(|error| {
            tracing::warn!("{series_id} was not scheduled: {error}");
            let reason = "Could not load this series. No schedule was created; try again.";
            Problem::Invalid(reason.into())
        })?;
        let mut subscription = Subscription::new(series_id, &show.title);
        let released = show.episodes().filter(|episode| is_released(episode));
        subscription.handled_episode_ids = released.map(|episode| episode.id.clone()).collect();
        self.change(|state| {
            if state.subscription(series_id).is_none() {
                state.subscriptions.push(subscription);
            }
        })
    }

    pub fn unsubscribe(&self, series_id: &str) -> Result<(), Problem> {
        self.change(|state| state.subscriptions.retain(|s| s.series_id != series_id))
    }

    /// Checks everything, even if it is not time yet or the scheduler is paused.
    pub async fn check_now(&self) -> Result<Summary, Problem> {
        let _running = self.begin()?;
        self.check_all().await
    }

    async fn check_if_due(&self) -> Result<(), Problem> {
        let is_due = match &*self.state.lock().unwrap() {
            Ok(state) => state.enabled && state.has_work() && state.next_run() <= Utc::now(),
            Err(_) => false,
        };
        if is_due && self.services.config.get().history.enabled {
            let Ok(_running) = self.begin() else {
                return Ok(());
            };
            self.check_all().await?;
        }
        Ok(())
    }

    /// Queues every released episode of a show that has no file, also those from before the
    /// subscription. Only the user can start this.
    pub async fn backfill(&self, series_id: &str) -> Result<Summary, Problem> {
        let _running = self.begin()?;
        let subscription = self.change(|state| state.subscription(series_id).cloned())?;
        let Some(subscription) = subscription else {
            return Err(Problem::Invalid("This series is not scheduled.".into()));
        };
        let mut summary = Summary::start(true);
        self.check(&subscription, true, &mut summary).await?;
        summary.finish();
        Ok(summary)
    }

    fn begin(&self) -> Result<tokio::sync::MutexGuard<'_, ()>, Problem> {
        let not_now = |reason: &str| Problem::NotNow(reason.into());
        if !self.services.config.get().history.enabled {
            return Err(not_now("History is disabled."));
        }
        let running = self.running.try_lock();
        running.map_err(|_| not_now("A scheduler operation is already running."))
    }

    async fn check_all(&self) -> Result<Summary, Problem> {
        let mut summary = Summary::start(false);
        let adds_new_shows = self.change(|state| {
            state.last_queued_count = 0;
            state.last_error = None;
            state.auto_add_new_series
        })?;
        if adds_new_shows {
            if let Err(error) = self.add_new_shows(&mut summary).await {
                summary.auto_add_error = Some(error);
            }
        }
        let subscriptions = self.change(|state| state.subscriptions.clone())?;
        for subscription in subscriptions.iter().filter(|s| s.enabled) {
            self.check(subscription, false, &mut summary).await?;
        }
        summary.finish();
        self.change(|state| {
            state.last_run = Some(summary.finished_at);
            state.last_run_summary = Some(summary.clone());
        })?;
        Ok(summary)
    }

    /// Checks a show and saves right away what came out, so that a restart in the middle of a
    /// long check loses nothing.
    async fn check(
        &self,
        subscription: &Subscription,
        is_backfill: bool,
        summary: &mut Summary,
    ) -> Result<(), Problem> {
        let (result, handled) = self.check_show(subscription, is_backfill).await;
        self.change(|state| {
            if let Some(subscription) = state.subscription(&subscription.series_id) {
                subscription.handled_episode_ids = handled;
            }
            if !is_backfill {
                state.last_queued_count += result.added;
                state.last_error = result.error.clone().or(state.last_error.take());
            }
        })?;
        summary.shows.push(result);
        Ok(())
    }

    /// What is not saved does not count.
    fn change<R>(&self, work: impl FnOnce(&mut State) -> R) -> Result<R, Problem> {
        let mut state = self.state.lock().unwrap();
        let known = state.as_ref();
        let known = known.map_err(|error| Problem::NotNow(error.clone()))?;
        let mut changed = known.clone();
        let result = work(&mut changed);
        if changed != *known {
            changed.write(&self.path).map_err(Problem::NotNow)?;
            *state = Ok(changed);
        }
        Ok(result)
    }

    async fn load(&self, series_id: &str) -> Result<Series, String> {
        let history = &self.services.history;
        if !history.refresh(series_id, None).await? {
            return Err("Crunchyroll did not give everything".into());
        }
        let show = history.show(series_id)?;
        show.ok_or_else(|| "it is missing from History".into())
    }
}

fn view(subscription: Subscription) -> SubscriptionView {
    SubscriptionView {
        series_id: subscription.series_id,
        title: subscription.title,
        enabled: subscription.enabled,
        created_at: subscription.created_at,
    }
}

fn tidy(languages: Vec<String>) -> Vec<String> {
    let mut tidy: Vec<String> = Vec::new();
    for language in languages.iter().map(|language| language.trim()) {
        if !language.is_empty() && !contains(&tidy, language) {
            tidy.push(language.to_owned());
        }
    }
    tidy
}

fn contains(languages: &[String], wanted: &str) -> bool {
    let mut languages = languages.iter();
    languages.any(|language| language.eq_ignore_ascii_case(wanted))
}

fn is_released(episode: &Episode) -> bool {
    episode.is_available && !episode.id.trim().is_empty()
}

/// An episode of History for the queue.
fn queued(
    place: (&Series, &Season, &Episode),
    dubs: Vec<String>,
    subs: Vec<String>,
    text_language: &str,
) -> catalog::Episode {
    let (show, season, episode) = place;
    let text = |text: &String| Some(text.clone()).filter(|text| !text.is_empty());
    let audio_locale = dubs.first().cloned().unwrap_or_default();
    catalog::Episode {
        id: episode.id.clone(),
        title: text(&episode.title).unwrap_or_else(|| format!("Episode {}", episode.label)),
        series_title: show.title.clone(),
        series_id: Some(show.id.clone()),
        season_title: text(&season.title),
        season_id: text(&season.id),
        season_number: season.number.trim().parse().unwrap_or_default(),
        episode_number: episode.label.trim().parse().unwrap_or_default(),
        episode: text(&episode.label),
        description: text(&episode.description),
        thumbnail_url: text(&episode.thumbnail).or_else(|| text(&show.cover)),
        cover_art_url: text(&show.cover),
        locale: match text_language {
            "" => audio_locale.clone(),
            language => language.to_owned(),
        },
        audio_locale,
        selected_dubs: Some(dubs),
        selected_subs: Some(subs),
        ..catalog::Episode::default()
    }
}
