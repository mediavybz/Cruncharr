//! Checks made on every request before it reaches a page or an API route.

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::{ConnectInfo, State};
use axum::http::header::{self, HeaderMap, HeaderValue};
use axum::http::{Method, Request, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::json;
use sha2::{Digest, Sha256};

const MINUTE: Duration = Duration::from_secs(60);
const WRONG_KEYS_PER_MINUTE: u32 = 30;

pub struct Guards {
    allowed_hosts: Vec<String>,
    allowed_origins: HashSet<String>,
    api_key: Option<[u8; 32]>,
    wrong_keys: AttemptLimit,
}

impl Guards {
    pub fn from_env() -> Self {
        let list = |name: &str, separator: char| {
            let value = std::env::var(name).unwrap_or_default();
            value
                .split(separator)
                .map(normal_origin)
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
        };
        let mut origins = list("CORS_ORIGINS", ',');
        if origins.is_empty() {
            origins.push("http://localhost:8585".into());
        }
        let api_key = std::env::var("CRUNCHARR_API_KEY").ok();
        Self::new(list("AllowedHosts", ';'), origins, api_key.as_deref())
    }

    fn new(allowed_hosts: Vec<String>, origins: Vec<String>, api_key: Option<&str>) -> Self {
        let api_key = api_key.filter(|key| !key.trim().is_empty());
        Self {
            allowed_hosts: allowed_hosts
                .into_iter()
                .filter(|host| host != "*")
                .collect(),
            allowed_origins: origins.into_iter().collect(),
            api_key: api_key.map(|key| Sha256::digest(key).into()),
            wrong_keys: AttemptLimit::new(WRONG_KEYS_PER_MINUTE, MINUTE),
        }
    }

    pub fn has_api_key(&self) -> bool {
        self.api_key.is_some()
    }

    pub fn origins(&self) -> impl Iterator<Item = HeaderValue> + '_ {
        self.allowed_origins
            .iter()
            .filter_map(|origin| origin.parse().ok())
    }

    fn is_known_host(&self, headers: &HeaderMap) -> bool {
        if self.allowed_hosts.is_empty() {
            return true;
        }
        let host = text(headers, "host")
            .unwrap_or_default()
            .to_ascii_lowercase();
        let name = match host.rsplit_once(':') {
            Some((name, port)) if port.chars().all(|c| c.is_ascii_digit()) => name,
            _ => &host,
        };
        self.allowed_hosts
            .iter()
            .any(|allowed| match allowed.strip_prefix('*') {
                Some(suffix) => name.ends_with(suffix),
                None => name == allowed,
            })
    }

    /// Another site's page can post a plain form to this app without asking the browser first.
    /// Browsers label such requests. Tools such as curl send no label and are let through.
    fn is_cross_site(&self, method: &Method, path: &str, headers: &HeaderMap) -> bool {
        if !path.starts_with("/api/") || method == Method::OPTIONS {
            return false;
        }
        // Logs hold file paths and errors, so other sites may not read them either.
        let reads = method == Method::GET || method == Method::HEAD;
        if reads && !path.starts_with("/api/v1/diagnostics") {
            return false;
        }
        match text(headers, "sec-fetch-site") {
            None | Some("") => return false,
            Some(site)
                if site.eq_ignore_ascii_case("same-origin")
                    || site.eq_ignore_ascii_case("none") =>
            {
                return false
            }
            Some(_) => {}
        }
        let origin = text(headers, "origin")
            .map(normal_origin)
            .unwrap_or_default();
        !self.allowed_origins.contains(&origin)
    }
}

fn normal_origin(origin: &str) -> String {
    origin.trim().trim_end_matches('/').to_ascii_lowercase()
}

fn text<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name)?.to_str().ok()
}

fn refused(status: StatusCode, error: &str, message: &str) -> Response {
    (status, Json(json!({"error": error, "message": message}))).into_response()
}

pub async fn check(
    State(guards): State<Arc<Guards>>,
    request: Request<Body>,
    next: Next,
) -> Response {
    let mut response = match refusal(&guards, &request) {
        Some(refusal) => {
            if refusal.status() == StatusCode::TOO_MANY_REQUESTS {
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            refusal
        }
        None => next.run(request).await,
    };
    // X-Frame-Options is left out on purpose, so dashboards can embed the page.
    let headers = response.headers_mut();
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    response
}

fn refusal(guards: &Guards, request: &Request<Body>) -> Option<Response> {
    let path = request.uri().path().to_ascii_lowercase();
    if !guards.is_known_host(request.headers()) {
        return Some(refused(
            StatusCode::BAD_REQUEST,
            "BadRequest",
            "Unknown host name.",
        ));
    }
    if guards.is_cross_site(request.method(), &path, request.headers()) {
        return Some(refused(
            StatusCode::FORBIDDEN,
            "Forbidden",
            "Cross-site requests are not allowed.",
        ));
    }
    let open = !path.starts_with("/api/")
        || path.starts_with("/api/v1/health")
        || request.method() == Method::OPTIONS;
    match &guards.api_key {
        Some(key) if !open => key_refusal(guards, key, &path, request),
        _ => None,
    }
}

fn key_refusal(
    guards: &Guards,
    key: &[u8; 32],
    path: &str,
    request: &Request<Body>,
) -> Option<Response> {
    let given = given_key(path, request);
    // Comparing hashes takes the same time however much of the key is right.
    if given
        .as_ref()
        .is_some_and(|given| Sha256::digest(given).as_slice() == key)
    {
        return None;
    }
    let mut response = refused(
        StatusCode::UNAUTHORIZED,
        "Unauthorized",
        "A valid API key is required (X-Api-Key header).",
    );
    // A request without a key is the page before its key is entered, not a guess. A correct key
    // always passes, so one guesser behind a shared proxy cannot lock out everyone else.
    if given.is_some() {
        let client = client_address(request);
        if guards.wrong_keys.is_reached(client) {
            response = refused(
                StatusCode::TOO_MANY_REQUESTS,
                "TooManyRequests",
                "Too many failed API key attempts; try again in a minute.",
            );
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from_static("60"));
        } else {
            guards.wrong_keys.record(client);
        }
    }
    response
        .headers_mut()
        .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("ApiKey"));
    Some(response)
}

fn given_key(path: &str, request: &Request<Body>) -> Option<String> {
    let headers = request.headers();
    let bearer = || {
        let (scheme, key) = text(headers, "authorization")?.split_once(' ')?;
        scheme.eq_ignore_ascii_case("bearer").then(|| key.trim())
    };
    if let Some(key) = text(headers, "x-api-key")
        .filter(|key| !key.is_empty())
        .or_else(bearer)
    {
        return Some(key.to_owned());
    }
    // A browser's event stream cannot send headers. Everywhere else a key in the address would
    // only end up in access logs.
    if !path.starts_with("/api/v1/queue/sse") {
        return None;
    }
    let query = url::form_urlencoded::parse(request.uri().query()?.as_bytes());
    let key = query
        .into_iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("apikey"));
    key.map(|(_, key)| key.into_owned())
        .filter(|key| !key.is_empty())
}

pub fn client_address(request: &Request<Body>) -> Option<IpAddr> {
    let connection = request.extensions().get::<ConnectInfo<SocketAddr>>();
    connection.map(|ConnectInfo(address)| address.ip())
}

/// Counts attempts per client within a fixed window.
pub struct AttemptLimit {
    limit: u32,
    window: Duration,
    attempts: Mutex<HashMap<Option<IpAddr>, (Instant, u32)>>,
}

impl AttemptLimit {
    pub fn new(limit: u32, window: Duration) -> Self {
        Self {
            limit,
            window,
            attempts: Mutex::default(),
        }
    }

    pub fn is_reached(&self, client: Option<IpAddr>) -> bool {
        self.is_reached_at(client, Instant::now())
    }

    pub fn record(&self, client: Option<IpAddr>) {
        self.record_at(client, Instant::now());
    }

    fn is_reached_at(&self, client: Option<IpAddr>, now: Instant) -> bool {
        let attempts = self.attempts.lock().unwrap();
        attempts
            .get(&client)
            .is_some_and(|(start, count)| now - *start < self.window && *count >= self.limit)
    }

    fn record_at(&self, client: Option<IpAddr>, now: Instant) {
        let mut attempts = self.attempts.lock().unwrap();
        if attempts.len() > 10_000 {
            attempts.retain(|_, (start, _)| now - *start < self.window);
        }
        let entry = attempts.entry(client).or_insert((now, 0));
        if now - entry.0 >= self.window {
            *entry = (now, 0);
        }
        entry.1 += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn guards() -> Guards {
        let origins = ["http://localhost:8585", "https://Dash.example/ "].map(normal_origin);
        Guards::new(
            vec!["nas.local".into(), "*.example.com".into()],
            origins.to_vec(),
            None,
        )
    }

    fn headers(entries: &[(&'static str, &'static str)]) -> HeaderMap {
        entries
            .iter()
            .map(|(k, v)| (k.parse().unwrap(), HeaderValue::from_static(v)))
            .collect()
    }

    #[test]
    fn other_sites_cannot_change_anything_or_read_logs() {
        let blocked =
            |method: Method, path: &str, site: Option<&'static str>, origin: &'static str| {
                let mut sent = headers(&[("origin", origin)]);
                if let Some(site) = site {
                    sent.insert("sec-fetch-site", HeaderValue::from_static(site));
                }
                guards().is_cross_site(&method, path, &sent)
            };
        let evil = "https://evil.example";
        assert!(blocked(
            Method::POST,
            "/api/v1/config/reset",
            Some("cross-site"),
            evil
        ));
        assert!(blocked(
            Method::POST,
            "/api/v1/queue/pause",
            Some("same-site"),
            evil
        ));
        assert!(blocked(
            Method::DELETE,
            "/api/v1/diagnostics/logs",
            Some("cross-site"),
            evil
        ));
        assert!(blocked(
            Method::GET,
            "/api/v1/diagnostics/logs/errors",
            Some("same-site"),
            evil
        ));

        assert!(!blocked(
            Method::POST,
            "/api/v1/config/reset",
            Some("same-origin"),
            evil
        ));
        assert!(!blocked(
            Method::POST,
            "/api/v1/config/reset",
            Some("none"),
            evil
        ));
        assert!(!blocked(Method::POST, "/api/v1/config/reset", None, evil));
        assert!(!blocked(
            Method::GET,
            "/api/v1/config",
            Some("cross-site"),
            evil
        ));
        assert!(!blocked(
            Method::GET,
            "/api/v1/diagnostics/logs",
            Some("same-origin"),
            evil
        ));
        assert!(!blocked(
            Method::OPTIONS,
            "/api/v1/config",
            Some("cross-site"),
            evil
        ));
        assert!(!blocked(
            Method::POST,
            "/index.html",
            Some("cross-site"),
            evil
        ));
        assert!(!blocked(
            Method::POST,
            "/api/v1/config",
            Some("cross-site"),
            "https://dash.example"
        ));
    }

    #[test]
    fn only_listed_host_names_are_answered() {
        let known = |host| guards().is_known_host(&headers(&[("host", host)]));
        assert!(known("nas.local:8585"));
        assert!(known("cr.example.com"));
        assert!(!known("evil.com:8585"));
        assert!(Guards::new(vec!["*".into()], vec![], None).is_known_host(&headers(&[])));
    }

    #[test]
    fn attempts_are_limited_per_client_and_forgotten_after_the_window() {
        let limit = AttemptLimit::new(3, MINUTE);
        let (first, second) = (Some([10, 0, 0, 5].into()), Some([10, 0, 0, 6].into()));
        let start = Instant::now();
        for _ in 0..2 {
            limit.record_at(first, start);
        }
        assert!(!limit.is_reached_at(first, start));
        limit.record_at(first, start);
        assert!(limit.is_reached_at(first, start));
        assert!(!limit.is_reached_at(second, start));

        let later = start + Duration::from_secs(61);
        assert!(!limit.is_reached_at(first, later));
        limit.record_at(first, later);
        assert!(!limit.is_reached_at(first, later));
    }
}
