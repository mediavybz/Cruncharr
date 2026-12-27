//! Subscriptions, and checks that the user starts.

use std::future::Future;
use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

use super::series::checked;
use super::{ApiError, AppState, Body};
use crate::scheduler::{Problem, Scheduler, Settings, Status, Summary};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/scheduler/status", get(status))
        .route("/api/v1/scheduler/trigger", post(check_now))
        .route("/api/v1/scheduler/settings", post(configure))
        .route("/api/v1/scheduler/subscriptions/{series}", put(subscribe))
        .route(
            "/api/v1/scheduler/subscriptions/{series}",
            delete(unsubscribe),
        )
        .route(
            "/api/v1/scheduler/subscriptions/{series}/backfill",
            post(backfill),
        )
}

impl From<Problem> for ApiError {
    fn from(problem: Problem) -> Self {
        match problem {
            Problem::Invalid(reason) => Self::bad_request(reason),
            Problem::NotNow(reason) => Self::new(StatusCode::CONFLICT, reason),
        }
    }
}

async fn status(State(state): State<AppState>) -> Json<Status> {
    Json(state.scheduler.status())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SettingsRequest {
    #[serde(default)]
    enabled: bool,
    #[serde(default)]
    interval_minutes: i32,
    auto_add_new_series: Option<bool>,
    auto_add_languages: Option<Vec<String>>,
    auto_add_subtitles: Option<Vec<String>>,
}

async fn configure(
    State(state): State<AppState>,
    Body(request): Body<SettingsRequest>,
) -> Result<Json<Status>, ApiError> {
    state.scheduler.configure(Settings {
        enabled: request.enabled,
        interval_minutes: request.interval_minutes,
        adds_new_shows: request.auto_add_new_series,
        languages: request.auto_add_languages,
        subtitles: request.auto_add_subtitles,
    })?;
    Ok(Json(state.scheduler.status()))
}

#[derive(Deserialize)]
struct SubscriptionRequest {
    #[serde(default)]
    enabled: bool,
}

async fn subscribe(
    State(state): State<AppState>,
    Path(series): Path<String>,
    Body(request): Body<SubscriptionRequest>,
) -> Result<Json<Status>, ApiError> {
    let series = checked(series)?;
    let scheduler = &state.scheduler;
    scheduler.subscribe(&series, request.enabled).await?;
    Ok(Json(scheduler.status()))
}

async fn unsubscribe(
    State(state): State<AppState>,
    Path(series): Path<String>,
) -> Result<StatusCode, ApiError> {
    state.scheduler.unsubscribe(&series)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn check_now(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let check = async |scheduler: Arc<Scheduler>| scheduler.check_now().await;
    let summary = to_the_end(check(state.scheduler.clone())).await?;
    Ok(Json(
        json!({"message": "Scheduler check finished", "summary": summary}),
    ))
}

async fn backfill(
    State(state): State<AppState>,
    Path(series): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let series = checked(series)?;
    let scheduler = state.scheduler.clone();
    let summary = to_the_end(async move { scheduler.backfill(&series).await }).await?;
    Ok(Json(json!({ "summary": summary })))
}

/// A check goes on if the user leaves the page.
async fn to_the_end(
    check: impl Future<Output = Result<Summary, Problem>> + Send + 'static,
) -> Result<Summary, ApiError> {
    let finished = tokio::spawn(check).await;
    Ok(finished.map_err(|error| ApiError::internal(error.to_string()))??)
}
