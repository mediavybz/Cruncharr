//! Finds the Sonarr series that is the same show as one on Crunchyroll.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::titles::{self, TitleIndex};
use super::{Age, Episode, Series, Sonarr};
use crate::catalog;
use crate::crunchyroll::Catalog;
use crate::http::Failure;

/// Comparing the episodes of two shows takes many requests, and the result rarely changes.
const COMPARISON_LASTS: Duration = Duration::from_secs(24 * 60 * 60);

pub struct Identities {
    sonarr: Arc<Sonarr>,
    catalog: Arc<Catalog>,
    compared: tokio::sync::Mutex<HashMap<Pair, (Instant, bool)>>,
}

/// A show on Crunchyroll and a series in Sonarr.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Pair {
    show: String,
    title: String,
    sonarr_id: i32,
    tvdb_id: i32,
}

impl Identities {
    pub fn new(sonarr: Arc<Sonarr>, catalog: Arc<Catalog>) -> Self {
        Self {
            sonarr,
            catalog,
            compared: tokio::sync::Mutex::default(),
        }
    }

    /// The series, or nothing if it is not in Sonarr or cannot be told from another one. An error
    /// means that it is not known yet.
    pub async fn resolve(&self, show_id: &str, title: &str) -> Result<Option<Series>, Failure> {
        let library = self.sonarr.series().await?;
        let index = TitleIndex::new(&library);
        if let Some(series) = index
            .find(title)
            .or_else(|| index.find_collection_parent(title))
        {
            return Ok(Some(series.clone()));
        }
        let mut candidates = index.candidates(title);
        if candidates.is_empty() || show_id.is_empty() {
            return Ok(None);
        }
        // The show itself may be known to Sonarr without being in the library. A series that only
        // resembles it, or shares its episode titles, is then the wrong one.
        let found = self.sonarr.look_up(title).await?;
        let named = TitleIndex::new(&found).exact(title);
        if !named.is_empty() {
            candidates.retain(|series| {
                named.iter().any(|other| other.tvdb_id == series.tvdb_id)
                    || titles::is_edition_of(title, series)
            });
        }
        let mut confirmed = Vec::new();
        let mut episodes = None;
        let mut compared = self.compared.lock().await;
        for series in candidates {
            let pair = Pair {
                show: show_id.to_owned(),
                title: title.to_owned(),
                sonarr_id: series.id,
                tvdb_id: series.tvdb_id,
            };
            let known = compared.get(&pair);
            let known = known.filter(|(at, _)| at.elapsed() < COMPARISON_LASTS);
            let is_same = match known {
                Some((_, is_same)) => *is_same,
                None => {
                    let provider = match &episodes {
                        Some(known) => known,
                        None => episodes.insert(self.catalog.series_episodes(show_id).await?),
                    };
                    let is_same = self.compare(title, provider, series).await?;
                    compared.insert(pair, (Instant::now(), is_same));
                    is_same
                }
            };
            if is_same {
                confirmed.push(series.clone());
            }
        }
        // Two editions with the same episode titles cannot be told apart.
        let only = confirmed.pop().filter(|_| confirmed.is_empty());
        tracing::debug!(
            "Sonarr series for {title} ({show_id}): {}",
            only.as_ref().map_or("none", |series| &series.title)
        );
        Ok(only)
    }

    async fn compare(
        &self,
        title: &str,
        provider: &[catalog::Episode],
        series: &Series,
    ) -> Result<bool, Failure> {
        if provider.is_empty() {
            return Err(Failure::new(format!(
                "Crunchyroll lists no episodes for '{title}', so its Sonarr identity cannot be \
                 verified yet."
            )));
        }
        let sonarr = self.sonarr.episodes(series.id, Age::Names).await?;
        if sonarr.is_empty() {
            return Err(Failure::new(format!(
                "Sonarr has no episodes yet for '{}', so the identity of '{title}' cannot be \
                 verified yet.",
                series.title
            )));
        }
        Ok(titles::episodes_agree(
            provider.iter().map(|episode| episode.title.as_str()),
            sonarr.iter().map(|episode| episode.title.as_str()),
        ) || is_film_of(series, provider, &sonarr))
    }
}

/// A film has only one title to compare. It belongs to a show that has it as a special.
fn is_film_of(series: &Series, provider: &[catalog::Episode], sonarr: &[Episode]) -> bool {
    let name = titles::normalize(&provider[0].title);
    let is_one_video = provider
        .iter()
        .all(|episode| titles::normalize(&episode.title) == name);
    let longest = provider.iter().map(|episode| episode.duration_ms).max();
    let minutes = longest.unwrap_or_default() / 60_000;
    !name.is_empty()
        && is_one_video
        && titles::find_film(&provider[0].title, minutes as i32, &series.title, sonarr).is_some()
}
