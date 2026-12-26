//! Keeps the queue across restarts.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::{fs, io};

use chrono::Utc;

use super::item::{Item, Progress, State};
use crate::config::ConfigStore;
use crate::{files, json};

pub struct QueueFile {
    config: Arc<ConfigStore>,
    /// Set if the saved queue could be neither read nor put aside. Saving would destroy it.
    broken: Mutex<Option<PathBuf>>,
}

impl QueueFile {
    pub fn new(config: Arc<ConfigStore>) -> Self {
        Self {
            config,
            broken: Mutex::default(),
        }
    }

    fn path(&self) -> PathBuf {
        PathBuf::from(&self.config.get().queue.queue_file_path)
    }

    pub fn load(&self) -> Vec<Item> {
        let path = self.path();
        let content = match fs::read(&path) {
            Ok(content) => content,
            Err(missing) if missing.kind() == io::ErrorKind::NotFound => return Vec::new(),
            Err(error) => {
                self.protect(path, &error.to_string());
                return Vec::new();
            }
        };
        if content.trim_ascii().is_empty() {
            return Vec::new();
        }
        match json::from_slice::<Vec<Item>>(&content) {
            Ok(mut items) => {
                items.iter_mut().for_each(continue_after_restart);
                items
            }
            Err(error) => {
                let time = Utc::now().format("%Y%m%d-%H%M%S");
                let aside = PathBuf::from(format!("{}.corrupt-{time}", path.display()));
                match fs::rename(&path, &aside) {
                    Ok(()) => tracing::error!(
                        "The saved queue is damaged ({error}). It was kept as {}, and the queue \
                         starts empty.",
                        aside.display()
                    ),
                    Err(_) => self.protect(path, &error.to_string()),
                }
                Vec::new()
            }
        }
    }

    fn protect(&self, path: PathBuf, error: &str) {
        tracing::error!(
            "The saved queue in {} cannot be read: {error}. It is left as it is, so the queue will \
             not be saved until that is fixed and Cruncharr is restarted.",
            path.display()
        );
        *self.broken.lock().unwrap() = Some(path);
    }

    /// Saves what is not finished. False if it is not on the disk now.
    pub fn save(&self, items: &[Item]) -> bool {
        let path = self.path();
        if self.broken.lock().unwrap().as_ref() == Some(&path) {
            return false;
        }
        let is_finished = |item: &&Item| matches!(item.progress.state, State::Done | State::Error);
        let unfinished: Vec<_> = items.iter().filter(|item| !is_finished(item)).collect();
        let saved = match unfinished.is_empty() {
            true => remove(&path),
            false => serde_json::to_vec_pretty(&unfinished)
                .map_err(io::Error::from)
                .and_then(|content| files::write(&path, &content)),
        };
        if let Err(error) = &saved {
            tracing::error!(
                "The queue could not be saved to {}: {error}",
                path.display()
            );
        }
        saved.is_ok()
    }
}

fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Work that was interrupted starts again. What the user paused stays paused.
fn continue_after_restart(item: &mut Item) {
    let progress = &mut item.progress;
    let waited_long_enough = progress.retry_at.is_some() && !progress.waits_for_retry();
    if progress.state.is_running() || waited_long_enough {
        *progress = Progress::is(State::Queued, "Queued");
    }
}
