//! What the user's Sonarr has, and what was requested there.

use std::collections::{HashMap, HashSet};

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::get;
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

use super::{ApiError, AppState};
use crate::sonarr::{Age, Episode, Series, Verified};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/library/sonarr", get(library))
        .route("/api/v1/sonarr/options", get(options))
        .route("/api/v1/sonarr/requests", get(requests))
        .route("/api/v1/sonarr/series", get(series))
        .route("/api/v1/sonarr/series/{series}/episodes", get(episodes))
}

type Answer = Result<Json<Value>, ApiError>;

fn unavailable(message: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::SERVICE_UNAVAILABLE, message)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct LibraryQuery {
    /// Also looks for shows that have another name in Sonarr.
    verify_titles: bool,
    /// Answers with what is known so far, instead of after the check.
    background: bool,
}

impl Default for LibraryQuery {
    fn default() -> Self {
        Self {
            verify_titles: true,
            background: false,
        }
    }
}

async fn library(State(state): State<AppState>, Query(query): Query<LibraryQuery>) -> Answer {
    if !state.sonarr.is_enabled() {
        return Ok(Json(json!({"enabled": false, "series": []})));
    }
    let library = state.sonarr.library().await.map_err(|failure| {
        tracing::warn!("The Sonarr library could not be read: {failure}");
        unavailable("Sonarr library status is temporarily unavailable.")
    })?;
    let mut verified = Verified::default();
    if query.verify_titles {
        verified = state.library.verified(&library);
        if !query.background {
            state.library.finished().await;
            verified = state.library.verified(&library);
        }
    }

    let mut shows: HashMap<i32, HashSet<String>> = HashMap::new();
    let tracked = state.history.shows().map_err(ApiError::internal)?;
    let chosen = tracked.iter().filter(|show| show.sonarr_is_chosen);
    let chosen: HashSet<_> = chosen.map(|show| show.id.clone()).collect();
    let left_out = tracked.iter().filter(|show| show.is_kept_out_of_sonarr());
    let left_out: Vec<_> = left_out.map(|show| show.id.clone()).collect();
    let mut matches = verified.matches;
    matches.retain(|show, _| !chosen.contains(show));
    let tracked = tracked
        .into_iter()
        .filter_map(|show| Some((show.id, show.sonarr_id?)));
    for (show, series) in tracked.chain(matches) {
        shows.entry(series).or_default().insert(show);
    }
    let view = |series: &Series| {
        let mut seen = HashSet::new();
        let titles: Vec<_> = series
            .titles()
            .filter(|title| seen.insert(title.to_lowercase()))
            .collect();
        let statistics = series.statistics.as_ref();
        json!({
            "sonarrSeriesId": series.id,
            "title": series.title,
            "titles": titles,
            "crunchyrollSeriesIds": shows.get(&series.id).cloned().unwrap_or_default(),
            "episodeFileCount": statistics.map(|s| s.episode_file_count),
            "episodeCount": statistics.map(|s| s.episode_count),
        })
    };
    Ok(Json(json!({
        "enabled": true,
        "matchingUnavailable": verified.is_unavailable,
        "matchingFailures": verified.failures,
        "matchingInProgress": verified.is_checking,
        "pendingSeriesIds": verified.pending,
        "leftOutSeriesIds": left_out,
        "series": library.iter().map(view).collect::<Vec<_>>(),
    })))
}

fn enabled(state: &AppState) -> Result<(), ApiError> {
    match state.sonarr.is_enabled() {
        true => Ok(()),
        false => Err(ApiError::bad_request("Enable and connect Sonarr first.")),
    }
}

/// All series, to choose from.
async fn series(State(state): State<AppState>) -> Answer {
    enabled(&state)?;
    let library = state.sonarr.library().await;
    let library = library.map_err(|failure| unavailable(failure.to_string()))?;
    let mut library: Vec<_> = library.iter().collect();
    library.sort_by_cached_key(|series| series.title.to_lowercase());
    let view = |series: &Series| {
        json!({
            "id": series.id,
            "title": series.title,
            "year": series.year,
            "tvdbId": series.tvdb_id,
        })
    };
    Ok(Json(library.into_iter().map(view).collect()))
}

async fn episodes(State(state): State<AppState>, Path(series): Path<i32>) -> Answer {
    enabled(&state)?;
    let episodes = state.sonarr.episodes(series, Age::Status).await;
    let episodes = episodes.map_err(|failure| unavailable(failure.to_string()))?;
    let mut episodes: Vec<_> = episodes.iter().collect();
    episodes.sort_by_key(|episode| (episode.season_number, episode.episode_number));
    let view = |episode: &Episode| {
        json!({
            "id": episode.id,
            "title": episode.title,
            "seasonNumber": episode.season_number,
            "episodeNumber": episode.episode_number,
            "hasFile": episode.has_file,
            "monitored": episode.monitored,
            "airDateUtc": episode.air_date_utc,
        })
    };
    Ok(Json(episodes.into_iter().map(view).collect()))
}

async fn options(State(state): State<AppState>) -> Answer {
    enabled(&state)?;
    let options = state.sonarr.options().await;
    let options = options.map_err(|failure| unavailable(failure.to_string()))?;
    Ok(Json(json!(options)))
}

async fn requests(State(state): State<AppState>) -> Answer {
    let requests = state.requests.status().await.map_err(ApiError::internal)?;
    let requests = requests.into_iter().map(|request| {
        json!({
            "seriesId": request.series_id,
            "title": request.title,
            "sonarrSeriesId": request.sonarr_series_id,
            "status": request.status,
            "lastError": request.last_error,
            "updatedUtc": request.updated_utc,
            "episodeCount": request.episode_count,
            "episodeFileCount": request.episode_file_count,
            "pendingEpisodes": request.pending_episodes.len(),
            "pendingImports": request.pending_imports.len(),
        })
    });
    Ok(Json(requests.collect()))
}
