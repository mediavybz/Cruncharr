//! For whoever watches over the app: Docker, monitoring, and the version shown on the page.

use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};
use chrono::Utc;
use serde_json::{json, Value};

use super::AppState;
use crate::downloads::memory_of_process;
use crate::updates::CURRENT_VERSION;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/health", get(health))
        .route("/api/v1/health/memory", get(memory))
        .route("/api/v1/health/version", get(version))
        .route(
            "/api/v1/health/ready",
            get(async || Json(json!({"status": "ready"}))),
        )
        .route(
            "/api/v1/health/live",
            get(async || Json(json!({"status": "alive"}))),
        )
}

async fn health(State(state): State<AppState>) -> Json<Value> {
    let queue = state.queue.view();
    let sign_in = state.session.status();
    let auth_status = match (&sign_in.profile, &sign_in.error) {
        (_, Some(_)) => "refresh_failed",
        (Some(_), None) => "authenticated",
        (None, None) => "anonymous",
    };
    Json(json!({
        "status": "healthy",
        "version": CURRENT_VERSION,
        "timestamp": Utc::now(),
        "activeDownloads": queue.active_downloads,
        "hasActiveDownloads": queue.has_active_downloads,
        "authStatus": auth_status,
    }))
}

/// How much the app holds, and what the ceiling for a temp folder in RAM counts and reserves.
async fn memory(State(state): State<AppState>) -> Json<Value> {
    let settings = state.config.get();
    Json(json!({
        "workingSetBytes": memory_of_process(std::process::id()),
        "ramBudget": state.workload.memory.status(&settings.download),
    }))
}

async fn version(State(state): State<AppState>) -> Json<Value> {
    Json(json!({
        "currentVersion": CURRENT_VERSION,
        "latestVersion": state.updates.latest(),
        "updateAvailable": state.updates.is_available(),
    }))
}
