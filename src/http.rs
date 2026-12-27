//! HTTP to the outside world, through the proxy and FlareSolverr the user set up.

use std::net::{IpAddr, Ipv4Addr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use reqwest::header::HeaderMap;
use reqwest::{redirect, ClientBuilder, Method, RequestBuilder, StatusCode};
use serde::Deserialize;
use serde_json::json;
use url::Url;

use crate::config::{ConfigStore, FlareSolverr, Proxy};

const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 \
                          (KHTML, like Gecko) Chrome/146.0.0.0 Safari/537.36";
const TIMEOUT: Duration = Duration::from_secs(100);

pub struct Http {
    config: Arc<ConfigStore>,
    /// The client in use and the proxy settings it was made for.
    client: Mutex<(Proxy, reqwest::Client)>,
    solver: reqwest::Client,
}

pub struct Reply {
    pub status: StatusCode,
    pub text: String,
    pub headers: HeaderMap,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Failure {
    /// Missing if no answer arrived.
    pub status: Option<StatusCode>,
    pub body: String,
    reason: String,
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.reason)
    }
}

impl From<Failure> for String {
    fn from(failure: Failure) -> Self {
        failure.reason
    }
}

impl Failure {
    pub fn new(reason: impl Into<String>) -> Self {
        Self {
            status: None,
            body: String::new(),
            reason: reason.into(),
        }
    }

    /// The same failure in words that say more to the user.
    pub fn because(self, reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
            ..self
        }
    }

    /// True if a protection service answered instead of the website.
    pub fn is_blocked(&self) -> bool {
        is_challenge(&self.body)
    }

    /// True if trying again may work: no answer, or a problem on the server's side.
    pub fn is_temporary(&self) -> bool {
        self.status.is_none_or(|status| {
            status.is_server_error()
                || matches!(
                    status,
                    StatusCode::REQUEST_TIMEOUT | StatusCode::TOO_MANY_REQUESTS
                )
        })
    }
}

impl Http {
    pub fn new(config: Arc<ConfigStore>) -> reqwest::Result<Self> {
        let proxy = config.get().proxy.clone();
        let client = builder(&proxy).cookie_store(true).build()?;
        let solver = reqwest::Client::builder()
            .timeout(Duration::from_secs(120))
            .build()?;
        Ok(Self {
            config,
            client: Mutex::new((proxy, client)),
            solver,
        })
    }

    /// The shared client. Changed proxy settings take effect with the next request, while
    /// downloads that are running keep the connection they have.
    pub fn client(&self) -> reqwest::Client {
        let settings = self.config.get();
        let mut current = self.client.lock().unwrap();
        if current.0 != settings.proxy {
            match builder(&settings.proxy).cookie_store(true).build() {
                Ok(client) => *current = (settings.proxy.clone(), client),
                Err(error) => tracing::error!("The proxy settings cannot be used: {error}"),
            }
        }
        current.1.clone()
    }

    /// A client with cookies of its own that shows redirects instead of following them.
    pub fn separate_client(
        &self,
        cookies: Arc<reqwest::cookie::Jar>,
    ) -> reqwest::Result<reqwest::Client> {
        builder(&self.config.get().proxy)
            .cookie_provider(cookies)
            .redirect(redirect::Policy::none())
            .build()
    }

    pub fn get(&self, address: &str) -> RequestBuilder {
        self.client().get(address)
    }

    /// Loads a page or API answer. If a protection service blocks it and FlareSolverr is set up,
    /// FlareSolverr loads it instead.
    pub async fn load(&self, request: RequestBuilder) -> Result<Reply, Failure> {
        let solvable = request.try_clone().and_then(|request| request.build().ok());
        let result = send(request).await;
        let config = self.config.get();
        match (result, solvable) {
            (Err(failure), Some(request))
                if failure.is_blocked()
                    && config.flare_solverr.enabled
                    && request.method() == Method::GET =>
            {
                self.solve(&config.flare_solverr, request.url())
                    .await
                    .map_err(|reason| {
                        tracing::error!("FlareSolverr could not load {}: {reason}", request.url());
                        failure
                    })
            }
            (result, _) => result,
        }
    }

    async fn solve(&self, settings: &FlareSolverr, url: &Url) -> Result<Reply, String> {
        #[derive(Deserialize)]
        struct Answer {
            solution: Solution,
        }
        #[derive(Deserialize)]
        struct Solution {
            response: String,
        }
        let scheme = if settings.use_ssl { "https" } else { "http" };
        let address = format!("{scheme}://{}:{}/v1", settings.host, settings.port);
        let request = json!({"cmd": "request.get", "url": url.as_str(), "maxTimeout": 60_000});
        let reply = send(self.solver.post(address).json(&request))
            .await
            .map_err(|e| e.to_string())?;
        let answer: Answer = serde_json::from_str(&reply.text).map_err(|e| e.to_string())?;
        Ok(Reply {
            status: StatusCode::OK,
            text: answer.solution.response,
            headers: HeaderMap::new(),
        })
    }
}

/// Sends a request and reads the whole answer. Anything but a success status is a failure.
pub async fn send(request: RequestBuilder) -> Result<Reply, Failure> {
    let unanswered = |error: reqwest::Error| Failure::new(with_causes(&error.without_url()));
    let response = request.send().await.map_err(unanswered)?;
    let status = response.status();
    let headers = response.headers().clone();
    let text = response.text().await.map_err(unanswered)?;
    if status.is_success() {
        Ok(Reply {
            status,
            text,
            headers,
        })
    } else {
        let reason = format!("the server answered {status}");
        Err(Failure {
            status: Some(status),
            body: text,
            reason,
        })
    }
}

/// An error with everything that led to it. The outer message alone rarely says what went wrong.
pub fn with_causes(error: &dyn std::error::Error) -> String {
    let mut text = error.to_string();
    let mut cause = error.source();
    while let Some(inner) = cause {
        text = format!("{text}: {inner}");
        cause = inner.source();
    }
    text
}

/// The address to use for something on the internet. Tests, and debug builds started with
/// `CRUNCHARR_STAND_IN`, use plain HTTP so a stand-in can answer.
pub fn outside(address: &str) -> String {
    let stand_in =
        cfg!(test) || cfg!(debug_assertions) && std::env::var_os("CRUNCHARR_STAND_IN").is_some();
    match address.strip_prefix("https://") {
        Some(rest) if stand_in => format!("http://{rest}"),
        _ => address.to_owned(),
    }
}

pub fn is_crunchyroll(url: &Url) -> bool {
    let host = url.host_str().unwrap_or_default();
    host == "crunchyroll.com" || host.ends_with(".crunchyroll.com")
}

fn is_challenge(page: &str) -> bool {
    [
        "Just a moment...",
        "Access denied",
        "Attention Required! | Cloudflare",
        "DDOS-GUARD",
    ]
    .iter()
    .any(|title| page.contains(&format!("<title>{title}</title>")))
        || page.trim() == "error code: 1020"
}

fn builder(proxy: &Proxy) -> ClientBuilder {
    let builder = reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .timeout(TIMEOUT)
        // Crunchyroll ties playback to the address of the sign-in. A mix of IPv4 and IPv6
        // connections would look like two viewers.
        .local_address(IpAddr::V4(Ipv4Addr::UNSPECIFIED))
        .no_proxy();
    let Some(address) = proxy_address(proxy) else {
        return builder;
    };
    let all_traffic = proxy.all_traffic;
    let mut route = reqwest::Proxy::custom(move |url| {
        (all_traffic || is_crunchyroll(url)).then(|| address.clone())
    });
    if let Some(username) = proxy
        .username
        .as_deref()
        .filter(|username| !username.is_empty())
    {
        route = route.basic_auth(username, proxy.password.as_deref().unwrap_or_default());
    }
    builder.proxy(route)
}

fn proxy_address(proxy: &Proxy) -> Option<Url> {
    let host = proxy
        .host
        .as_deref()
        .map(str::trim)
        .filter(|host| !host.is_empty())?;
    let scheme = if proxy.socks { "socks5h" } else { "http" };
    let address = Url::parse(&format!("{scheme}://{host}:{}", proxy.port));
    address.ok().filter(|_| proxy.enabled)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{Answer, StandIn};

    #[tokio::test]
    async fn a_changed_proxy_is_used_for_the_next_request() {
        let (first, second) = (
            StandIn::new(|_| Answer::ok("one")),
            StandIn::new(|_| Answer::ok("two")),
        );
        let http = Http::new(first.config.clone()).unwrap();
        let load = || async {
            http.load(http.get("http://www.crunchyroll.com/"))
                .await
                .unwrap()
                .text
        };
        assert_eq!(load().await, "one");
        let port = second.config.get().proxy.port;
        first
            .config
            .update(|config| {
                config.proxy.port = port;
                Ok(())
            })
            .unwrap();
        assert_eq!(load().await, "two");
    }

    #[tokio::test]
    async fn flare_solverr_is_asked_only_when_the_direct_way_is_blocked() {
        let service = StandIn::new(|request| match request.path.as_str() {
            "/v1" => Answer::ok(r#"{"solution":{"response":"solved"}}"#),
            "/blocked" => Answer::new(403, "<title>Just a moment...</title>"),
            "/refused" => Answer::new(403, "no"),
            _ => Answer::ok("direct"),
        });
        service
            .config
            .update(|config| {
                let port = config.proxy.port;
                config.flare_solverr = FlareSolverr {
                    enabled: true,
                    port,
                    ..FlareSolverr::default()
                };
                Ok(())
            })
            .unwrap();
        let http = Http::new(service.config.clone()).unwrap();
        let load = |path| http.load(http.get(&format!("http://www.crunchyroll.com{path}")));
        assert_eq!(load("/open").await.unwrap().text, "direct");
        assert_eq!(load("/blocked").await.unwrap().text, "solved");
        assert_eq!(
            load("/refused").await.err().unwrap().status,
            Some(StatusCode::FORBIDDEN)
        );
        assert_eq!(service.paths(), ["/open", "/blocked", "/v1", "/refused"]);
    }

    #[test]
    fn only_crunchyroll_goes_through_a_limited_proxy() {
        let is_target = |url| is_crunchyroll(&Url::parse(url).unwrap());
        assert!(is_target("https://beta-api.crunchyroll.com/x"));
        assert!(!is_target("https://crunchyroll.com.evil.example/x"));
        assert!(!is_target("https://graphql.anilist.co/"));
    }
}
