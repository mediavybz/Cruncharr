//! Limits how much is processed at the same time.

use std::sync::Arc;

use tokio::sync::watch;

use super::MemoryBudget;
use crate::config::{Config, ConfigStore};

pub struct Workload {
    /// Muxing, and everything after it.
    pub processing: Lane,
    /// Encoding takes far longer than muxing, so it has a limit of its own.
    pub encoding: Lane,
    pub memory: MemoryBudget,
}

/// Work of one kind. Its limit follows the settings.
pub struct Lane {
    config: Arc<ConfigStore>,
    limit: fn(&Config) -> i32,
    running: watch::Sender<usize>,
}

/// A place in a lane, for as long as it is kept.
pub struct Slot(watch::Sender<usize>);

impl Workload {
    pub fn new(config: Arc<ConfigStore>, memory: MemoryBudget) -> Self {
        Self {
            processing: Lane::new(config.clone(), |config| {
                config.queue.simultaneous_processing_jobs
            }),
            encoding: Lane::new(config, |config| config.queue.max_simultaneous_transcodes),
            memory,
        }
    }
}

impl Lane {
    fn new(config: Arc<ConfigStore>, limit: fn(&Config) -> i32) -> Self {
        Self {
            config,
            limit,
            running: watch::Sender::new(0),
        }
    }

    /// At least one. A limit of 0 would hold everything back forever.
    pub fn limit(&self) -> usize {
        (self.limit)(&self.config.get()).max(1) as usize
    }

    pub fn running(&self) -> usize {
        *self.running.borrow()
    }

    pub fn changes(&self) -> watch::Receiver<usize> {
        self.running.subscribe()
    }

    pub async fn enter(&self) -> Slot {
        let mut running = self.running.subscribe();
        let mut settings = self.config.subscribe();
        loop {
            let limit = self.limit();
            let entered = self.running.send_if_modified(|running| {
                let is_free = *running < limit;
                *running += usize::from(is_free);
                is_free
            });
            if entered {
                return Slot(self.running.clone());
            }
            tokio::select! {
                _ = running.changed() => {}
                _ = settings.changed() => {}
            }
        }
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.send_modify(|running| *running -= 1);
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[tokio::test]
    async fn a_lane_lets_in_as_many_as_the_settings_allow() {
        let dir = tempfile::tempdir().unwrap();
        let config = Arc::new(ConfigStore::open(dir.path().join("cruncharr.yaml")));
        let set = |limit| {
            let change = |config: &mut Config| {
                config.queue.max_simultaneous_transcodes = limit;
                Ok(())
            };
            config.update(change).unwrap();
        };
        set(0);
        let lane = Lane::new(config.clone(), |config| {
            config.queue.max_simultaneous_transcodes
        });
        let full = Duration::from_millis(50);

        let first = lane.enter().await;
        assert!(tokio::time::timeout(full, lane.enter()).await.is_err());
        let (second, ()) = tokio::join!(lane.enter(), async { set(2) });
        assert_eq!(lane.running(), 2);
        let (third, ()) = tokio::join!(lane.enter(), async { drop(first) });
        drop((second, third));
        assert_eq!(lane.running(), 0);
    }
}
