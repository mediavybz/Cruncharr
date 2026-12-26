//! Finding series, films and episodes on Crunchyroll.

use std::time::Duration;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::{ApiError, AppState, Body};
use crate::catalog::{Episode, Series};
use crate::crunchyroll::{select, Episodes, Listing, Selection, TextLanguage};
use crate::http::Failure;

/// The page gives up a little later than this.
const BROWSE_BUDGET: Duration = Duration::from_secs(45);
const SEASONAL_BUDGET: Duration = Duration::from_secs(35);

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/series/search", get(search))
        .route("/api/v1/series/all", get(browse))
        .route("/api/v1/series/seasonal", get(seasonal))
        .route("/api/v1/series/{series_id}/episodes", get(episodes))
        .route("/api/v1/series/{series_id}/list", get(list))
        .route("/api/v1/series/item-select-multi-dub", post(choose))
        .route("/api/v1/series/resolve-episode/{episode_id}", get(episode))
        .route(
            "/api/v1/series/episodes/{episode_id}/mark-watched",
            post(mark_watched),
        )
        .route("/api/v1/movies/{id}", get(movie))
        .route("/api/v1/music/videos/{id}", get(music_video))
        .route("/api/v1/music/concerts/{id}", get(concert))
        .route("/api/v1/music/artists/{id}", get(artist))
        .route("/api/v1/music/artists/{id}/videos", get(artist_videos))
        .route("/api/v1/music/featured/{series_id}", get(featured_music))
}

type Answer<T> = Result<Json<T>, ApiError>;

impl From<Failure> for ApiError {
    fn from(failure: Failure) -> Self {
        if failure.status == Some(StatusCode::NOT_FOUND) {
            return Self::not_found("Crunchyroll does not have this.");
        }
        Self::new(
            StatusCode::BAD_GATEWAY,
            format!("Crunchyroll is unavailable ({failure}). Please try again."),
        )
    }
}

pub(super) async fn within<T>(
    budget: Duration,
    work: impl std::future::Future<Output = Result<T, Failure>>,
) -> Result<T, ApiError> {
    match tokio::time::timeout(budget, work).await {
        Ok(result) => Ok(result?),
        Err(_) => Err(ApiError::new(
            StatusCode::GATEWAY_TIMEOUT,
            "Crunchyroll took too long to answer. Please try again.",
        )),
    }
}

/// Ids become part of an address, so nothing else may be in them.
pub(super) fn checked(id: String) -> Result<String, ApiError> {
    let is_allowed = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.');
    if id.is_empty() || id.len() > 64 || !id.chars().all(is_allowed) {
        return Err(ApiError::bad_request("This is not a Crunchyroll id."));
    }
    Ok(id)
}

#[derive(Deserialize)]
struct SearchQuery {
    #[serde(default)]
    query: String,
}

async fn search(
    State(state): State<AppState>,
    Query(search): Query<SearchQuery>,
) -> Answer<Vec<Series>> {
    if search.query.trim().is_empty() {
        return Err(ApiError::bad_request("Query parameter is required"));
    }
    Ok(Json(state.catalog.search(&search.query).await?))
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct TextQuery {
    locale: Option<String>,
    #[serde(alias = "forcedLang")]
    forced_locale: bool,
}

impl TextQuery {
    fn language(&self) -> Option<TextLanguage<'_>> {
        let locale = self.locale.as_deref()?;
        Some(TextLanguage {
            locale,
            only: self.forced_locale,
        })
    }

    /// Music and films have always been in English unless another language was asked for.
    fn or_english(&self) -> Option<TextLanguage<'_>> {
        self.language().or(Some(TextLanguage {
            locale: "en-US",
            only: self.forced_locale,
        }))
    }
}

async fn browse(State(state): State<AppState>, Query(text): Query<TextQuery>) -> Answer<Value> {
    let locale = text.locale.as_deref().filter(|locale| !locale.is_empty());
    let series = within(BROWSE_BUDGET, state.catalog.browse(locale)).await?;
    Ok(Json(json!(*series)))
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct SeasonQuery {
    season: String,
    year: String,
    locale: Option<String>,
}

async fn seasonal(
    State(state): State<AppState>,
    Query(query): Query<SeasonQuery>,
) -> Answer<Vec<Series>> {
    if query.season.trim().is_empty() || query.year.trim().is_empty() {
        return Err(ApiError::bad_request(
            "Season and year parameters are required",
        ));
    }
    let locale = query.locale.as_deref().filter(|locale| !locale.is_empty());
    let lineup = state.catalog.seasonal(&query.season, &query.year, locale);
    Ok(Json(within(SEASONAL_BUDGET, lineup).await?))
}

async fn episodes(
    State(state): State<AppState>,
    Path(series_id): Path<String>,
) -> Answer<Vec<Episode>> {
    Ok(Json(
        state.catalog.series_episodes(&checked(series_id)?).await?,
    ))
}

async fn episode(State(state): State<AppState>, Path(id): Path<String>) -> Answer<Episode> {
    Ok(Json(state.catalog.episode(&checked(id)?, None).await?))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListQuery {
    season_id: Option<String>,
}

async fn list(
    State(state): State<AppState>,
    Path(series_id): Path<String>,
    Query(text): Query<TextQuery>,
    Query(part): Query<ListQuery>,
) -> Answer<Listing> {
    let series_id = checked(series_id)?;
    Ok(Json(
        state
            .catalog
            .list(&series_id, text.language(), part.season_id.as_deref())
            .await?,
    ))
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Choice {
    episodes: Episodes,
    dub_lang: Vec<String>,
    all: bool,
    e: Vec<String>,
}

async fn choose(Body(choice): Body<Choice>) -> Answer<IndexMap<String, Selection>> {
    if choice.episodes.is_empty() {
        return Err(ApiError::bad_request("Episodes dictionary is required"));
    }
    let is_chosen = |key: &str| choice.all || choice.e.iter().any(|chosen| chosen == key);
    Ok(Json(select(&choice.episodes, &choice.dub_lang, is_chosen)))
}

async fn mark_watched(State(state): State<AppState>, Path(id): Path<String>) -> Answer<Value> {
    state.catalog.mark_watched(&checked(id)?).await?;
    Ok(Json(json!({"message": "Episode marked as watched"})))
}

/// A route that loads one thing by its id.
macro_rules! by_id {
    ($name:ident, $load:ident) => {
        async fn $name(
            State(state): State<AppState>,
            Path(id): Path<String>,
            Query(text): Query<TextQuery>,
        ) -> Answer<impl Serialize> {
            Ok(Json(
                state
                    .catalog
                    .$load(&checked(id)?, text.or_english())
                    .await?,
            ))
        }
    };
}

by_id!(movie, movie);
by_id!(music_video, music_video);
by_id!(concert, concert);
by_id!(artist, artist);
by_id!(artist_videos, artist_videos);
by_id!(featured_music, featured_music);
