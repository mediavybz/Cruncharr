//! Reads Crunchyroll's catalog. Everything here also works for visitors who are not signed in.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use futures_util::{stream, StreamExt, TryStreamExt};
use reqwest::header::CONTENT_LENGTH;
use serde::de::DeserializeOwned;
use tokio::sync::Mutex;

use super::answers::{read_page, CatalogEntry, EpisodeDetail, Page, Release, SeasonDetail};
use super::numbering;
use super::search::id_from_link;
use super::{address, Session, API};
use crate::catalog::{Episode, Season, Series};
use crate::http::{send, Failure, Http};

const PAGE: usize = 100;
const BROWSE_LASTS: Duration = Duration::from_secs(15 * 60);
/// Seasons loaded at the same time. A long show has dozens.
pub const AT_ONCE: usize = 4;

/// The language for titles and descriptions.
#[derive(Debug, Clone, Copy)]
pub struct TextLanguage<'a> {
    pub locale: &'a str,
    /// Leaves a text out if there is none in this language.
    pub only: bool,
}

pub struct Catalog {
    pub(super) http: Arc<Http>,
    pub(super) session: Arc<Session>,
    browse: Mutex<Option<Browse>>,
}

/// The whole catalog, as one viewer sees it in one language.
struct Browse {
    viewer: String,
    locale: Option<String>,
    loaded: Instant,
    series: Arc<Vec<Series>>,
}

pub(super) fn text_query(language: Option<TextLanguage<'_>>) -> Vec<(&str, &str)> {
    let mut query = vec![("preferred_audio_language", "ja-JP")];
    if let Some(language) = language.filter(|language| !language.locale.is_empty()) {
        query.push(("locale", language.locale));
        if language.only {
            query.push(("force_locale", language.locale));
        }
    }
    query
}

impl Catalog {
    pub fn new(http: Arc<Http>, session: Arc<Session>) -> Self {
        Self {
            http,
            session,
            browse: Mutex::default(),
        }
    }

    /// Loads a list of results.
    pub(super) async fn load<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, &str)],
    ) -> Result<Page<T>, Failure> {
        let token = self.session.catalog_token().await?;
        let request = self
            .http
            .get(&address(API, path))
            .query(query)
            .bearer_auth(token);
        let result = match self.http.load(request).await {
            Ok(reply) => read_page(&reply.text)
                .map_err(|error| Failure::new(format!("the answer could not be read: {error}"))),
            Err(failure) => Err(failure),
        };
        result.inspect_err(|failure| tracing::error!("Crunchyroll's {path} failed: {failure}"))
    }

    pub async fn series(
        &self,
        id: &str,
        language: Option<TextLanguage<'_>>,
    ) -> Result<Series, Failure> {
        let id = id_from_link(id);
        let path = format!("/content/v2/cms/series/{id}");
        let query = text_query(language);
        let (entry, seasons) = tokio::try_join!(
            self.load::<CatalogEntry>(&path, &query),
            self.seasons(&id, None)
        )?;
        let entry = entry.items.into_iter().next();
        let entry = entry.ok_or_else(|| Failure::new("Crunchyroll does not have this series"))?;
        let seasons = seasons.into_iter().map(|season| Season {
            season_number: numbering::season_number(
                season.season_number,
                Some(&season.title),
                None,
                season.identifier.as_deref(),
            ),
            id: season.id,
            title: season.title,
            identifier: season.identifier,
            episodes: Vec::new(),
        });
        Ok(Series {
            seasons: seasons.collect(),
            ..entry.into_series("series")
        })
    }

    /// The seasons with the numbers Crunchyroll gives them. Each dub is a season of its own.
    pub async fn seasons(
        &self,
        series_id: &str,
        language: Option<TextLanguage<'_>>,
    ) -> Result<Vec<SeasonDetail>, Failure> {
        let path = format!("/content/v2/cms/series/{series_id}/seasons");
        Ok(self.load(&path, &text_query(language)).await?.items)
    }

    pub async fn season_details(
        &self,
        season_id: &str,
        language: Option<TextLanguage<'_>>,
    ) -> Result<Vec<EpisodeDetail>, Failure> {
        let path = format!("/content/v2/cms/seasons/{season_id}/episodes");
        Ok(self.load(&path, &text_query(language)).await?.items)
    }

    pub async fn season_episodes(
        &self,
        season_id: &str,
        language: Option<TextLanguage<'_>>,
    ) -> Result<Vec<Episode>, Failure> {
        let details = self.season_details(season_id, language).await?;
        Ok(details.into_iter().map(Episode::from).collect())
    }

    /// All episodes of a series, in the order of its seasons.
    pub async fn series_episodes(&self, series_id: &str) -> Result<Vec<Episode>, Failure> {
        let seasons = self.seasons(&id_from_link(series_id), None).await?;
        let loads = seasons
            .iter()
            .map(|season| self.season_episodes(&season.id, None));
        let episodes: Vec<_> = stream::iter(loads.collect::<Vec<_>>())
            .buffered(AT_ONCE)
            .try_collect()
            .await?;
        Ok(episodes.into_iter().flatten().collect())
    }

    pub async fn episode(
        &self,
        id: &str,
        language: Option<TextLanguage<'_>>,
    ) -> Result<Episode, Failure> {
        let id = id_from_link(id);
        let mut detail = self.episode_detail(&id, language).await?;
        self.remove_dead_versions(&mut detail).await;
        Ok(detail.into())
    }

    async fn episode_detail(
        &self,
        id: &str,
        language: Option<TextLanguage<'_>>,
    ) -> Result<EpisodeDetail, Failure> {
        let path = format!("/content/v2/cms/episodes/{id}");
        let found = self
            .load(&path, &text_query(language))
            .await?
            .items
            .into_iter()
            .next();
        found.ok_or_else(|| Failure::new("Crunchyroll does not have this episode"))
    }

    /// Crunchyroll sometimes lists two versions in the same language, one of which is gone.
    async fn remove_dead_versions(&self, episode: &mut EpisodeDetail) {
        let Some(versions) = &mut episode.versions else {
            return;
        };
        let mut seen = HashSet::new();
        let locales = versions.iter().map(|version| version.audio_locale.clone());
        let repeated: HashSet<_> = locales
            .filter(|locale| !seen.insert(locale.clone()))
            .collect();
        let mut dead = HashSet::new();
        for version in versions
            .iter()
            .filter(|v| repeated.contains(&v.audio_locale))
        {
            // Only a clear "no" removes it. A busy server must not cost the user a language.
            let result = self.episode_detail(&version.guid, None).await;
            if result.is_err_and(|failure| !failure.is_temporary()) {
                tracing::warn!("Version {} of episode {} is gone", version.guid, episode.id);
                dead.insert(version.guid.clone());
            }
        }
        versions.retain(|version| !dead.contains(&version.guid));
    }

    pub async fn mark_watched(&self, episode_id: &str) -> Result<(), Failure> {
        let account = self.session.account().await;
        let account = account.ok_or_else(|| Failure::new("Nobody is signed in to Crunchyroll"))?;
        let path = format!(
            "/content/v2/discover/{}/mark_as_watched/{episode_id}",
            account.account_id
        );
        let request = self.http.client().post(address(API, &path));
        send(
            request
                .bearer_auth(account.access_token)
                .header(CONTENT_LENGTH, 0),
        )
        .await?;
        Ok(())
    }

    /// Recently added episodes, newest first. Stops early once several pages in a row hold
    /// nothing from `since` or later.
    pub async fn releases(
        &self,
        locale: &str,
        most: usize,
        since: Option<DateTime<Utc>>,
    ) -> Result<Vec<Release>, Failure> {
        const OLD_PAGES: usize = 3;
        let locale = usual_case(locale);
        let mut releases: Vec<Release> = Vec::new();
        let mut old_pages = 0;
        for start in (0..most).step_by(PAGE) {
            let size = PAGE.min(most - start);
            let query = [
                ("locale", locale.as_str()),
                ("force_locale", &locale),
                ("sort_by", "newly_added"),
                ("type", "episode"),
                ("start", &start.to_string()),
                ("n", &size.to_string()),
            ];
            let page = self
                .load::<Release>("/content/v2/discover/browse", &query)
                .await?;
            let is_recent = |release: &Release| release.available_from() >= since;
            old_pages = if page.items.iter().any(is_recent) {
                0
            } else {
                old_pages + 1
            };
            let is_last = page.received < size;
            releases.extend(page.items);
            if is_last || old_pages >= OLD_PAGES {
                break;
            }
        }
        releases.sort_by_key(|release| std::cmp::Reverse(release.available_from()));
        Ok(releases)
    }

    /// Every series and film. Kept for a while, because it takes dozens of requests.
    pub async fn browse(&self, locale: Option<&str>) -> Result<Arc<Vec<Series>>, Failure> {
        let mut kept = self.browse.lock().await;
        // Makes sure the viewer is known before it is compared.
        self.session.catalog_token().await?;
        let viewer = self.session.viewer();
        if let Some(browse) = &*kept {
            if browse.viewer == viewer
                && browse.locale.as_deref() == locale
                && browse.loaded.elapsed() < BROWSE_LASTS
            {
                return Ok(browse.series.clone());
            }
        }
        let mut series = self.browse_kind("series", locale).await?;
        let mut known: HashSet<_> = series.iter().map(|series| series.id.clone()).collect();
        let films = self.browse_kind("movie_listing", locale).await?;
        series.extend(
            films
                .into_iter()
                .filter(|film| known.insert(film.id.clone())),
        );
        let series = Arc::new(series);
        *kept = Some(Browse {
            viewer,
            locale: locale.map(String::from),
            loaded: Instant::now(),
            series: series.clone(),
        });
        Ok(series)
    }

    async fn browse_kind(&self, kind: &str, locale: Option<&str>) -> Result<Vec<Series>, Failure> {
        let mut series = Vec::new();
        let mut known = HashSet::new();
        let mut start = 0;
        loop {
            let position = start.to_string();
            let size = PAGE.to_string();
            let mut query = vec![
                ("start", position.as_str()),
                ("n", &size),
                ("type", kind),
                ("sort_by", "alphabetical"),
            ];
            query.extend(locale.map(|locale| ("locale", locale)));
            let page = self
                .load::<CatalogEntry>("/content/v2/discover/browse", &query)
                .await?;
            start += page.received;
            let before = known.len();
            let new = page
                .items
                .into_iter()
                .filter(|entry| known.insert(entry.id.clone()));
            series.extend(
                new.filter(|entry| !entry.id.is_empty())
                    .map(|e| e.into_series(kind)),
            );
            if start >= page.total {
                return Ok(series);
            }
            // Half a catalog must not look like a whole one.
            if known.len() == before {
                return Err(Failure::new("Crunchyroll sent only a part of its catalog"));
            }
        }
    }
}

/// Crunchyroll refuses codes such as `en-us`.
fn usual_case(locale: &str) -> String {
    match locale.split_once('-') {
        None if locale.is_empty() => "en-US".into(),
        None => locale.to_owned(),
        Some((language, region)) => {
            format!("{}-{}", language.to_lowercase(), region.to_uppercase())
        }
    }
}

#[cfg(test)]
mod tests;
