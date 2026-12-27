//! Keeps Sonarr from fetching an episode that is being downloaded here.
//!
//! Sonarr goes on looking for a monitored episode while it is downloaded and encoded, and in the
//! end both copies are imported. Queued episodes are therefore not monitored. They are monitored
//! again once their file is imported, or when the download failed or was removed.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{DateTime, TimeDelta, Utc};
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

use super::file::StateFile;
use super::server;
use crate::config::ConfigStore;
use crate::history::History;
use crate::http::Failure;
use crate::sonarr::{Age, Sonarr};

/// An episode without a match in Sonarr is looked for again after this time.
const LOOK_AGAIN: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Hold {
    episode_id: String,
    server: String,
    sonarr_episode_id: i32,
    /// False if the user did not have the episode monitored in the first place.
    unmonitored: bool,
    last_queued_utc: DateTime<Utc>,
}

#[derive(Default)]
struct State {
    /// Read from the file when it is first needed.
    holds: Option<Vec<Hold>>,
    looked_for: HashMap<String, Instant>,
    /// What Sonarr still monitors although it should not, because it did not answer.
    monitored: HashSet<i32>,
}

pub struct Holds {
    config: Arc<ConfigStore>,
    sonarr: Arc<Sonarr>,
    history: Arc<History>,
    file: StateFile<Hold>,
    state: Mutex<State>,
    /// A download leaves the queue a moment before its import is registered.
    release_after: TimeDelta,
    /// An import that takes longer than this is not coming. Sonarr may fetch the episode then.
    give_up_after: TimeDelta,
}

impl Holds {
    pub fn new(config: Arc<ConfigStore>, sonarr: Arc<Sonarr>, history: Arc<History>) -> Self {
        Self {
            file: StateFile::new(config.dir().join("sonarr-monitoring-holds.json")),
            config,
            sonarr,
            history,
            state: Mutex::default(),
            release_after: TimeDelta::minutes(10),
            give_up_after: TimeDelta::hours(24),
        }
    }

    /// Whether Sonarr looks after all episodes itself again.
    pub async fn is_empty(&self) -> bool {
        let state = self.state.lock().await;
        state.holds.as_ref().is_none_or(Vec::is_empty)
    }

    /// Holds the episodes that are queued now, and releases those that are done.
    pub async fn update(
        &self,
        mut queued: HashSet<String>,
        importing: HashSet<String>,
    ) -> Result<(), String> {
        let settings = self.config.get().sonarr.clone();
        if !settings.enabled {
            return Ok(());
        }
        if !settings.unmonitor_premium_requests {
            queued.clear();
        }
        let server = server(&settings);
        let state = &mut *self.state.lock().await;
        let holds = match &mut state.holds {
            Some(holds) => holds,
            None => state.holds.insert(self.file.read()?),
        };
        let now = Utc::now();
        for hold in holds.iter_mut() {
            if hold.server == server && queued.contains(&hold.episode_id) {
                hold.last_queued_utc = now;
            }
        }

        state.looked_for.retain(|id, _| queued.contains(id));
        let is_new = |id: &&String| {
            let is_held = |hold: &Hold| hold.server == server && hold.episode_id == **id;
            let last = state.looked_for.get(*id);
            !holds.iter().any(is_held) && last.is_none_or(|at| at.elapsed() >= LOOK_AGAIN)
        };
        let new: HashSet<_> = queued.iter().filter(is_new).cloned().collect();
        for id in &new {
            state.looked_for.insert(id.clone(), Instant::now());
        }
        if !new.is_empty() {
            let monitored = self.hold(holds, &new, &server).await?;
            state.monitored.extend(monitored);
        }
        state.monitored.retain(|id| {
            let mut own = holds.iter().filter(|hold| hold.server == server);
            own.any(|hold| hold.sonarr_episode_id == *id && queued.contains(&hold.episode_id))
        });
        let held = self.unmonitor(&mut state.monitored).await;
        let released = self.release(holds, &queued, &importing, &server).await;
        held.and(released)
    }

    /// Takes everything from the list that Sonarr leaves alone now.
    async fn unmonitor(&self, episodes: &mut HashSet<i32>) -> Result<(), String> {
        if episodes.is_empty() {
            return Ok(());
        }
        let is_gone = |failure: &Failure| failure.status == Some(StatusCode::NOT_FOUND);
        let all: Vec<_> = episodes.iter().copied().collect();
        match self.sonarr.set_episodes_monitored(&all, false).await {
            // Sonarr refuses all of them if one is no longer there.
            Err(failure) if is_gone(&failure) => {
                for id in &all {
                    match self.sonarr.set_episodes_monitored(&[*id], false).await {
                        Err(failure) if !is_gone(&failure) => return Err(failure.to_string()),
                        _ => episodes.remove(id),
                    };
                }
            }
            Err(failure) => return Err(failure.to_string()),
            Ok(()) => episodes.clear(),
        }
        tracing::info!("Sonarr leaves {} queued episodes alone for now", all.len());
        Ok(())
    }

    /// Notes the episodes, and returns those that Sonarr still monitors.
    async fn hold(
        &self,
        holds: &mut Vec<Hold>,
        episodes: &HashSet<String>,
        server: &str,
    ) -> Result<Vec<i32>, String> {
        let mut found = Vec::new();
        for show in self.history.shows()? {
            let Some(series_id) = show.sonarr_id else {
                continue;
            };
            let matched = show
                .episodes()
                .filter(|episode| episodes.contains(&episode.id));
            found.extend(matched.filter_map(|e| Some((e.id.clone(), series_id, e.sonarr_id?))));
        }
        let mut seen = HashSet::new();
        found.retain(|(id, ..)| seen.insert(id.clone()));
        if found.is_empty() {
            return Ok(Vec::new());
        }
        let mut monitored = HashSet::new();
        let series: HashSet<_> = found.iter().map(|(_, series, _)| *series).collect();
        for id in series {
            let episodes = self.sonarr.episodes(id, Age::Now).await?;
            monitored.extend(episodes.iter().filter(|e| e.monitored).map(|e| e.id));
        }
        let mut changed = Vec::new();
        for (episode_id, _, sonarr_episode_id) in found {
            // Several dubs share one episode in Sonarr. Only the first of them changes it.
            let unmonitored = monitored.remove(&sonarr_episode_id);
            if unmonitored {
                changed.push(sonarr_episode_id);
            }
            holds.push(Hold {
                episode_id,
                server: server.to_owned(),
                sonarr_episode_id,
                unmonitored,
                last_queued_utc: Utc::now(),
            });
        }
        // Saved first. If the app stopped in between, the episode would never be monitored again.
        self.file.write(holds)?;
        Ok(changed)
    }

    async fn release(
        &self,
        holds: &mut Vec<Hold>,
        queued: &HashSet<String>,
        importing: &HashSet<String>,
        server: &str,
    ) -> Result<(), String> {
        let is_done = |hold: &Hold| {
            let since = Utc::now() - hold.last_queued_utc;
            !queued.contains(&hold.episode_id)
                && since >= self.release_after
                && (!importing.contains(&hold.episode_id) || since >= self.give_up_after)
        };
        let mut episodes: HashMap<i32, (bool, bool)> = HashMap::new();
        for hold in holds.iter().filter(|hold| hold.server == server) {
            let (done, unmonitored) = episodes
                .entry(hold.sonarr_episode_id)
                .or_insert((true, false));
            *done &= is_done(hold);
            *unmonitored |= hold.unmonitored;
        }
        let mut result = Ok(());
        for (id, (done, unmonitored)) in episodes {
            if !done {
                continue;
            }
            // One request for each. Sonarr refuses all of them if one is no longer there.
            if unmonitored {
                match self.sonarr.set_episodes_monitored(&[id], true).await {
                    Err(failure) if failure.status == Some(StatusCode::NOT_FOUND) => {
                        tracing::info!("Sonarr no longer has episode {id}");
                    }
                    Err(failure) => {
                        result = result.and(Err(failure.to_string()));
                        continue;
                    }
                    Ok(()) => {}
                }
            }
            holds.retain(|hold| hold.server != server || hold.sonarr_episode_id != id);
            self.file.write(holds)?;
        }
        result
    }
}

#[cfg(test)]
impl Holds {
    pub fn set_limits(&mut self, release_after: TimeDelta, give_up_after: TimeDelta) {
        self.release_after = release_after;
        self.give_up_after = give_up_after;
    }
}
