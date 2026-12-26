//! Artwork, the background picture and the list of video hardware.

use std::path::Path;

use axum::extract::{Query, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE, ETAG, IF_NONE_MATCH};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde::Deserialize;

use super::{ApiError, AppState};
use crate::hardware::{self, Accelerator};
use crate::images::ImageError;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/images", get(image))
        .route("/api/v1/config/background", get(background))
        .route("/api/v1/hardware/accelerators", get(accelerators))
}

#[derive(Deserialize)]
struct ImageQuery {
    #[serde(default)]
    url: String,
}

async fn image(
    State(state): State<AppState>,
    Query(query): Query<ImageQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let image = state
        .images
        .get(&query.url)
        .await
        .map_err(|error| match error {
            ImageError::NotAllowed(reason) => ApiError::bad_request(reason),
            ImageError::Unavailable(reason) => ApiError::new(StatusCode::BAD_GATEWAY, reason),
        })?;
    let tag = format!("\"{}\"", image.tag);
    let is_current = headers
        .get(IF_NONE_MATCH)
        .is_some_and(|known| known.as_bytes() == tag.as_bytes());
    let caching = [
        (ETAG, tag),
        (CACHE_CONTROL, "public, max-age=31536000, immutable".into()),
    ];
    Ok(if is_current {
        (StatusCode::NOT_MODIFIED, caching).into_response()
    } else {
        (caching, [(CONTENT_TYPE, image.content_type)], image.content).into_response()
    })
}

async fn background(State(state): State<AppState>) -> Result<Response, ApiError> {
    let missing = || ApiError::not_found("No background image");
    let config = state.config.get();
    let path = config
        .appearance
        .background_image_path
        .as_deref()
        .unwrap_or_default();
    if !Path::new(path).is_file() {
        return Err(missing());
    }
    let extension = Path::new(path)
        .extension()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let kind = match extension.to_str() {
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("png") => "image/png",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        _ => {
            return Err(ApiError::bad_request(
                "Use a JPG, PNG, WebP or GIF background image.",
            ))
        }
    };
    let content = tokio::fs::read(path).await.map_err(|_| missing())?;
    Ok(([(CONTENT_TYPE, kind)], content).into_response())
}

async fn accelerators() -> Json<Vec<Accelerator>> {
    Json(hardware::accelerators().await)
}
