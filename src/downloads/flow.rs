//! The way of an episode from the queue to a finished file.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::Utc;

use super::choice;
use super::fetch::Fetcher;
use super::making::{Made, Making};
use super::naming::InSonarr;
use super::{Downloader, Failed, Finished, Report, Work, Workload};
use crate::catalog::Episode;
use crate::config::{self, Config, ConfigStore};
use crate::crunchyroll::{Catalog, Session};
use crate::encoding::{Preset, Presets};
use crate::history::{self, History, Languages, Place};
use crate::http::Http;
use crate::requests::{Refused, Requests};
use crate::sonarr::{NamingRules, Sonarr};

/// The episodes of a season often finish shortly after one another.
const BETWEEN_REFRESHES: Duration = Duration::from_secs(30);

pub struct Downloads {
    pub config: Arc<ConfigStore>,
    pub http: Arc<Http>,
    pub session: Arc<Session>,
    pub catalog: Arc<Catalog>,
    pub history: Arc<History>,
    pub sonarr: Arc<Sonarr>,
    pub requests: Arc<Requests>,
    pub presets: Arc<Presets>,
    pub workload: Arc<Workload>,
    pub fetcher: Box<dyn Fetcher>,
    /// When the shows of finished downloads were last brought up to date.
    pub refreshed: Mutex<HashMap<String, Instant>>,
}

impl Downloader for Downloads {
    fn download(self: Arc<Self>, episode: Episode, report: Report) -> Work {
        Box::pin(async move { self.run(episode, &report).await })
    }
}

impl Downloads {
    async fn run(
        self: &Arc<Self>,
        mut episode: Episode,
        report: &Report,
    ) -> Result<Finished, Failed> {
        let mut settings = Config::clone(&self.config.get());
        let preset = self.preset(&settings.download)?;
        if settings.history.enabled {
            match self.history.overrides(&episode) {
                Ok(own) => choice::apply_overrides(&mut episode, &mut settings.download, own),
                Err(reason) => tracing::warn!("What is set for the show is ignored: {reason}"),
            }
        }
        if let Some(path) = self.existing(&mut episode, &settings, report).await? {
            return Ok(old(episode, Some(path)));
        }
        report.doing(0.0, "Authenticating...");
        self.check_account().await?;
        report.doing(10.0, "Fetching episode info...");
        self.load_details(&mut episode, &settings.download).await?;
        if let Some(path) = self.existing(&mut episode, &settings, report).await? {
            return Ok(old(episode, Some(path)));
        }
        if self.is_for_sonarr(&episode, &settings) {
            report.doing(10.0, "Registering series with Sonarr...");
            let prepared = self.requests.prepare(&mut episode, true, None).await;
            let prepared = prepared
                .map_err(|refused| not_registered(&refused, "Sonarr registration failed"))?;
            if prepared.is_in_sonarr {
                report.doing(100.0, "Already in Sonarr");
                return Ok(old(episode, None));
            }
        }
        if settings.download.download_only_with_all_selected_dubsub {
            if let Some(reason) = choice::missing_languages(&episode, &settings.download) {
                return Err(Failed::for_good(reason));
            }
        }

        let version_id = choice::choose_version(&mut episode, &settings.download);
        let in_sonarr = self.find_in_sonarr(&episode, &settings).await?;
        let made = {
            let making = Making {
                app: self,
                episode: &episode,
                version_id: &version_id,
                in_sonarr: &in_sonarr,
                settings: &settings,
                preset: preset.as_ref(),
                report,
            };
            making.make().await?
        };
        report.doing(
            100.0,
            match made.is_old {
                true => "Already downloaded",
                false => "Complete",
            },
        );
        self.finish(&mut episode, &settings, &made).await?;
        Ok(Finished {
            episode,
            path: Some(made.path),
            missing: made.missing,
            is_old: made.is_old,
        })
    }

    fn preset(&self, settings: &config::Download) -> Result<Option<Preset>, Failed> {
        if !settings.encode_enabled {
            return Ok(None);
        }
        let name = settings.encoding_preset.as_deref().unwrap_or_default();
        let preset = self.presets.get(name).ok_or_else(|| {
            Failed::for_good(
                "The selected encoding preset is missing. Choose an existing preset in \
                 Settings / Muxing.",
            )
        })?;
        Ok(Some(preset))
    }

    async fn check_account(&self) -> Result<(), Failed> {
        // Loads what is not known yet.
        self.session.account().await;
        let status = self.session.status();
        let not_now = |reason: &str| {
            Failed::for_now(format!(
                "Crunchyroll sign-in is temporarily unavailable: {reason}"
            ))
        };
        match (status.error, status.premium) {
            (Some(reason), _) => Err(not_now(&reason)),
            (None, Some(true)) => Ok(()),
            (None, None) => Err(not_now("it did not send your profile and subscription.")),
            (None, Some(false)) => Err(Failed::for_good(match status.profile {
                Some(_) => "A Crunchyroll Premium account is required to download.",
                None => "Authentication failed. Please log in to your Crunchyroll account.",
            })),
        }
    }

    async fn load_details(
        &self,
        episode: &mut Episode,
        settings: &config::Download,
    ) -> Result<(), Failed> {
        match self.catalog.episode(&episode.id, None).await {
            Ok(found) => choice::take_details(episode, found, settings),
            Err(failure) if episode.is_music_video || !choice::needs_details(episode, settings) => {
                tracing::info!("No details about {}: {failure}", episode.id);
            }
            // Without them, the file could get the wrong language or name.
            Err(failure) => {
                return Err(Failed {
                    may_work_later: failure.is_temporary(),
                    reason: failure.to_string(),
                })
            }
        }
        Ok(())
    }

    /// The file of an earlier download that has everything that is wanted now.
    async fn existing(
        &self,
        episode: &mut Episode,
        settings: &Config,
        report: &Report,
    ) -> Result<Option<PathBuf>, Failed> {
        if !settings.history.enabled || settings.download.replace_existing_files {
            return Ok(None);
        }
        let Some((dubs, subs)) = choice::expected(episode, &settings.download) else {
            return Ok(None);
        };
        let downloads = self
            .history
            .downloads(0, usize::MAX)
            .unwrap_or_else(|reason| {
                tracing::warn!("Earlier downloads are not known: {reason}");
                Vec::new()
            });
        let complete = downloads
            .into_iter()
            .filter(|d| d.episode_id == episode.id && d.has(&dubs, &subs) && d.file_exists());
        let Some(download) = complete.max_by_key(|download| download.downloaded_at) else {
            return Ok(None);
        };
        let path = PathBuf::from(&download.output_path);
        tracing::info!("{} is already downloaded: {}", episode.id, path.display());
        complete_from(episode, &download);
        let languages = Languages {
            dubs: &download.audio_languages,
            subs: &download.subtitle_languages,
        };
        if let Err(reason) = self.note_in_history(episode, languages) {
            tracing::warn!("{} is not marked in History: {reason}", episode.id);
        }
        if self.is_for_sonarr(episode, settings) {
            let registered = self.register_existing(episode, &path).await;
            registered.map_err(|refused| {
                let problem = "The download already exists, but Sonarr import registration failed";
                not_registered(&refused, problem)
            })?;
        }
        report.doing(100.0, "Already downloaded");
        Ok(Some(path))
    }

    async fn register_existing(&self, episode: &mut Episode, path: &Path) -> Result<(), Refused> {
        if self
            .requests
            .prepare(episode, true, None)
            .await?
            .is_in_sonarr
        {
            return Ok(());
        }
        let series_id = episode.series_id.as_deref().unwrap_or_default();
        let requests = &self.requests;
        requests
            .register_import(series_id, &episode.id, path)
            .await?;
        Ok(())
    }

    /// Whether Sonarr has to know the show and import the file.
    fn is_for_sonarr(&self, episode: &Episode, settings: &Config) -> bool {
        // If History cannot be read, neither can the show be registered. That is reported there.
        let is_kept_out = || self.history.is_kept_out_of_sonarr(episode).unwrap_or(false);
        !episode.is_music_video
            && settings.sonarr.enabled
            && settings.sonarr.auto_add_series
            && !is_kept_out()
    }

    async fn find_in_sonarr(
        &self,
        episode: &Episode,
        settings: &Config,
    ) -> Result<InSonarr, Failed> {
        if !settings.sonarr.enabled {
            return Ok(InSonarr::default());
        }
        let uses_numbers = settings.sonarr.use_sonarr_numbering;
        match self.history.find_in_sonarr(episode).await {
            Ok((series, episode)) => Ok(InSonarr {
                rules: match series.is_some() && uses_numbers {
                    true => self.sonarr.naming().await,
                    false => NamingRules::default(),
                },
                series,
                episode,
            }),
            // A name of our own would not be recognized as this episode later.
            Err(reason) if uses_numbers => Err(Failed::for_now(format!(
                "Sonarr cannot tell its name for this episode right now: {reason}"
            ))),
            Err(reason) => {
                tracing::warn!("{} gets no names from Sonarr: {reason}", episode.id);
                Ok(InSonarr::default())
            }
        }
    }

    /// Tells History, Sonarr and Crunchyroll about a file they do not know yet.
    async fn finish(
        self: &Arc<Self>,
        episode: &mut Episode,
        settings: &Config,
        made: &Made,
    ) -> Result<(), Failed> {
        if settings.history.enabled {
            if let Err(reason) = self.record(episode, made) {
                tracing::warn!("{} is not recorded in History: {reason}", episode.id);
            }
        }
        let series_id = episode.series_id.clone().unwrap_or_default();
        if self.is_for_sonarr(episode, settings) && !settings.download.skip_muxing {
            let registered = self
                .requests
                .register_import(&series_id, &episode.id, &made.path);
            // The next try finds the file and only registers it.
            registered.await.map_err(Failed::for_now)?;
        }
        if settings.crunchyroll.mark_as_watched && !made.is_old {
            if let Err(failure) = self.catalog.mark_watched(&episode.id).await {
                tracing::warn!("{} is not marked as watched: {failure}", episode.id);
            }
        }
        if settings.history.enabled && self.is_refresh_due(&series_id) {
            // History shows the whole show, not only what was downloaded of it.
            let app = self.clone();
            tokio::spawn(async move {
                if let Err(reason) = app.history.refresh(&series_id, None).await {
                    tracing::warn!("{series_id} is not up to date in History: {reason}");
                }
            });
        }
        Ok(())
    }

    fn is_refresh_due(&self, series_id: &str) -> bool {
        let mut refreshed = self.refreshed.lock().unwrap();
        refreshed.retain(|_, at| at.elapsed() < BETWEEN_REFRESHES);
        let is_due = !series_id.is_empty() && !refreshed.contains_key(series_id);
        if is_due {
            refreshed.insert(series_id.to_owned(), Instant::now());
        }
        is_due
    }

    fn record(&self, episode: &mut Episode, made: &Made) -> Result<(), String> {
        let languages = Languages {
            dubs: &made.dubs,
            subs: &made.subs,
        };
        let noted = self.note_in_history(episode, languages);
        let file = std::fs::metadata(&made.path).ok();
        let written = file.as_ref().and_then(|file| file.modified().ok());
        // A file without sound belongs to the version that its video comes from.
        let first_dub = made.dubs.first().unwrap_or(&episode.audio_locale);
        self.history.add_download(history::Download {
            episode_id: episode.id.clone(),
            series_id: episode.series_id.clone().unwrap_or_default(),
            series_title: episode.series_title.clone(),
            episode_title: episode.title.clone(),
            season_number: episode.season_number,
            episode_number: episode.episode_number,
            episode: episode.episode.clone(),
            audio_language: first_dub.clone(),
            audio_languages: made.dubs.clone(),
            subtitle_languages: made.subs.clone(),
            downloaded_at: match (made.is_old, written) {
                (true, Some(written)) => written.into(),
                _ => Utc::now(),
            },
            output_path: made.path.to_string_lossy().into_owned(),
            file_size_bytes: file.map_or(0, |file| file.len()) as i64,
        })?;
        noted
    }

    /// Marks an episode as downloaded where History lists it. That is under its original version,
    /// which stands for the dubs too.
    fn note_in_history(&self, episode: &mut Episode, languages: Languages) -> Result<(), String> {
        let is_missing = |id: &Option<String>| id.as_ref().is_none_or(|id| id.trim().is_empty());
        if is_missing(&episode.series_id) {
            let names = [&episode.series_title, &episode.guid, &episode.id];
            let name = names.into_iter().find(|name| !name.trim().is_empty());
            episode.series_id = name.cloned();
        }
        let series = episode.series_id.clone().unwrap_or_default();
        if is_missing(&episode.season_id) {
            episode.season_id = Some(format!("{series}|S{}", episode.season_number));
        }
        let mut listed = as_original(episode);
        let mut season = self.history.season_of(&series, &listed.id)?;
        if season.is_none() {
            if self.history.season_of(&series, &episode.id)?.is_some() {
                listed = episode.clone();
            }
            self.history.update(std::slice::from_ref(&listed))?;
            season = listed.season_id;
        }
        let place = Place {
            series: &series,
            season: season.as_deref().unwrap_or_default(),
            episode: &listed.id,
        };
        self.history.mark_downloaded(place, Some(languages))
    }
}

/// The episode with the ids of its version in the original language.
fn as_original(episode: &Episode) -> Episode {
    let mut versions = episode.versions.iter().flatten();
    let original = versions.find(|version| version.original && !version.guid.is_empty());
    let mut listed = episode.clone();
    if let Some(original) = original {
        listed.id = choice::without_prefix(&original.guid).to_owned();
        if !original.season_guid.is_empty() {
            listed.season_id = Some(original.season_guid.clone());
        }
    }
    listed
}

fn old(episode: Episode, path: Option<PathBuf>) -> Finished {
    Finished {
        episode,
        path,
        missing: None,
        is_old: true,
    }
}

/// Sonarr may be back soon, but only the user can say which of several series is meant.
fn not_registered(refused: &Refused, problem: &str) -> Failed {
    Failed {
        may_work_later: !matches!(refused, Refused::Ambiguous(_)),
        reason: format!("{problem}: {refused}"),
    }
}

/// Fills in what an earlier download knew about an episode that was queued by its id alone.
fn complete_from(episode: &mut Episode, download: &history::Download) {
    let is_missing = |text: &str| text.trim().is_empty();
    if is_missing(episode.series_id.as_deref().unwrap_or_default()) {
        episode.series_id = Some(download.series_id.clone());
    }
    if is_missing(&episode.series_title) {
        episode.series_title = download.series_title.clone();
    }
    if is_missing(&episode.title) {
        episode.title = download.episode_title.clone();
    }
    if episode.season_number <= 0 {
        episode.season_number = download.season_number;
    }
    if episode.episode_number <= 0 {
        episode.episode_number = download.episode_number;
    }
    if is_missing(episode.episode.as_deref().unwrap_or_default()) {
        episode.episode = download.episode.clone();
    }
}

#[cfg(test)]
mod tests;
