use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::routing::get;
use axum::{Json, Router};
use serde::Deserialize;

use super::AppState;
use crate::logs::{LogEntry, LogFilter};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/diagnostics/logs", get(logs).delete(clear))
        .route("/api/v1/diagnostics/logs/download", get(download_logs))
        .route("/api/v1/diagnostics/logs/errors", get(error_logs))
}

#[derive(Deserialize)]
struct LogQuery {
    level: Option<String>,
    category: Option<String>,
    contains: Option<String>,
    #[serde(default)]
    limit: usize,
}

async fn logs(State(state): State<AppState>, Query(query): Query<LogQuery>) -> Json<Vec<LogEntry>> {
    Json(state.logs.query(&LogFilter {
        level: query.level.as_deref(),
        category: query.category.as_deref(),
        contains: query.contains.as_deref(),
        limit: query.limit,
    }))
}

async fn download_logs(
    State(state): State<AppState>,
    Query(query): Query<LogQuery>,
) -> Json<Vec<LogEntry>> {
    let filter = LogFilter {
        category: Some("download"),
        limit: query.limit,
        ..Default::default()
    };
    Json(state.logs.query(&filter))
}

async fn error_logs(
    State(state): State<AppState>,
    Query(query): Query<LogQuery>,
) -> Json<Vec<LogEntry>> {
    let filter = LogFilter {
        level: Some("Warning"),
        limit: query.limit,
        ..Default::default()
    };
    Json(state.logs.query(&filter))
}

async fn clear(State(state): State<AppState>) -> StatusCode {
    state.logs.clear();
    StatusCode::NO_CONTENT
}
