//! Passes requests on to the C# app while its parts are being replaced. Everything here goes
//! away with the last of them.

use std::sync::Arc;

use axum::body::Body;
use axum::extract::State;
use axum::http::header::{ACCEPT_ENCODING, CONNECTION, HOST, TRANSFER_ENCODING};
use axum::http::{Request, StatusCode};
use axum::response::{IntoResponse, Response};

#[derive(Clone)]
pub struct LegacyApp {
    address: Arc<str>,
    client: reqwest::Client,
}

impl LegacyApp {
    pub fn from_env() -> Option<Self> {
        let address = std::env::var("CRUNCHARR_LEGACY_URL").ok()?;
        let client = reqwest::Client::builder()
            .no_proxy()
            .no_gzip()
            .no_brotli()
            .build()
            .ok()?;
        Some(Self {
            address: address.trim_end_matches('/').into(),
            client,
        })
    }
}

pub async fn forward(State(legacy): State<LegacyApp>, request: Request<Body>) -> Response {
    let (parts, body) = request.into_parts();
    let target = parts
        .uri
        .path_and_query()
        .map_or("/", |target| target.as_str());
    let mut headers = parts.headers;
    for name in [HOST, CONNECTION, ACCEPT_ENCODING, TRANSFER_ENCODING] {
        headers.remove(name);
    }
    let sent = legacy
        .client
        .request(parts.method, format!("{}{target}", legacy.address))
        .headers(headers)
        .body(reqwest::Body::wrap_stream(body.into_data_stream()))
        .send()
        .await;
    match sent {
        Ok(answer) => {
            let mut response = Response::builder().status(answer.status());
            for (name, value) in answer.headers() {
                if name != CONNECTION && name != TRANSFER_ENCODING {
                    response = response.header(name, value);
                }
            }
            response
                .body(Body::from_stream(answer.bytes_stream()))
                .unwrap_or_else(|_| StatusCode::BAD_GATEWAY.into_response())
        }
        Err(error) => (StatusCode::BAD_GATEWAY, error.to_string()).into_response(),
    }
}
