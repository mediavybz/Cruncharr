use axum::extract::State;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

use super::{ApiError, AppState, Body};
use crate::language_prefs::Track;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/language-prefs", get(show))
        .route("/api/v1/language-prefs/enabled", post(set_enabled))
        .route("/api/v1/language-prefs/accept", post(accept))
        .route("/api/v1/language-prefs/decline", post(decline))
        .route("/api/v1/language-prefs/dismiss", post(dismiss))
        .route("/api/v1/language-prefs/reset", post(reset))
}

async fn show(State(state): State<AppState>) -> Json<Value> {
    let config = state.config.get();
    let (audio, sub) = (&config.download.default_audio, &config.download.default_sub);
    let learned = state.languages.learned();
    let mut shown = json!({
        "enabled": learned.enabled,
        "audioCounts": learned.audio_counts,
        "subCounts": learned.sub_counts,
        "currentAudioDefault": audio,
        "currentSubDefault": sub,
    });
    if let Some(suggestion) = state.languages.suggestion(audio, sub) {
        shown["suggestion"] = json!(suggestion);
    }
    Json(shown)
}

#[derive(Deserialize)]
struct Enabled {
    #[serde(default)]
    enabled: bool,
}

async fn set_enabled(State(state): State<AppState>, Body(request): Body<Enabled>) -> Json<Value> {
    state.languages.set_enabled(request.enabled);
    Json(json!({"enabled": request.enabled}))
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Choice {
    category: Option<Track>,
    locale: String,
}

impl Choice {
    fn complete(self) -> Result<(Track, String), ApiError> {
        match self.category {
            Some(track) if !self.locale.trim().is_empty() => Ok((track, self.locale)),
            _ => Err(ApiError::bad_request("category and locale are required")),
        }
    }
}

/// Makes the language the default in Settings.
async fn accept(
    State(state): State<AppState>,
    Body(choice): Body<Choice>,
) -> Result<Json<Value>, ApiError> {
    let (track, locale) = choice.complete()?;
    state.config.update(|config| {
        match track {
            Track::Audio => config.download.default_audio = locale.clone(),
            Track::Sub => config.download.default_sub = locale.clone(),
        }
        Ok(())
    })?;
    Ok(Json(
        json!({"accepted": true, "category": track, "locale": locale}),
    ))
}

async fn decline(
    State(state): State<AppState>,
    Body(choice): Body<Choice>,
) -> Result<Json<Value>, ApiError> {
    let (track, locale) = choice.complete()?;
    state.languages.decline(track, &locale);
    Ok(Json(json!({"declined": true})))
}

async fn dismiss(
    State(state): State<AppState>,
    Body(choice): Body<Choice>,
) -> Result<Json<Value>, ApiError> {
    let (track, locale) = choice.complete()?;
    state.languages.dismiss(track, &locale);
    Ok(Json(json!({"dismissed": true})))
}

async fn reset(State(state): State<AppState>) -> Json<Value> {
    state.languages.reset();
    Json(json!({"reset": true}))
}
