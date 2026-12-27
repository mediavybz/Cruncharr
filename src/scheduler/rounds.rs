//! What happens in the background: checks when they are due, and keeping History up to date.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{DateTime, TimeDelta, Utc};

use super::missing::{missing, wanted};
use super::{contains, is_released, queued, Scheduler, Way};
use crate::crunchyroll::Release;
use crate::history::{has_language, Series};
use crate::sonarr::Age;

const BETWEEN_LOOKS: Duration = Duration::from_secs(30);
const AFTER_FAILURE: Duration = Duration::from_secs(5 * 60);
const NEWEST_RELEASES: usize = 1000;
/// How old a release may be if it came out while the app was not running.
const OLDEST_NEWS: TimeDelta = TimeDelta::days(3);

/// Values of the setting for how History is kept up to date. Everything else means that only
/// shows with new releases are loaded.
const EVERY_SHOW: i32 = 0;
const SHOWS_WITH_NEW_EPISODES: i32 = 1;

impl Scheduler {
    pub async fn keep_up(self: Arc<Self>) {
        let mut refreshed: Option<Instant> = None;
        loop {
            let mut pause = BETWEEN_LOOKS;
            if let Err(problem) = self.check_if_due().await {
                tracing::error!("Subscribed shows could not be checked: {problem}");
                pause = AFTER_FAILURE;
            }
            let history = self.services.config.get().history.clone();
            let minutes = u64::try_from(history.auto_refresh_interval_minutes).unwrap_or_default();
            let interval = Duration::from_secs(minutes * 60);
            let is_due = refreshed.is_none_or(|last| last.elapsed() >= interval);
            if history.enabled && minutes > 0 && is_due {
                self.bring_up_to_date().await;
                refreshed = Some(Instant::now());
            }
            tokio::time::sleep(pause).await;
        }
    }

    /// Brings History up to date and queues what is missing, as far as the user wants that.
    pub(super) async fn bring_up_to_date(&self) {
        let settings = self.services.config.get().history.clone();
        let result = match settings.auto_refresh_mode {
            EVERY_SHOW => self.refresh_shows(|_| true).await,
            SHOWS_WITH_NEW_EPISODES => self.refresh_shows(|show| show.has_new_episodes).await,
            _ => self.follow_releases().await,
        };
        if let Err(error) = result {
            tracing::warn!("History could not be brought up to date: {error}");
        }
        if settings.auto_refresh_add_to_queue && self.way_now().await == Ok(Way::Download) {
            if let Err(error) = self.queue_missing().await {
                tracing::warn!("Missing episodes could not be queued: {error}");
            }
        }
    }

    async fn refresh_shows(&self, is_wanted: impl Fn(&Series) -> bool) -> Result<(), String> {
        let shows = self.services.history.shows()?;
        for show in shows.iter().filter(|show| is_wanted(show)) {
            self.refresh(show).await;
        }
        Ok(())
    }

    async fn refresh(&self, show: &Series) -> bool {
        let loaded = self.services.history.refresh(&show.id, None).await;
        match loaded {
            Ok(is_complete) => is_complete,
            Err(error) => {
                tracing::warn!("{} could not be loaded: {error}", show.title);
                false
            }
        }
    }

    /// Loads only the shows that have an episode or a dub that History does not know yet.
    async fn follow_releases(&self) -> Result<(), String> {
        let started = Utc::now();
        let language = self.services.config.get().history.lang.clone();
        let language = match language.as_str() {
            "" => "en-US",
            language => language,
        };
        let catalog = &self.services.catalog;
        let releases = catalog.releases(language, NEWEST_RELEASES, None).await;
        let releases = releases.map_err(|error| error.to_string())?;
        let shows = self.services.history.shows()?;
        for show in &shows {
            let news: Vec<String> = {
                let looked_at = self.looked_at.lock().unwrap();
                let of_show = releases.iter().filter(|r| r.details.series_id == show.id);
                of_show
                    .filter(|release| !is_known(show, release) && !looked_at.contains(&release.id))
                    .map(|release| release.id.clone())
                    .collect()
            };
            if !news.is_empty() && self.refresh(show).await {
                self.looked_at.lock().unwrap().extend(news);
            }
        }
        self.announce(&releases, &shows, started).await
    }

    /// Tells the user about releases since the last check. That time is saved, so releases during
    /// a restart are not lost. The first check only notes the time, so nothing old is announced.
    async fn announce(
        &self,
        releases: &[Release],
        shows: &[Series],
        started: DateTime<Utc>,
    ) -> Result<(), String> {
        let config = &self.services.config;
        let settings = config.get();
        let is_wanted = settings.notifications.notify_tracked_series_released;
        let checked = settings.tracked_series_release_last_check_utc;
        if !is_wanted && checked.is_none() {
            return Ok(());
        }
        // Saved first: a message that is sent again and again would be worse than a lost one.
        let saved = config.update(|config| {
            config.tracked_series_release_last_check_utc = is_wanted.then_some(started);
            Ok(())
        });
        saved.map_err(|error| format!("the time of the check cannot be saved: {error:?}"))?;
        let Some(checked) = checked.filter(|_| is_wanted) else {
            return Ok(());
        };
        for (show, release) in news(releases, shows, checked, started) {
            let notifier = &self.services.notifier;
            notifier
                .episode_released(&show.title, &release.title, &release.id)
                .await;
        }
        Ok(())
    }

    async fn queue_missing(&self) -> Result<(), String> {
        let services = &self.services;
        let settings = services.config.get();
        let mut shows = services.history.shows()?;
        let mut files = services.history.local_files()?;
        let in_sonarr = services.history.current_files(&mut shows, Age::Now).await;
        files.extend(in_sonarr.episodes);

        let waiting = services.queue.view().items;
        let is_queued = |show: &Series, season: &str, id: &str, label: &str| {
            waiting.iter().map(|item| &item.episode).any(|episode| {
                let is_same_place = episode.series_id.as_deref() == Some(&show.id)
                    && episode.season_id.as_deref() == Some(season)
                    && episode.episode.as_deref() == Some(label);
                episode.id == id || is_same_place
            })
        };
        let mut added = 0;
        for show in &shows {
            // Without an answer from Sonarr, everything it has would look missing.
            let is_unknown = |id| in_sonarr.unavailable.contains_key(&id);
            if show.sonarr_id.is_some_and(is_unknown) {
                continue;
            }
            for (season, episode) in missing(show, &settings, &files) {
                if !is_released(episode) || is_queued(show, &season.id, &episode.id, &episode.label)
                {
                    continue;
                }
                let wanted = wanted(show, season, episode, &settings);
                let mut dubs = wanted.dubs;
                if !episode.available_dubs.is_empty() {
                    dubs.retain(|dub| contains(&episode.available_dubs, dub));
                }
                // Another language is not what the user wants. The dub may come later.
                if dubs.is_empty() {
                    continue;
                }
                let place = (show, season, episode);
                let episode = queued(place, dubs, wanted.subs, &settings.history.lang);
                added += usize::from(services.queue.add(episode).is_new);
            }
        }
        if added > 0 {
            tracing::info!("Added {added} missing episodes to the queue");
        }
        Ok(())
    }
}

/// What came out for shows in History since the last check.
pub(super) fn news<'a>(
    releases: &'a [Release],
    shows: &'a [Series],
    checked: DateTime<Utc>,
    started: DateTime<Utc>,
) -> Vec<(&'a Series, &'a Release)> {
    let since = checked.max(started - OLDEST_NEWS);
    let mut told = HashSet::new();
    let is_new = |time: DateTime<Utc>| time > since && time <= started;
    let releases = releases
        .iter()
        .filter(|release| release.available_from().is_some_and(is_new) && told.insert(&release.id));
    let with_show = releases.filter_map(|release| {
        let id = &release.details.series_id;
        let show = shows.iter().find(|show| show.id == *id)?;
        Some((show, release))
    });
    with_show.collect()
}

fn is_known(show: &Series, release: &Release) -> bool {
    let details = &release.details;
    let is_same = |id: &str| id == release.id || details.versions.iter().any(|v| v.guid == id);
    show.episodes().any(|episode| {
        let language = &details.audio_locale;
        is_same(&episode.id)
            && (language.is_empty() || has_language(&episode.available_dubs, language))
    })
}
