//! Signing in to Crunchyroll and choosing a profile.

use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Query, Request, State};
use axum::http::header::RETRY_AFTER;
use axum::http::StatusCode;
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::guards::{client_address, AttemptLimit};
use super::{ApiError, AppState, Body};
use crate::crunchyroll::{CodeSignIn, Profile};

const LOGINS_PER_MINUTE: u32 = 10;

pub fn routes() -> Router<AppState> {
    let limit = Arc::new(AttemptLimit::new(
        LOGINS_PER_MINUTE,
        Duration::from_secs(60),
    ));
    Router::new()
        .route("/api/v1/auth/login", post(sign_in))
        .route("/api/v1/auth/code", post(get_code))
        // Keeps password guessing, and a page that keeps trying, away from the account.
        .route_layer(middleware::from_fn_with_state(limit, limit_logins))
        .route("/api/v1/auth/code/state", get(code_state))
        .route("/api/v1/auth/logout", post(sign_out))
        .route("/api/v1/auth/status", get(status))
        .route("/api/v1/auth/profiles", get(profiles))
        .route("/api/v1/auth/profiles/switch", post(switch_profile))
}

async fn limit_logins(
    State(limit): State<Arc<AttemptLimit>>,
    request: Request,
    next: Next,
) -> Response {
    let client = client_address(&request);
    if limit.is_reached(client) {
        let message = "Too many login attempts; wait a minute and try again.";
        let refusal = ApiError::new(StatusCode::TOO_MANY_REQUESTS, message);
        return ([(RETRY_AFTER, "60")], refusal).into_response();
    }
    limit.record(client);
    next.run(request).await
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ShownProfile {
    profile_id: String,
    profile_name: String,
    username: String,
    is_selected: bool,
    can_switch: bool,
    is_pin_protected: bool,
}

impl From<Profile> for ShownProfile {
    fn from(profile: Profile) -> Self {
        Self {
            profile_id: profile.profile_id,
            profile_name: profile.profile_name,
            username: profile.username,
            is_selected: profile.is_selected,
            can_switch: profile.can_switch,
            is_pin_protected: profile.is_pin_protected,
        }
    }
}

fn shown(profiles: Vec<Profile>) -> Vec<ShownProfile> {
    profiles.into_iter().map(ShownProfile::from).collect()
}

#[derive(Deserialize)]
struct StatusQuery {
    /// Loads the profile again, so a language changed on the Crunchyroll website shows up.
    #[serde(default)]
    refresh: bool,
}

async fn status(State(state): State<AppState>, Query(query): Query<StatusQuery>) -> Json<Value> {
    let known = state.session.status().profile.is_some();
    let is_signed_in = state.session.account().await.is_some();
    if query.refresh && known && is_signed_in {
        state.session.load_profiles().await;
    }
    let status = state.session.status();
    let profile = status.profile.unwrap_or_default();
    let mut shown = json!({
        "isAuthenticated": is_signed_in,
        "username": profile.username,
        "hasPremium": status.premium == Some(true),
        "preferredAudioLanguage": profile.preferred_content_audio_language,
        "preferredSubtitleLanguage": profile.preferred_content_subtitle_language,
        "multiProfile": self::shown(status.profiles),
    });
    if let Some(error) = status.error {
        shown["sessionError"] = json!(error);
    }
    if !profile.avatar.is_empty() {
        shown["avatar"] = json!(profile.avatar);
    }
    Json(shown)
}

async fn profiles(State(state): State<AppState>) -> Json<Value> {
    if state.session.account().await.is_some() {
        state.session.load_profiles().await;
    }
    Json(json!({"profiles": shown(state.session.status().profiles)}))
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct ProfileChoice {
    profile_id: String,
    pin: Option<String>,
}

async fn switch_profile(
    State(state): State<AppState>,
    Body(choice): Body<ProfileChoice>,
) -> Response {
    if choice.profile_id.is_empty() {
        return ApiError::bad_request("Profile ID is required").into_response();
    }
    match state
        .session
        .switch_profile(&choice.profile_id, choice.pin.as_deref())
        .await
    {
        Ok(()) => Json(json!({"success": true, "message": "Profile switched successfully"}))
            .into_response(),
        Err(detail) => {
            let message = "Failed to switch profile";
            let answer = json!({"success": false, "message": message, "detail": detail});
            (StatusCode::BAD_REQUEST, Json(answer)).into_response()
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Credentials {
    email: String,
    password: String,
}

async fn sign_in(
    State(state): State<AppState>,
    Body(credentials): Body<Credentials>,
) -> Result<Json<Value>, ApiError> {
    if credentials.email.is_empty() || credentials.password.is_empty() {
        return Err(ApiError::bad_request("Email and password are required"));
    }
    state
        .session
        .sign_in(&credentials.email, &credentials.password)
        .await
        .map_err(|message| {
            // Without the address: anyone who can open the page can read the log.
            tracing::error!("Signing in failed: {message}");
            ApiError::new(StatusCode::UNAUTHORIZED, message)
        })?;
    let status = state.session.status();
    let username = status.profile.unwrap_or_default().username;
    Ok(Json(json!({
        "success": true,
        "message": format!("Logged in as {username}"),
        "username": username,
        "hasPremium": status.premium == Some(true),
    })))
}

/// Starts a sign-in that the user confirms on Crunchyroll's website.
async fn get_code(State(state): State<AppState>) -> Result<Json<CodeSignIn>, ApiError> {
    let started = state.session.sign_in_with_code().await;
    started.map(Json).map_err(|message| {
        tracing::error!("Signing in with a code failed: {message}");
        ApiError::new(StatusCode::BAD_GATEWAY, message)
    })
}

/// How the last sign-in with a code is going.
async fn code_state(State(state): State<AppState>) -> Result<Json<CodeSignIn>, ApiError> {
    let last = state.session.code_sign_in();
    last.map(Json)
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "No code was asked for."))
}

async fn sign_out(State(state): State<AppState>) -> Json<Value> {
    state.session.sign_out().await;
    Json(json!({"success": true, "message": "Logged out successfully"}))
}
