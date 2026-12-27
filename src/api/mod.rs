//! The HTTP API and the web page.

mod assets;
mod auth;
mod calendar;
mod diagnostics;
mod encoding;
mod guards;
mod health;
mod history;
mod languages;
mod legacy;
mod media;
mod queue;
mod scheduler;
mod series;
mod settings;
mod sonarr;

use std::sync::Arc;

use axum::extract::{DefaultBodyLimit, FromRequest, Request};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::{middleware, Json, Router};
use bytes::Bytes;
use serde::de::DeserializeOwned;
use serde_json::json;
use tower_http::compression::predicate::{DefaultPredicate, NotForContentType, Predicate};
use tower_http::compression::CompressionLayer;
use tower_http::cors::{Any, CorsLayer};

use crate::calendar::Calendar;
use crate::config::{ConfigStore, UpdateError};
use crate::crunchyroll::{Catalog, Session};
use crate::downloads::Workload;
use crate::encoding::Presets;
use crate::history::History;
use crate::images::ImageCache;
use crate::language_prefs::LanguagePrefs;
use crate::logs::LogStore;
use crate::queue::Queue;
use crate::requests::Requests;
use crate::scheduler::Scheduler;
use crate::sonarr::{Library, Sonarr};
use crate::updates::Updates;
use crate::webhook::WebhookSender;
pub use guards::Guards;
pub use legacy::LegacyApp;

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<ConfigStore>,
    pub logs: LogStore,
    pub languages: Arc<LanguagePrefs>,
    pub presets: Arc<Presets>,
    pub images: Arc<ImageCache>,
    pub webhooks: WebhookSender,
    pub session: Arc<Session>,
    pub catalog: Arc<Catalog>,
    pub calendar: Arc<Calendar>,
    pub history: Arc<History>,
    pub sonarr: Arc<Sonarr>,
    pub library: Arc<Library>,
    pub requests: Arc<Requests>,
    pub queue: Arc<Queue>,
    pub scheduler: Arc<Scheduler>,
    pub workload: Arc<Workload>,
    pub updates: Arc<Updates>,
}

/// Choosing episodes of a long show sends back its whole list.
const LARGEST_BODY: usize = 30_000_000;

pub fn router(state: AppState, guards: Guards, legacy: Option<LegacyApp>) -> Router {
    let origins: Vec<_> = guards.origins().collect();
    let cors = CorsLayer::new()
        .allow_origin(origins)
        .allow_methods(Any)
        .allow_headers(Any);

    let pages = Router::new()
        .merge(encoding::read_routes())
        .merge(media::routes());
    // The C# app keeps these in memory. It stays in charge of them until its last part is gone,
    // so the two never overwrite each other's files or end each other's Crunchyroll session.
    let owned = Router::new()
        .merge(auth::routes())
        .merge(series::routes())
        .merge(calendar::routes())
        .merge(history::routes())
        .merge(sonarr::routes())
        .merge(queue::routes())
        .merge(scheduler::routes())
        .merge(health::routes())
        .merge(settings::routes())
        .merge(languages::routes())
        .merge(encoding::write_routes())
        .merge(diagnostics::routes());

    let app = match legacy {
        Some(legacy) => {
            let config = state.config.clone();
            let refresh = middleware::from_fn(move |request: Request, next: middleware::Next| {
                config.reload();
                next.run(request)
            });
            let forwarded = Router::new()
                .route("/api/{*path}", axum::routing::any(legacy::forward))
                .with_state(legacy);
            pages.with_state(state).layer(refresh).merge(forwarded)
        }
        None => pages.merge(owned).with_state(state),
    };
    app.fallback(assets::serve)
        .layer(DefaultBodyLimit::max(LARGEST_BODY))
        .layer(CompressionLayer::new().compress_when(is_worth_compressing()))
        .layer(middleware::from_fn_with_state(
            Arc::new(guards),
            guards::check,
        ))
        .layer(cors)
}

/// Videos are compressed already, and the browser could not show how much of one is missing.
fn is_worth_compressing() -> impl Predicate {
    DefaultPredicate::new().and(NotForContentType::const_new("application/octet-stream"))
}

/// An error the page can show.
pub struct ApiError {
    status: StatusCode,
    message: String,
}

impl ApiError {
    pub fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }

    pub fn bad_request(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, message)
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, message)
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, message)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        // Some callers look for `error`, others for `message` or `success`.
        let body = json!({"success": false, "error": self.message, "message": self.message});
        (self.status, Json(body)).into_response()
    }
}

impl From<UpdateError> for ApiError {
    fn from(error: UpdateError) -> Self {
        match error {
            UpdateError::Invalid(message) => Self::bad_request(message),
            UpdateError::NotSaved(message) => Self::internal(message),
        }
    }
}

/// A JSON request body. See [`crate::json`] for what it accepts.
pub struct Body<T>(pub T);

impl<S: Send + Sync, T: DeserializeOwned> FromRequest<S> for Body<T> {
    type Rejection = ApiError;

    async fn from_request(request: Request, state: &S) -> Result<Self, ApiError> {
        let body = Bytes::from_request(request, state)
            .await
            .map_err(|error| ApiError::new(error.status(), error.body_text()))?;
        if body.is_empty() {
            return Err(ApiError::bad_request("Request body is required"));
        }
        crate::json::from_slice(&body)
            .map(Self)
            .map_err(|error| ApiError::bad_request(format!("Invalid request: {error}")))
    }
}
