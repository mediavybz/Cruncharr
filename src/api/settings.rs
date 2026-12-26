use axum::extract::State;
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Utc;
use serde::Deserialize;
use serde_json::{json, Value};

use super::{ApiError, AppState, Body};
use crate::config::{describe, Config};
use crate::webhook;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/config", get(show).post(update))
        .route("/api/v1/config/defaults", get(defaults))
        .route("/api/v1/config/reset", post(reset))
        .route("/api/v1/config/webhook/test", post(test_webhook))
}

async fn show(State(state): State<AppState>) -> Json<Value> {
    Json(describe(&state.config.get(), state.config.load_error()))
}

async fn defaults() -> Json<Value> {
    Json(describe(&Config::default(), None))
}

async fn update(
    State(state): State<AppState>,
    Json(request): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let presets = state.presets.clone();
    let before = state.config.get();
    state
        .config
        .update_from_request(&request, |name| presets.get(name).is_some())?;
    tracing::info!("Configuration saved to {}", state.config.path().display());
    let session = state.session.clone();
    tokio::spawn(async move { session.apply_settings(&before).await });
    Ok(Json(
        json!({"success": true, "message": "Configuration saved"}),
    ))
}

async fn reset(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    state.config.reset()?;
    state.languages.reset();
    tracing::info!("Configuration reset to defaults, keeping the sign-in and folders");
    Ok(Json(
        json!({"success": true, "message": "Settings reset to default"}),
    ))
}

#[derive(Deserialize)]
struct WebhookTest {
    #[serde(default)]
    url: String,
}

async fn test_webhook(
    State(state): State<AppState>,
    Body(request): Body<WebhookTest>,
) -> Result<Json<Value>, ApiError> {
    if request.url.trim().is_empty() {
        return Err(ApiError::bad_request("Webhook URL is required"));
    }
    let address = webhook::checked_address(&request.url)
        .await
        .map_err(ApiError::bad_request)?;
    let config = state.config.get();
    let settings = &config.notifications;
    let normal = |url: &str| url.trim().trim_end_matches('/').to_lowercase();
    let is_saved =
        normal(settings.webhook_url.as_deref().unwrap_or_default()) == normal(&request.url);
    let payload = json!({
        "event_type": "test",
        "message": "This is a test webhook from Cruncharr",
        "timestamp": Utc::now(),
    });
    let status = state
        .webhooks
        .send(settings, address, &payload, is_saved)
        .await
        .map_err(ApiError::internal)?;
    if !status.is_success() {
        return Err(ApiError::new(
            status,
            format!("Webhook returned {}", status.as_u16()),
        ));
    }
    let message = if is_saved || settings.webhook_headers.is_empty() {
        "Webhook test sent successfully"
    } else {
        "Webhook test sent successfully (saved headers are only sent to the saved URL; save first to test with them)"
    };
    Ok(Json(json!({"success": true, "message": message})))
}
