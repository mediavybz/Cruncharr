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

    /// The series that an episode or film belongs to, as `resolve` finds it.
    pub async fn resolve_show_of(
        &self,
        episode: &catalog::Episode,
    ) -> Result<Option<Series>, Failure> {
        let show_id = episode.series_id.as_deref().unwrap_or_default();
        let title = &episode.series_title;
        let by_title = self.resolve(show_id, title, "").await?;
        if by_title.is_some() || show_id.is_empty() {
            return Ok(by_title);
        }
        // A request often comes without the description.
        let known = episode.description.clone();
        let description = match known.filter(|text| !text.trim().is_empty()) {
            None => self.catalog.episode(&episode.id, None).await?.description,
            known => known,
        };
        self.resolve(show_id, title, &description.unwrap_or_default())
            .await
    }

    /// The series, or nothing if it is not in Sonarr or cannot be told from another one. An error
    /// means that it is not known yet.
    ///
    /// The name of a film may not tell which show it belongs to. `description` often does.
    pub async fn resolve(
        &self,
        show_id: &str,
        title: &str,
        description: &str,
    ) -> Result<Option<Series>, Failure> {
        let library = self.sonarr.series().await?;
        let index = TitleIndex::new(&library);
        if let Some(series) = index
            .find(title)
            .or_else(|| index.find_collection_parent(title))
        {
            return Ok(Some(series.clone()));
        }
        let by_title = index.candidates(title);
        let mut candidates = index.candidates_with(title, description);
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
                    let Some(is_same) = self.compare(title, provider, series).await? else {
                        // Any show can be mentioned, so a mention alone does not have to wait.
                        if by_title.iter().all(|other| other.id != series.id) {
                            continue;
                        }
                        return Err(Failure::new(format!(
                            "Sonarr has no episodes yet for '{}', so the identity of '{title}' \
                             cannot be verified yet.",
                            series.title
                        )));
                    };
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

    /// Nothing if Sonarr does not know the episodes of the series yet.
    async fn compare(
        &self,
        title: &str,
        provider: &[catalog::Episode],
        series: &Series,
    ) -> Result<Option<bool>, Failure> {
        if provider.is_empty() {
            return Err(Failure::new(format!(
                "Crunchyroll lists no episodes for '{title}', so its Sonarr identity cannot be \
                 verified yet."
            )));
        }
        let sonarr = self.sonarr.episodes(series.id, Age::Names).await?;
        if sonarr.is_empty() {
            return Ok(None);
        }
        let agree = titles::episodes_agree(
            provider.iter().map(|episode| episode.title.as_str()),
            sonarr.iter().map(|episode| episode.title.as_str()),
        );
        Ok(Some(agree || is_film_of(series, provider, &sonarr)))
    }
}

/// A film has only one title to compare. It belongs to a show that has it as a special.
fn is_film_of(series: &Series, provider: &[catalog::Episode], sonarr: &[Episode]) -> bool {
    let name_of =
        |episode: &catalog::Episode| titles::normalize(titles::without_dub(&episode.title));
    let name = name_of(&provider[0]);
    let is_one_video = provider.iter().all(|episode| name_of(episode) == name);
    let longest = provider.iter().map(|episode| episode.duration_ms).max();
    let minutes = longest.unwrap_or_default() / 60_000;
    !name.is_empty()
        && is_one_video
        && titles::find_film(&provider[0].title, minutes as i32, &series.title, sonarr).is_some()
}
