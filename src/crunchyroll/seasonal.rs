//! The shows of a season, such as fall 2026.

use std::sync::LazyLock;
use std::time::Duration;

use futures_util::{stream, StreamExt};
use indexmap::IndexMap;
use regex::Regex;

use super::answers::CatalogEntry;
use super::catalog::Catalog;
use crate::anilist::{self, Show};
use crate::catalog::Series;
use crate::http::Failure;

/// AniList only adds to the lineup, so the page does not wait long for it.
const ANILIST_BUDGET: Duration = Duration::from_secs(5);
const MOST_PAGES: usize = 10;
const LINKS_AT_ONCE: usize = 8;

impl Catalog {
    /// AniList knows more of the lineup than Crunchyroll's own list, which adds what AniList did
    /// not link.
    pub async fn seasonal(
        &self,
        season: &str,
        year: &str,
        locale: Option<&str>,
    ) -> Result<Vec<Series>, Failure> {
        let mut lineup: IndexMap<String, Series> = IndexMap::new();
        let from_anilist = self.add_from_anilist(&mut lineup, season, year.parse().unwrap_or(0));
        match tokio::time::timeout(ANILIST_BUDGET, from_anilist).await {
            Ok(Ok(())) => {}
            Ok(Err(failure)) => tracing::warn!("AniList has no {season} {year}: {failure}"),
            Err(_) => tracing::warn!("AniList took too long for {season} {year}"),
        }
        let tag = format!("{}-{year}", season.to_lowercase());
        let mut query = vec![("seasonal_tag", tag.as_str()), ("n", "100")];
        query.extend(locale.map(|locale| ("locale", locale)));
        match self
            .load::<CatalogEntry>("/content/v2/discover/browse", &query)
            .await
        {
            Ok(page) => {
                for entry in page.items {
                    let series = Series {
                        on_crunchyroll: true,
                        ..entry.into_series("series")
                    };
                    lineup.entry(series.id.clone()).or_insert(series);
                }
            }
            Err(failure) if lineup.is_empty() => return Err(failure),
            Err(_) => {}
        }
        let mut lineup: Vec<_> = lineup.into_values().collect();
        lineup.sort_by_cached_key(|series| series.title.to_lowercase());
        Ok(lineup)
    }

    async fn add_from_anilist(
        &self,
        lineup: &mut IndexMap<String, Series>,
        season: &str,
        year: i32,
    ) -> Result<(), Failure> {
        for page in 1..=MOST_PAGES {
            let (shows, has_more) = anilist::season(&self.http, season, year, page).await?;
            let mut found = stream::iter(shows)
                .filter(|show| std::future::ready(show.on_crunchyroll().is_some()))
                .map(|show| async move {
                    let id = self
                        .series_behind(show.on_crunchyroll().unwrap_or_default())
                        .await;
                    (id, show)
                })
                .buffered(LINKS_AT_ONCE);
            while let Some((id, show)) = found.next().await {
                // Without an id the show is still listed, but cannot be opened.
                let key = id.clone().unwrap_or_else(|| format!("anilist:{}", show.id));
                lineup.insert(key, into_series(id, show));
            }
            if !has_more {
                break;
            }
        }
        Ok(())
    }

    /// The id of the series a link leads to. Older links only redirect to it.
    async fn series_behind(&self, link: &str) -> Option<String> {
        if let Some(id) = anilist::series_id(link) {
            return Some(id);
        }
        let answer = self.http.client().head(link).send().await.ok()?;
        anilist::series_id(answer.url().as_str())
    }
}

fn into_series(id: Option<String>, show: Show) -> Series {
    static TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new("<.*?>").unwrap());
    let next = show.next_airing_episode.as_ref();
    Series {
        id: id.unwrap_or_default(),
        content_type: "series".into(),
        title: show.title(),
        description: show
            .description
            .as_deref()
            .map(|text| TAG.replace_all(text, "").trim().to_owned()),
        cover_art_url: show.cover(),
        thumbnail_url: show.cover(),
        episode_count: show.episodes,
        on_crunchyroll: true,
        start_date: show.starts(),
        next_episode_number: next.map(|next| next.episode),
        next_air_utc: next.map(|next| next.airs),
        ..Series::default()
    }
}
