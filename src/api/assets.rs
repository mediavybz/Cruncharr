//! The web page's files, built into the program.

use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE, ETAG, IF_NONE_MATCH};
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};

pub struct Asset {
    path: &'static str,
    tag: &'static str,
    content: &'static [u8],
}

include!(concat!(env!("OUT_DIR"), "/assets.rs"));

pub async fn serve(uri: Uri, headers: HeaderMap) -> Response {
    let path = match uri.path().trim_start_matches('/') {
        "" => "index.html",
        path => path,
    };
    let Some(asset) = ASSETS.iter().find(|asset| asset.path == path) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let extension = path.rsplit('.').next().unwrap_or_default();
    // Code is checked on every visit, so an update shows up at once. Icons and fonts rarely change.
    let caching = match extension {
        "html" | "js" | "css" | "wasm" => "no-cache, must-revalidate",
        _ => "public, max-age=604800",
    };
    let known = [(ETAG, asset.tag), (CACHE_CONTROL, caching)];
    let is_current = headers
        .get(IF_NONE_MATCH)
        .and_then(|tags| tags.to_str().ok())
        .is_some_and(|tags| {
            tags.split(',')
                .any(|tag| tag.trim().trim_start_matches("W/") == asset.tag)
        });
    if is_current {
        return (StatusCode::NOT_MODIFIED, known).into_response();
    }
    (
        known,
        [(CONTENT_TYPE, content_type(extension))],
        asset.content,
    )
        .into_response()
}

fn content_type(extension: &str) -> &'static str {
    match extension {
        "html" => "text/html; charset=utf-8",
        "js" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "wasm" => "application/wasm",
        "webmanifest" => "application/manifest+json",
        "png" => "image/png",
        "ico" => "image/x-icon",
        "svg" => "image/svg+xml",
        "woff2" => "font/woff2",
        _ => "application/octet-stream",
    }
}
