//! A stand-in for the websites the app talks to. The app reaches it as a proxy, so requests
//! arrive here with the address they were meant for.

pub mod crunchyroll;
pub mod sonarr;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use axum::extract::Request;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};

use crate::config::ConfigStore;
use crate::crunchyroll::{Catalog, Session};
use crate::history::History;
use crate::http::Http;
use crate::notifications::Notifier;
use crate::sonarr::{Identities, Sonarr};
use crate::webhook::WebhookSender;

use crunchyroll::FakeCrunchyroll;
use sonarr::FakeSonarr;

#[derive(Debug, Clone)]
pub struct Seen {
    pub method: String,
    pub host: String,
    pub path: String,
    pub query: BTreeMap<String, String>,
    pub headers: HeaderMap,
    pub body: String,
}

impl Seen {
    pub fn header(&self, name: &str) -> &str {
        self.headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
    }

    /// The fields of a submitted form.
    pub fn form(&self) -> BTreeMap<String, String> {
        url::form_urlencoded::parse(self.body.as_bytes())
            .into_owned()
            .collect()
    }
}

pub struct Answer {
    status: u16,
    headers: Vec<(&'static str, String)>,
    body: String,
}

impl Answer {
    pub fn new(status: u16, body: impl Into<String>) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body: body.into(),
        }
    }

    pub fn ok(body: impl Into<String>) -> Self {
        Self::new(200, body)
    }

    pub fn missing() -> Self {
        Self::new(404, "")
    }

    pub fn with(mut self, name: &'static str, value: &str) -> Self {
        self.headers.push((name, value.to_owned()));
        self
    }
}

pub struct StandIn {
    pub config: Arc<ConfigStore>,
    pub dir: tempfile::TempDir,
    seen: Arc<Mutex<Vec<Seen>>>,
}

impl StandIn {
    /// Crunchyroll and Sonarr with the content of a test.
    pub fn with(crunchyroll: &FakeCrunchyroll, sonarr: &FakeSonarr) -> Self {
        let (crunchyroll, sonarr) = (crunchyroll.clone(), sonarr.clone());
        Self::new(move |request| match request.path.starts_with("/api/v3/") {
            true => sonarr.answer(request),
            false => crunchyroll.answer(request),
        })
    }

    /// Starts answering. The settings of the stand-in send all traffic to it.
    pub fn new(answer: impl Fn(&Seen) -> Answer + Send + Sync + 'static) -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(Vec::new()));

        let answer = Arc::new(answer);
        let log = seen.clone();
        let app = axum::Router::new().fallback(move |request: Request| {
            let (answer, log) = (answer.clone(), log.clone());
            async move { respond(&*answer, &log, request).await }
        });
        let listener = tokio::net::TcpListener::from_std(listener).unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await });

        let dir = tempfile::tempdir().unwrap();
        let config = Arc::new(ConfigStore::open(dir.path().join("cruncharr.yaml")));
        config
            .update(|config| {
                config.proxy.enabled = true;
                config.proxy.all_traffic = true;
                config.proxy.host = Some("127.0.0.1".into());
                config.proxy.port = port.into();
                // The usual place is outside of this folder.
                let queue = dir.path().join("queue.json");
                config.queue.queue_file_path = queue.to_string_lossy().into();
                Ok(())
            })
            .unwrap();
        Self { config, dir, seen }
    }

    pub fn http(&self) -> Arc<Http> {
        Arc::new(Http::new(self.config.clone()).unwrap())
    }

    /// Saves a sign-in that is good for an hour. Sessions opened later use it.
    pub fn sign_in(&self) {
        let token = serde_json::json!({
            "access_token": "account",
            "refresh_token": "saved",
            "account_id": "acct",
            "device_id": "dev",
            "expires": chrono::Utc::now() + chrono::TimeDelta::hours(1),
        });
        std::fs::write(self.dir.path().join("token_tv.json"), token.to_string()).unwrap();
    }

    pub fn session(&self) -> Arc<Session> {
        let notifier = Notifier::new(self.config.clone(), WebhookSender::new().unwrap());
        let notifier = Arc::new(notifier);
        Arc::new(Session::open(self.config.clone(), self.http(), notifier))
    }

    pub fn catalog(&self) -> Arc<Catalog> {
        Arc::new(Catalog::new(self.http(), self.session()))
    }

    /// A Sonarr that answers here too. Its requests arrive without a host.
    pub fn sonarr(&self) -> Arc<Sonarr> {
        self.config
            .update(|config| {
                config.sonarr.enabled = true;
                config.sonarr.host = Some("127.0.0.1".into());
                config.sonarr.port = config.proxy.port;
                config.sonarr.api_key = Some("key".into());
                Ok(())
            })
            .unwrap();
        Arc::new(Sonarr::new(self.config.clone()).unwrap())
    }

    pub fn history(&self) -> Arc<History> {
        let sonarr = Arc::new(Sonarr::new(self.config.clone()).unwrap());
        self.history_with(sonarr, self.catalog())
    }

    pub fn history_with(&self, sonarr: Arc<Sonarr>, catalog: Arc<Catalog>) -> Arc<History> {
        let identities = Arc::new(Identities::new(sonarr.clone(), catalog.clone()));
        let config = self.config.clone();
        Arc::new(History::new(config, sonarr, identities, catalog))
    }

    pub fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }

    pub fn paths(&self) -> Vec<String> {
        self.seen()
            .into_iter()
            .map(|request| request.path)
            .collect()
    }
}

async fn respond(
    answer: &(dyn Fn(&Seen) -> Answer + Send + Sync),
    log: &Mutex<Vec<Seen>>,
    request: Request,
) -> Response {
    let (parts, body) = request.into_parts();
    let body = axum::body::to_bytes(body, usize::MAX).await.unwrap();
    let query = parts.uri.query().unwrap_or_default();
    let seen = Seen {
        method: parts.method.to_string(),
        host: parts.uri.host().unwrap_or_default().to_owned(),
        path: parts.uri.path().to_owned(),
        query: url::form_urlencoded::parse(query.as_bytes())
            .into_owned()
            .collect(),
        headers: parts.headers,
        body: String::from_utf8_lossy(&body).into_owned(),
    };
    let answer = answer(&seen);
    log.lock().unwrap().push(seen);
    let mut response = (StatusCode::from_u16(answer.status).unwrap(), answer.body).into_response();
    for (name, value) in answer.headers {
        response.headers_mut().append(name, value.parse().unwrap());
    }
    response
}
