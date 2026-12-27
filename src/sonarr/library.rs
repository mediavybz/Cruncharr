//! Knows which shows on Crunchyroll are already in Sonarr.
//!
//! Checking the whole catalog takes minutes, so it runs in the background and its results are
//! kept in a file.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use chrono::{DateTime, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::watch;

use super::titles::TitleIndex;
use super::{Connection, Identities, Series, Sonarr};
use crate::catalog;
use crate::crunchyroll::Catalog;
use crate::files;
use crate::http::Failure;

const CHECK_EVERY: Duration = Duration::from_secs(5 * 60);
const RESULT_LASTS: TimeDelta = TimeDelta::days(1);
/// Progress is saved after this many shows, in case the app is stopped.
const SAVE_EVERY: usize = 25;

pub struct Library {
    sonarr: Arc<Sonarr>,
    identities: Arc<Identities>,
    catalog: Arc<Catalog>,
    path: PathBuf,
    known: Mutex<Known>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Known {
    /// Changes with the address or the key of Sonarr. The key itself is not stored.
    connection: String,
    /// Changes with the series in Sonarr and their names.
    library: String,
    matches: HashMap<String, Match>,
    /// Shows that are not in Sonarr although a name there is similar.
    rejected: HashMap<String, Rejected>,
    #[serde(skip)]
    pending: HashSet<String>,
    #[serde(skip)]
    failures: Vec<Unverified>,
    #[serde(skip)]
    is_unavailable: bool,
    #[serde(skip)]
    checked: Option<Instant>,
    /// Closes when the check that is running has ended.
    #[serde(skip)]
    running: Option<watch::Receiver<()>>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Match {
    title: String,
    sonarr_id: i32,
    tvdb_id: i32,
    expires: DateTime<Utc>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Rejected {
    title: String,
    expires: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Unverified {
    pub series_id: String,
    pub title: String,
    pub reason: String,
}

/// What is known so far.
#[derive(Debug, Default)]
pub struct Verified {
    /// Sonarr's ids by the ids of the shows on Crunchyroll.
    pub matches: HashMap<String, i32>,
    /// Shows that still have to be checked. They may have an earlier result.
    pub pending: Vec<String>,
    pub is_checking: bool,
    pub is_unavailable: bool,
    pub failures: Vec<Unverified>,
}

impl Library {
    pub fn new(
        sonarr: Arc<Sonarr>,
        identities: Arc<Identities>,
        catalog: Arc<Catalog>,
        path: PathBuf,
    ) -> Self {
        let known = match std::fs::read(&path) {
            Ok(content) => serde_json::from_slice(&content).unwrap_or_else(|error| {
                tracing::warn!("The known Sonarr series will be looked for again: {error}");
                Known::default()
            }),
            Err(_) => Known::default(),
        };
        Self {
            sonarr,
            identities,
            catalog,
            path,
            known: Mutex::new(known),
        }
    }

    /// The shows that are in Sonarr as far as known, after starting a check if it is time for one.
    pub fn verified(self: &Arc<Self>, series: &Arc<Vec<Series>>) -> Verified {
        let connection = Connection::new(&self.sonarr.config.get().sonarr);
        let connection = hash(&format!("{connection:?}"));
        let library = hash_of(series);
        let mut known = self.known.lock().unwrap();
        if known.connection != connection {
            *known = Known::default();
        } else if known.library != library {
            *known = carried_over(&known, series);
        }
        (known.connection, known.library) = (connection, library);

        let is_due = known.checked.is_none_or(|at| at.elapsed() >= CHECK_EVERY);
        if is_due && !known.is_checking() {
            let (running, ended) = watch::channel(());
            known.running = Some(ended);
            let (this, series) = (self.clone(), series.clone());
            let library = known.library.clone();
            tokio::spawn(async move {
                this.check(&series, &library).await;
                drop(running);
            });
        }
        Verified {
            matches: known
                .matches
                .iter()
                .map(|(id, found)| (id.clone(), found.sonarr_id))
                .collect(),
            pending: known.pending.iter().cloned().collect(),
            is_checking: known.is_checking(),
            is_unavailable: known.is_unavailable,
            failures: known.failures.clone(),
        }
    }

    /// Waits for the check that is running.
    pub async fn finished(&self) {
        let running = self.known.lock().unwrap().running.clone();
        if let Some(mut running) = running {
            while running.changed().await.is_ok() {}
        }
    }

    async fn check(&self, series: &[Series], library: &str) {
        let result = self.check_catalog(series, library).await;
        let Some(mut known) = self.current(library) else {
            return;
        };
        if let Err(failure) = result {
            tracing::warn!("The catalog could not be compared with Sonarr: {failure}");
            known.is_unavailable = true;
        }
        known.checked = Some(Instant::now());
        self.save(&known);
    }

    async fn check_catalog(&self, series: &[Series], library: &str) -> Result<(), Failure> {
        let catalog = self.catalog.browse(None).await?;
        if catalog.is_empty() {
            return Err(Failure::new("Crunchyroll sent an empty catalog"));
        }
        let about = |show: &catalog::Series| match show.content_type.as_str() {
            "movie_listing" => show.description.clone().unwrap_or_default(),
            _ => String::new(),
        };
        let titles: HashMap<_, _> = catalog
            .iter()
            .filter(|show| !show.title.trim().is_empty())
            .map(|show| (show.id.as_str(), show.title.as_str()))
            .collect();
        let mut unsure = Vec::new();
        let failed_before;
        {
            let Some(mut known) = self.current(library) else {
                return Ok(());
            };
            let index = TitleIndex::new(series);
            let now = Utc::now();
            known.pending.clear();
            failed_before = std::mem::take(&mut known.failures);
            known.is_unavailable = false;
            let is_same = |id: &str, title: &str| titles.get(id) == Some(&title);
            known.matches.retain(|id, found| is_same(id, &found.title));
            known
                .rejected
                .retain(|id, other| other.expires > now && is_same(id, &other.title));
            for show in catalog.iter() {
                let Some(title) = titles.get(show.id.as_str()) else {
                    continue;
                };
                if let Some(exact) = index.find(title) {
                    known.accept(&show.id, title, exact);
                    continue;
                }
                let is_known = known.rejected.contains_key(&show.id)
                    || known.matches.get(&show.id).is_some_and(|m| m.expires > now);
                let about = about(show);
                if !is_known
                    && show.episode_count != Some(0)
                    && !index.candidates_with(title, &about).is_empty()
                {
                    known.pending.insert(show.id.clone());
                    unsure.push((show.id.clone(), (*title).to_owned(), about));
                }
            }
            // Earlier results that may be outdated come first.
            unsure.sort_by_key(|(id, ..)| !known.matches.contains_key(id));
            tracing::info!(
                "{} shows on Crunchyroll are in Sonarr by name, {} have to be compared by episodes",
                known.matches.len(),
                unsure.len()
            );
        }

        for (count, (id, title, about)) in unsure.iter().enumerate() {
            let result = self.identities.resolve(id, title, about).await;
            // Once the library has changed, a new check has taken over.
            let Some(mut known) = self.current(library) else {
                return Ok(());
            };
            match result {
                Ok(Some(found)) => known.accept(id, title, &found),
                Ok(None) => {
                    known.matches.remove(id);
                    let rejected = Rejected {
                        title: title.clone(),
                        expires: Utc::now() + RESULT_LASTS,
                    };
                    known.rejected.insert(id.clone(), rejected);
                }
                Err(failure) => {
                    let failed = Unverified {
                        series_id: id.clone(),
                        title: title.clone(),
                        reason: failure.to_string(),
                    };
                    // The checks go on every few minutes. The log should not repeat itself.
                    if !failed_before.contains(&failed) {
                        tracing::warn!("{title} could not be compared with Sonarr: {failure}");
                    }
                    known.is_unavailable = true;
                    known.failures.push(failed);
                    continue;
                }
            }
            known.pending.remove(id);
            if count % SAVE_EVERY == SAVE_EVERY - 1 {
                self.save(&known);
            }
        }
        Ok(())
    }

    /// What is known, unless it is about another library by now.
    fn current(&self, library: &str) -> Option<MutexGuard<'_, Known>> {
        let known = self.known.lock().unwrap();
        (known.library == library).then_some(known)
    }

    fn save(&self, known: &Known) {
        let saved = serde_json::to_vec(known)
            .map_err(std::io::Error::from)
            .and_then(|content| files::write(&self.path, &content));
        if let Err(error) = saved {
            tracing::warn!("The known Sonarr series could not be saved: {error}");
        }
    }
}

impl Known {
    fn is_checking(&self) -> bool {
        let running = self.running.as_ref();
        running.is_some_and(|running| running.has_changed().is_ok())
    }

    fn accept(&mut self, id: &str, title: &str, series: &Series) {
        let found = Match {
            title: title.to_owned(),
            sonarr_id: series.id,
            tvdb_id: series.tvdb_id,
            expires: Utc::now() + RESULT_LASTS,
        };
        self.matches.insert(id.to_owned(), found);
        self.rejected.remove(id);
    }
}

/// Keeps what is still likely after a change in Sonarr, but has it checked again. A new series can
/// make a title ambiguous, or be the right one for a show that was rejected before.
fn carried_over(known: &Known, series: &[Series]) -> Known {
    let is_there = |found: &Match| {
        let same =
            |series: &Series| series.id == found.sonarr_id && series.tvdb_id == found.tvdb_id;
        series.iter().any(same)
    };
    let kept = known.matches.iter().filter(|(_, found)| is_there(found));
    let matches: HashMap<_, _> = kept
        .map(|(id, found)| {
            let outdated = Match {
                expires: DateTime::UNIX_EPOCH,
                ..found.clone()
            };
            (id.clone(), outdated)
        })
        .collect();
    Known {
        pending: matches.keys().cloned().collect(),
        matches,
        ..Known::default()
    }
}

fn hash_of(series: &[Series]) -> String {
    let mut names: Vec<_> = series
        .iter()
        .map(|series| {
            let mut titles: Vec<_> = series.titles().collect();
            titles.sort_unstable();
            (series.id, series.tvdb_id, titles)
        })
        .collect();
    names.sort_unstable();
    hash(&format!("{names:?}"))
}

fn hash(text: &str) -> String {
    format!("{:x}", Sha256::digest(text))
}

#[cfg(test)]
mod tests;
