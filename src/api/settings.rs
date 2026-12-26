use axum::extract::State;
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Utc;
use serde::Deserialize;
use serde_json::{json, Value};

use super::{ApiError, AppState, Body};
use crate::config::{self, describe, Config, CONFIGURED_SECRET};
use crate::webhook;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/config", get(show).post(update))
        .route("/api/v1/config/defaults", get(defaults))
        .route("/api/v1/config/reset", post(reset))
        .route("/api/v1/config/webhook/test", post(test_webhook))
        .route("/api/v1/config/sonarr/test", post(test_sonarr))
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
    state.requests.retry_now();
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

/// The settings as they are in the form. What is missing is taken from the saved ones.
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct SonarrTest {
    host: Option<String>,
    port: Option<i32>,
    use_ssl: Option<bool>,
    url_base: Option<String>,
    api_key: Option<String>,
}

async fn test_sonarr(
    State(state): State<AppState>,
    Body(request): Body<SonarrTest>,
) -> Json<Value> {
    let saved = state.config.get().sonarr.clone();
    let new_key = request
        .api_key
        .filter(|key| !key.is_empty() && key != CONFIGURED_SECRET);
    let uses_saved_key = new_key.is_none() && saved.api_key.as_ref().is_some_and(|k| !k.is_empty());
    let settings = config::Sonarr {
        host: request
            .host
            .filter(|host| !host.trim().is_empty())
            .or(saved.host.clone()),
        port: request.port.filter(|port| *port > 0).unwrap_or(saved.port),
        use_ssl: request.use_ssl.unwrap_or(saved.use_ssl),
        url_base: request.url_base.or(saved.url_base.clone()),
        api_key: new_key.or(saved.api_key.clone()),
        ..saved.clone()
    };
    // The saved key is only for the Sonarr it was saved with, not for any address someone enters.
    let host = |settings: &config::Sonarr| {
        let host = settings.host.as_deref().unwrap_or_default();
        host.trim().to_lowercase()
    };
    let result = if uses_saved_key && host(&settings) != host(&saved) {
        Err("Enter the API key for this Sonarr address before testing it.".into())
    } else {
        state.sonarr.test(&settings).await
    };
    let (Ok(message) | Err(message)) = &result;
    Json(json!({"success": result.is_ok(), "message": message}))
}
