//! What is to be downloaded, and what becomes of it.

mod file;
mod item;

use std::collections::{HashMap, HashSet};
use std::panic::AssertUnwindSafe;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use futures_util::FutureExt;
use serde::Serialize;
use tokio::sync::{oneshot, watch, Notify};

use crate::catalog::Episode;
use crate::config::{Config, ConfigStore};
use crate::downloads::{Downloader, Failed, Finished, News, Report, Workload};
use crate::notifications::Notifier;
use file::QueueFile;
pub use item::{Item, Progress, State};

/// Memory also becomes free without anything happening in the queue.
const LOOK_FOR_MEMORY_AGAIN: TimeDelta = TimeDelta::seconds(15);

pub struct Queue {
    config: Arc<ConfigStore>,
    downloader: Arc<dyn Downloader>,
    notifier: Arc<Notifier>,
    workload: Arc<Workload>,
    file: QueueFile,
    contents: Mutex<Contents>,
    changed: watch::Sender<()>,
    /// Something may be able to start now.
    look_again: Notify,
    finished: Notify,
}

#[derive(Default)]
struct Contents {
    /// In the order in which they were added, which is also the order in which they start.
    items: Vec<Item>,
    /// What is being worked on, by the id of the item.
    attempts: HashMap<String, Attempt>,
    is_paused: bool,
    is_saved: bool,
}

struct Attempt {
    /// Missing if the attempt was told to stop. What it still reports is of no interest then.
    stop: Option<oneshot::Sender<()>>,
    /// Downloaded, so it no longer needs a place among the downloads.
    is_processing: bool,
    /// Its unfinished files, once there are any.
    folder: Option<PathBuf>,
}

/// The queue as the page shows it.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct View {
    pub items: Vec<Item>,
    pub active_downloads: usize,
    pub has_active_downloads: bool,
    #[serde(rename = "isGloballyPaused")]
    pub is_paused: bool,
}

pub struct Added {
    pub item: Item,
    /// False if the episode was in the queue already.
    pub is_new: bool,
    /// False if the queue could not be saved. A restart would lose the episode.
    pub is_saved: bool,
}

impl Contents {
    fn item(&mut self, id: &str) -> Option<&mut Item> {
        self.items.iter_mut().find(|item| item.id == id)
    }

    fn stop(&mut self, id: &str) -> bool {
        let stop = self.attempts.get_mut(id).and_then(|a| a.stop.take());
        stop.is_some_and(|stop| stop.send(()).is_ok())
    }

    /// How many downloads may start now. Finished ones that wait to be processed are limited too,
    /// because each of them fills the temp folder.
    fn free_places(&self, config: &Config) -> usize {
        let at_least_one = |limit: i32| limit.max(1) as usize;
        let downloads = at_least_one(config.download.simultaneous_downloads);
        let mut waiting = downloads + at_least_one(config.queue.simultaneous_processing_jobs);
        if encodes(config) {
            // One that is ready for each encoder is enough. More of them only fill the folder.
            waiting = waiting.min(2 * at_least_one(config.queue.max_simultaneous_transcodes));
        }
        let processing = self.attempts.values().filter(|a| a.is_processing).count();
        let downloading = self.attempts.len() - processing;
        let free = downloads.saturating_sub(downloading);
        free.min(waiting.saturating_sub(processing))
    }
}

fn encodes(config: &Config) -> bool {
    let preset = config.download.encoding_preset.as_deref();
    config.download.encode_enabled && preset.is_some_and(|preset| !preset.is_empty())
}

/// Keeps the first item of each episode, in the order in which they were added.
fn without_duplicates(mut items: Vec<Item>) -> Vec<Item> {
    items.sort_by_key(|item| item.added_at);
    let mut seen = HashSet::new();
    items.retain(|item| {
        let id = &item.episode.id;
        !id.trim().is_empty() && seen.insert(id.clone())
    });
    items
}

impl Queue {
    pub fn open(
        config: Arc<ConfigStore>,
        downloader: Arc<dyn Downloader>,
        notifier: Arc<Notifier>,
        workload: Arc<Workload>,
    ) -> Self {
        let file = QueueFile::new(config.clone());
        let saved = file.load();
        let count = saved.len();
        let items = without_duplicates(saved);
        if items.len() < count {
            file.save(&items);
        }
        Self {
            config,
            downloader,
            notifier,
            workload,
            file,
            contents: Mutex::new(Contents {
                items,
                is_saved: true,
                ..Contents::default()
            }),
            changed: watch::Sender::new(()),
            look_again: Notify::new(),
            finished: Notify::new(),
        }
    }

    fn contents(&self) -> MutexGuard<'_, Contents> {
        self.contents.lock().unwrap()
    }

    /// Saves and shows a change.
    fn keep(&self, contents: &mut Contents) {
        contents.is_saved = self.file.save(&contents.items);
        self.changed.send_replace(());
        self.look_again.notify_one();
    }

    pub fn changes(&self) -> watch::Receiver<()> {
        self.changed.subscribe()
    }

    /// Waits until the last download has ended.
    pub async fn finished(&self) {
        self.finished.notified().await;
    }

    pub fn view(&self) -> View {
        let contents = self.contents();
        View {
            items: contents.items.clone(),
            active_downloads: contents.attempts.len(),
            has_active_downloads: !contents.attempts.is_empty(),
            is_paused: contents.is_paused,
        }
    }

    /// Episodes that are not downloaded yet, but will be.
    pub fn expected(&self) -> HashSet<String> {
        let contents = self.contents();
        let expected = contents
            .items
            .iter()
            .filter(|i| !i.progress.state.is_over());
        expected.map(|item| item.episode.id.clone()).collect()
    }

    pub fn add(&self, episode: Episode) -> Added {
        let mut contents = self.contents();
        let same = |item: &Item| item.episode.id == episode.id;
        let waiting = contents
            .items
            .iter()
            .find(|item| same(item) && !item.progress.state.is_over());
        if let Some(item) = waiting {
            return Added {
                item: item.clone(),
                is_new: false,
                is_saved: contents.is_saved,
            };
        }
        // An earlier attempt that is over makes way for the new one and keeps its place on the
        // page, so the episode is not listed twice.
        let earlier = contents.items.iter().find(|item| same(item));
        let id = earlier.map(|item| item.id.clone());
        contents.items.retain(|item| !same(item));
        tracing::info!("Added {} ({}) to the queue", episode.title, episode.id);
        let item = Item {
            id: id.unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
            episode,
            progress: Progress::default(),
            added_at: Utc::now(),
        };
        contents.items.push(item.clone());
        self.keep(&mut contents);
        Added {
            item,
            is_new: true,
            is_saved: contents.is_saved,
        }
    }

    /// Also stops the download. False if there is no such item.
    pub fn remove(&self, id: &str) -> bool {
        let mut contents = self.contents();
        let count = contents.items.len();
        contents.items.retain(|item| item.id != id);
        let was_there = contents.items.len() < count;
        if was_there {
            contents.stop(id);
            self.keep(&mut contents);
        }
        was_there
    }

    pub fn clear(&self) {
        self.replace(Vec::new());
    }

    pub fn replace(&self, items: Vec<Item>) {
        let mut contents = self.contents();
        let running: Vec<_> = contents.attempts.keys().cloned().collect();
        for id in running {
            contents.stop(&id);
        }
        contents.items = without_duplicates(items);
        self.keep(&mut contents);
    }

    /// Changes an item. False if there is no such item.
    fn change(&self, id: &str, change: impl FnOnce(&mut Contents)) -> bool {
        let mut contents = self.contents();
        let is_there = contents.item(id).is_some();
        if is_there {
            change(&mut contents);
            self.keep(&mut contents);
        }
        is_there
    }

    pub fn pause(&self, id: &str) -> bool {
        self.change(id, |contents| {
            contents.stop(id);
            let progress = contents.item(id).map(|item| &mut item.progress);
            if let Some(progress) = progress.filter(|p| !p.state.is_over()) {
                *progress = Progress::is(State::Paused, "Paused");
            }
        })
    }

    pub fn resume(&self, id: &str) -> bool {
        self.start_over(id, "Queued")
    }

    pub fn retry(&self, id: &str) -> bool {
        self.start_over(id, "Retrying...")
    }

    fn start_over(&self, id: &str, doing: &str) -> bool {
        self.change(id, |contents| {
            let progress = contents.item(id).map(|item| &mut item.progress);
            if let Some(progress) = progress.filter(|p| !p.state.is_running()) {
                *progress = Progress::is(State::Queued, doing);
            }
        })
    }

    pub fn retry_failed(&self) {
        let mut contents = self.contents();
        for item in &mut contents.items {
            if item.progress.state == State::Error || item.progress.waits_for_retry() {
                item.progress = Progress::is(State::Queued, "Retrying...");
            }
        }
        self.keep(&mut contents);
    }

    /// Lets an item start before all others that wait. False if there is no such item.
    pub fn put_first(&self, id: &str) -> bool {
        self.change(id, |contents| {
            let waiting = contents.items.iter().filter(|item| {
                item.progress.state == State::Queued && !contents.attempts.contains_key(&item.id)
            });
            let Some(earliest) = waiting.map(|item| item.added_at).min() else {
                return;
            };
            // The file knows no order but this one.
            if let Some(item) = contents.item(id).filter(|item| item.added_at > earliest) {
                item.added_at = earliest - TimeDelta::microseconds(1);
            }
            contents.items.sort_by_key(|item| item.added_at);
        })
    }

    /// Takes finished downloads off the list. Their files stay.
    pub fn clear_finished(&self) {
        let mut contents = self.contents();
        contents
            .items
            .retain(|item| item.progress.state != State::Done);
        self.keep(&mut contents);
    }

    /// Keeps new downloads from starting. Those that run continue.
    pub fn pause_all(&self, is_paused: bool) {
        self.contents().is_paused = is_paused;
        self.changed.send_replace(());
        self.look_again.notify_one();
    }

    /// Starts an item now, whatever the settings say about starting on its own. False if it is
    /// not waiting, or if no more downloads may run.
    pub fn start(self: &Arc<Self>, id: &str) -> bool {
        let config = self.config.get();
        let mut contents = self.contents();
        let is_waiting = contents
            .item(id)
            .is_some_and(|item| item.progress.state == State::Queued);
        let may_start =
            is_waiting && !contents.attempts.contains_key(id) && contents.free_places(&config) > 0;
        if may_start {
            self.begin(&mut contents, id, Duration::ZERO);
            self.changed.send_replace(());
        }
        may_start
    }

    /// Starts downloads as places become free, for as long as the app runs.
    pub async fn run(self: Arc<Self>) {
        let mut settings = self.config.subscribe();
        let mut encoding = self.workload.encoding.changes();
        loop {
            let next = self.start_waiting();
            let next = next.map(|at| (at - Utc::now()).to_std().unwrap_or_default());
            let wait = async {
                match next {
                    Some(wait) => tokio::time::sleep(wait).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                () = wait => {}
                () = self.look_again.notified() => {}
                // An encoder that ended gives its memory back.
                _ = encoding.changed() => {}
                changed = settings.changed() => {
                    if changed.is_ok() {
                        // The queue may have to move to another file.
                        self.file.save(&self.contents().items);
                    }
                }
            }
        }
    }

    /// Starts what may start. Returns when to look again, if nothing happens until then.
    fn start_waiting(self: &Arc<Self>) -> Option<DateTime<Utc>> {
        let config = self.config.get();
        let mut contents = self.contents();
        if contents.is_paused || !config.queue.auto_download {
            return None;
        }
        let waiting: Vec<_> = contents
            .items
            .iter()
            .filter(|item| item.progress.may_start() && !contents.attempts.contains_key(&item.id))
            .map(|item| item.id.clone())
            .take(contents.free_places(&config))
            .collect();
        let seconds = |seconds: i32| Duration::from_secs(seconds.max(0) as u64);
        let mut delay = seconds(config.download.cooldown_delay_seconds);
        if !config.download.download_delay_use_dub_based {
            delay += seconds(config.download.download_delay_seconds);
        }

        let mut look_again = None;
        for id in &waiting {
            // If nothing runs, waiting cannot free any memory.
            if !contents.attempts.is_empty() {
                if let Err(reason) = self.room_for_another(&config, &contents) {
                    look_again = Some(Utc::now() + LOOK_FOR_MEMORY_AGAIN);
                    if let Some(item) = contents.item(id).filter(|i| i.progress.doing != reason) {
                        tracing::info!("{reason}; {} starts later", item.episode.title);
                        item.progress.doing = reason;
                        self.changed.send_replace(());
                    }
                    break;
                }
            }
            self.begin(&mut contents, id, delay);
            self.changed.send_replace(());
        }
        let now = Utc::now();
        let retries = contents
            .items
            .iter()
            .filter_map(|item| item.progress.retry_at);
        let next_retry = retries.filter(|at| *at > now).min();
        [look_again, next_retry].into_iter().flatten().min()
    }

    fn room_for_another(&self, config: &Config, contents: &Contents) -> Result<(), String> {
        let encoding = &self.workload.encoding;
        // Episodes that are ready take the free encoders without asking again.
        let encoders = match encodes(config) {
            true => encoding.limit().saturating_sub(encoding.running()),
            false => 0,
        };
        let running = contents.attempts.values();
        let running = running.filter(|attempt| attempt.stop.is_some());
        let running: Vec<_> = running.map(|attempt| attempt.folder.clone()).collect();
        let memory = &self.workload.memory;
        memory.has_room(&config.download, &running, encoders)
    }

    fn begin(self: &Arc<Self>, contents: &mut Contents, id: &str, delay: Duration) {
        let (stop, stopped) = oneshot::channel();
        let attempt = Attempt {
            stop: Some(stop),
            is_processing: false,
            folder: None,
        };
        contents.attempts.insert(id.to_owned(), attempt);
        let (queue, id) = (self.clone(), id.to_owned());
        tokio::spawn(async move {
            let work = async {
                tokio::time::sleep(delay).await;
                queue.download(&id).await
            };
            let result = tokio::select! {
                // Never start something that was stopped in the meantime.
                biased;
                _ = stopped => None,
                result = work => Some(result),
            };
            queue.end(&id, result).await;
        });
    }

    async fn download(self: &Arc<Self>, id: &str) -> Result<Finished, Failed> {
        let episode = {
            let mut contents = self.contents();
            let item = contents
                .item(id)
                .ok_or_else(|| Failed::for_good("Removed"))?;
            item.progress = Progress {
                retries: item.progress.retries,
                ..Progress::is(State::Downloading, "Starting download...")
            };
            let episode = item.episode.clone();
            self.keep(&mut contents);
            episode
        };
        tracing::info!("Starting {} ({})", episode.title, episode.id);
        let report = {
            let (queue, id) = (Arc::downgrade(self), id.to_owned());
            Report::new(move |news| {
                if let Some(queue) = queue.upgrade() {
                    queue.hear(&id, news);
                }
            })
        };
        let work = self.downloader.clone().download(episode, report);
        let result = AssertUnwindSafe(work).catch_unwind().await;
        // A mistake in the app itself ends the same way every time.
        result.unwrap_or_else(|_| Err(Failed::for_good("Cruncharr made a mistake. See the log.")))
    }

    fn hear(&self, id: &str, news: News) {
        let mut contents = self.contents();
        let Some(attempt) = contents.attempts.get_mut(id).filter(|a| a.stop.is_some()) else {
            return;
        };
        match &news {
            News::Step(_) => {}
            News::WorksIn(folder) => attempt.folder = Some(folder.clone()),
            News::Downloaded => {
                attempt.is_processing = true;
                self.look_again.notify_one();
            }
        }
        let state = match attempt.is_processing {
            true => State::Processing,
            false => State::Downloading,
        };
        if let Some(item) = contents.item(id) {
            item.progress.state = state;
            if let News::Step(step) = news {
                item.progress.advance(step);
            }
        }
        self.changed.send_replace(());
    }

    async fn end(&self, id: &str, result: Option<Result<Finished, Failed>>) {
        let config = self.config.get();
        let mut failed_episode = None;
        let is_finished = {
            let mut contents = self.contents();
            let attempt = contents.attempts.remove(id);
            let was_stopped = attempt.is_none_or(|attempt| attempt.stop.is_none());
            // Whoever stopped it has already said what becomes of the item.
            let item = contents.item(id).filter(|_| !was_stopped);
            if let (Some(item), Some(result)) = (item, &result) {
                record(item, result, &config);
                failed_episode = Some(item.episode.clone());
                // An incomplete one stays, or nobody would learn what is missing.
                let is_complete = matches!(result, Ok(finished) if finished.missing.is_none());
                if is_complete && config.remove_finished_download {
                    contents.items.retain(|item| item.id != id);
                }
            }
            self.keep(&mut contents);
            let is_over = |item: &Item| matches!(item.progress.state, State::Done | State::Error);
            !was_stopped && contents.attempts.is_empty() && contents.items.iter().all(is_over)
        };
        self.notify(result, failed_episode).await;
        if is_finished {
            self.notifier.queue_finished().await;
            self.finished.notify_one();
        }
    }

    async fn notify(&self, result: Option<Result<Finished, Failed>>, episode: Option<Episode>) {
        let as_json = |episode: &Episode| serde_json::to_value(episode).unwrap_or_default();
        match (result, episode) {
            (Some(Ok(finished)), Some(_)) => {
                let path = finished.path.unwrap_or_default();
                let path = path.to_string_lossy();
                self.notifier
                    .download_finished(as_json(&finished.episode), &path)
                    .await;
            }
            (Some(Err(failed)), Some(episode)) => {
                self.notifier
                    .download_failed(as_json(&episode), &failed.reason)
                    .await;
            }
            _ => {}
        }
    }
}

fn record(item: &mut Item, result: &Result<Finished, Failed>, config: &Config) {
    let name = format!("{} ({})", item.episode.title, item.episode.id);
    match result {
        Ok(finished) => {
            tracing::info!("Finished {name}");
            let doing = match (&finished.path, &finished.missing, finished.is_old) {
                (None, ..) => "Already in Sonarr".into(),
                (_, Some(missing), _) => format!("Complete, but without {missing}"),
                (_, None, true) => "Already downloaded".into(),
                (_, None, false) => "Complete".into(),
            };
            item.progress = Progress {
                percent: 100.0,
                ..Progress::is(State::Done, doing)
            };
        }
        Err(failed) => {
            tracing::error!("{name} failed: {}", failed.reason);
            let settings = &config.download;
            let retries = item.progress.retries;
            if failed.may_work_later && i64::from(retries) < settings.retry_attempts.into() {
                let seconds = i64::from(settings.retry_delay_seconds)
                    .saturating_mul(3_i64.saturating_pow(retries))
                    .min(settings.retry_max_delay_seconds.into())
                    .max(1);
                let delay = TimeDelta::seconds(seconds);
                item.progress.retry_in(delay, &failed.reason);
            } else {
                item.progress = Progress::is(State::Error, format!("Error: {}", failed.reason));
            }
        }
    }
}

#[cfg(test)]
mod tests;
