//! Signing in with an email address and a password.
//!
//! Which way works depends on the device client and changes over time, so the ways are tried in
//! turn. A wrong password or a block for too many attempts ends it at once: trying on would only
//! get the account locked.

use std::sync::{Arc, LazyLock};

use regex::Regex;
use reqwest::cookie::{CookieStore, Jar};
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, COOKIE, LOCATION, USER_AGENT};
use serde::Deserialize;
use serde_json::json;

use super::clients::{Clients, DeviceClient};
use super::{address, API, SIGN_IN, SITE};
use crate::http::{send, Failure, Http};

/// What Crunchyroll sends after every kind of sign-in.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Grant {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_in: i64,
    pub token_type: Option<String>,
    pub scope: Option<String>,
    pub country: Option<String>,
    pub account_id: Option<String>,
    pub profile_id: Option<String>,
}

pub struct SignedIn {
    pub grant: Grant,
    pub device_id: String,
    /// The client the session belongs to. Crunchyroll expects the same one from then on.
    pub client: DeviceClient,
}

pub fn token_address() -> String {
    address(API, "/auth/v1/token")
}

/// True if Crunchyroll no longer accepts this version of its app.
pub fn is_retired(failure: &Failure) -> bool {
    failure.body.contains("client_inactive") || failure.body.contains("invalid_client")
}

/// Asks for a token as `client`.
pub async fn request_grant(
    http: &Http,
    client: &DeviceClient,
    form: &[(&'static str, String)],
    cookie: Option<String>,
) -> Result<Grant, Failure> {
    let mut request = http
        .client()
        .post(token_address())
        .header(AUTHORIZATION, &client.authorization)
        .header(USER_AGENT, &client.user_agent)
        .form(form);
    if let Some(cookie) = cookie {
        // Only this cookie may go along. With others, Crunchyroll sees a mix of two clients and
        // refuses.
        request = request.header(COOKIE, cookie);
    }
    let reply = send(request).await?;
    serde_json::from_str(&reply.text)
        .map_err(|error| Failure::new(format!("the answer could not be read: {error}")))
}

struct Login<'a> {
    http: &'a Http,
    email: &'a str,
    password: &'a str,
}

#[derive(Debug)]
enum Problem {
    /// Another way may still work.
    Refused { message: String, retired: bool },
    /// The account itself was refused.
    Final(String),
}

impl From<Failure> for Problem {
    fn from(failure: Failure) -> Self {
        let body = &failure.body;
        if body.contains("invalid_credentials") {
            return Self::Final(
                "Invalid credentials - please check your email and password".into(),
            );
        }
        if body.contains("too_many_requests") {
            return Self::Final(
                "Crunchyroll blocked further sign-ins for now. Wait a few minutes before trying \
                 again."
                    .into(),
            );
        }
        let message = if failure.is_blocked() {
            "Crunchyroll's protection service blocked the sign-in. Try again later or set up \
             FlareSolverr."
                .into()
        } else if body.is_empty() {
            format!("Login failed: {failure}")
        } else {
            format!(
                "Login failed: {}",
                body.chars().take(500).collect::<String>()
            )
        };
        Self::Refused {
            message,
            retired: is_retired(&failure),
        }
    }
}

impl From<reqwest::Error> for Problem {
    fn from(error: reqwest::Error) -> Self {
        Self::refused(format!("Login failed: {error}"))
    }
}

impl Problem {
    fn refused(message: impl Into<String>) -> Self {
        Self::Refused {
            message: message.into(),
            retired: false,
        }
    }
}

/// Signs in with whichever way works. `clients` is brought up to date if one was retired.
pub async fn sign_in(
    http: &Http,
    clients: &mut Clients,
    email: &str,
    password: &str,
) -> Result<SignedIn, String> {
    let login = Login {
        http,
        email,
        password,
    };
    match login.try_all(clients).await {
        Ok(signed_in) => Ok(signed_in),
        Err(Problem::Final(message) | Problem::Refused { message, .. }) => Err(message),
    }
}

impl Login<'_> {
    async fn try_all(&self, clients: &mut Clients) -> Result<SignedIn, Problem> {
        let first = if clients.main.is_tv() {
            self.as_tv(clients).await
        } else {
            self.as_phone(clients).await
        };
        match first {
            Err(Problem::Refused { message, .. }) => {
                tracing::warn!("No app client worked; signing in like the website: {message}");
                self.with_website().await
            }
            result => result,
        }
    }

    /// The TV apps sign in with the password directly.
    async fn as_tv(&self, clients: &mut Clients) -> Result<SignedIn, Problem> {
        let mut problem = match self.with_password(&clients.main).await {
            Err(problem @ Problem::Refused { .. }) => problem,
            result => return result,
        };
        if matches!(problem, Problem::Refused { retired: true, .. }) {
            tracing::warn!("Crunchyroll retired this version of its TV app");
            let retired = clients.main.authorization.clone();
            clients.update(self.http).await;
            let updated = Some(clients.main.clone()).filter(|main| main.authorization != retired);
            let second = DeviceClient {
                endpoint: clients.main.endpoint.clone(),
                ..clients.second.clone()
            };
            for client in updated
                .into_iter()
                .chain([second, DeviceClient::last_resort()])
            {
                problem = match self.with_password(&client).await {
                    Err(problem @ Problem::Refused { .. }) => problem,
                    result => return result,
                };
            }
        }
        let Problem::Refused { message, .. } = problem else {
            return Err(problem);
        };
        tracing::warn!("Signing in with the password failed; trying a sign-in code: {message}");
        self.with_code(&clients.main).await
    }

    /// The phone apps exchange a code from the sign-in page.
    async fn as_phone(&self, clients: &Clients) -> Result<SignedIn, Problem> {
        for client in [clients.main.clone(), DeviceClient::earlier_android()] {
            match self.with_code(&client).await {
                Err(Problem::Refused { message, .. }) => {
                    tracing::warn!("Signing in with a code failed: {message}");
                }
                result => return result,
            }
        }
        self.with_password(&clients.main).await
    }

    async fn with_password(&self, client: &DeviceClient) -> Result<SignedIn, Problem> {
        let device_id = new_id();
        let mut form = client.form("password", &device_id);
        form.push(("username", self.email.to_owned()));
        form.push(("password", self.password.to_owned()));
        let grant = request_grant(self.http, client, &form, None).await?;
        signed_in(grant, device_id, client)
    }

    async fn with_code(&self, client: &DeviceClient) -> Result<SignedIn, Problem> {
        let client_id = client
            .client_id()
            .ok_or_else(|| Problem::refused("Login failed: this client has no usable id"))?;
        let (page, cookies) = self.open_sign_in_page(client).await?;

        let verifier = random_text(64);
        let sign_in = address(SIGN_IN, "");
        let sign_in = sign_in
            .parse()
            .map_err(|_| Problem::refused("Invalid address"))?;
        cookies.add_cookie_str(&format!("client_id={client_id}; Path=/"), &sign_in);
        cookies.add_cookie_str(&format!("device_id={}; Path=/", new_id()), &sign_in);
        let request = page
            .get(address(SIGN_IN, "/authorize"))
            .header(USER_AGENT, &client.user_agent)
            .query(&[
                ("client_id", client_id.as_str()),
                ("redirect_uri", "sso.crunchyroll://auth"),
                ("response_type", "code"),
                ("scope", "offline_access"),
                ("state", r#"{"flow":"SIGN_IN","flowRoot":"ONBOARDING"}"#),
                ("code_challenge", &verifier),
                ("code_challenge_method", "plain"),
            ]);
        // The code comes back in a redirect to the app, or in the page that starts it.
        let response = request.send().await?;
        let redirect = response
            .headers()
            .get(LOCATION)
            .and_then(|value| value.to_str().ok());
        let redirect = redirect.unwrap_or_default().to_owned();
        let page = response.text().await?;
        let code = find_code(&redirect).or(find_code(&page));
        let code = code.ok_or_else(|| {
            Problem::refused("Login failed: Crunchyroll did not send a sign-in code")
        })?;

        let device_id = new_id();
        let mut form = client.form("authorization_code", &device_id);
        form.push(("code", code));
        form.push(("code_verifier", verifier));
        let cookie = refresh_cookie(&session_cookie(&cookies)?);
        let grant = request_grant(self.http, client, &form, Some(cookie)).await?;
        signed_in(grant, device_id, client)
    }

    async fn with_website(&self) -> Result<SignedIn, Problem> {
        let client = DeviceClient::website(&self.website_client_id().await);
        let (_, cookies) = self.open_sign_in_page(&client).await?;
        let device_id = new_id();
        let form = client.form("etp_rt_cookie", &device_id);
        let cookie = format!("etp_rt={}", session_cookie(&cookies)?);
        let grant = request_grant(self.http, &client, &form, Some(cookie)).await?;
        signed_in(grant, device_id, &client)
    }

    /// The website names its client on every page.
    async fn website_client_id(&self) -> String {
        static CLIENT_ID: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r#"accountAuthClientId"\s*:\s*"([A-Za-z0-9_-]+)""#).unwrap()
        });
        const LAST_KNOWN: &str = "kmj7imhjt_q90lcbzzsj";
        match self.http.load(self.http.get(&address(SITE, "/"))).await {
            Ok(page) => CLIENT_ID
                .captures(&page.text)
                .map(|found| found[1].to_owned()),
            Err(failure) => {
                tracing::warn!("The Crunchyroll website could not be read: {failure}");
                None
            }
        }
        .unwrap_or_else(|| LAST_KNOWN.to_owned())
    }

    /// Signs in on the sign-in page. Its cookies are kept apart from all others.
    async fn open_sign_in_page(
        &self,
        client: &DeviceClient,
    ) -> Result<(reqwest::Client, Arc<Jar>), Problem> {
        let cookies = Arc::new(Jar::default());
        let page = self.http.separate_client(cookies.clone())?;
        let login = json!({"email": self.email, "password": self.password, "eventSettings": {}});
        let request = page
            .post(address(SIGN_IN, "/api/login"))
            .header(USER_AGENT, &client.user_agent)
            .header(CONTENT_TYPE, "text/plain; charset=UTF-8")
            .body(login.to_string());
        send(request).await?;
        Ok((page, cookies))
    }
}

fn signed_in(grant: Grant, device_id: String, client: &DeviceClient) -> Result<SignedIn, Problem> {
    if grant.refresh_token.is_none() {
        return Err(Problem::refused(
            "Login failed - no refresh token received from Crunchyroll",
        ));
    }
    Ok(SignedIn {
        grant,
        device_id,
        client: client.clone(),
    })
}

/// The refresh token, which the sign-in page keeps in a cookie.
fn session_cookie(cookies: &Jar) -> Result<String, Problem> {
    let sign_in = address(SIGN_IN, "/").parse().ok();
    let all = sign_in.and_then(|address| cookies.cookies(&address));
    all.as_ref()
        .and_then(|cookies| cookies.to_str().ok())
        .unwrap_or_default()
        .split("; ")
        .find_map(|cookie| cookie.strip_prefix("etp_rt="))
        .filter(|token| !token.is_empty())
        .map(String::from)
        .ok_or_else(|| Problem::refused("Login failed: the sign-in page did not open a session"))
}

pub fn refresh_cookie(refresh_token: &str) -> String {
    format!("etp_rt={refresh_token}; c_locale=en-US")
}

fn find_code(text: &str) -> Option<String> {
    static CODE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?:[?&]|\\u0026|&amp;)code=([A-Za-z0-9_-]+)").unwrap());
    CODE.captures(text).map(|found| found[1].to_owned())
}

pub fn new_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

fn random_text(length: usize) -> String {
    std::iter::repeat_with(|| uuid::Uuid::new_v4().simple().to_string())
        .flat_map(|text| text.into_bytes())
        .map(char::from)
        .take(length)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{Answer, Seen, StandIn};

    const RETIRED: &str =
        r#"{"code":"auth.obtain_access_token.client_inactive","error":"invalid_client"}"#;
    const GRANT: &str = r#"{"access_token":"account","refresh_token":"rotated","expires_in":300,"token_type":"Bearer","account_id":"acct"}"#;
    const NEWER_TV: &str = r#"[{"type":"tv","version_name":"99.0.0","version_code":"1","Authorization":"Basic bmV3OnR2"}]"#;

    struct Outcome {
        result: Result<SignedIn, String>,
        clients: Clients,
        /// The way and the client of each request for a token.
        tried: Vec<(String, String)>,
    }

    async fn sign_in_with(
        endpoint: &str,
        answer: impl Fn(&Seen) -> Answer + Send + Sync + 'static,
    ) -> Outcome {
        let service = StandIn::new(answer);
        let http = Http::new(service.config.clone()).unwrap();
        let mut settings = crate::config::Crunchyroll::default();
        settings.stream_endpoint.endpoint = endpoint.into();
        let mut clients = Clients::from_settings(&settings);
        let result = sign_in(&http, &mut clients, "user@example.test", "test-password").await;
        let tried = service
            .seen()
            .iter()
            .filter(|request| request.path == "/auth/v1/token")
            .map(|request| {
                let way = request.form()["grant_type"].clone();
                (way, request.header("authorization").to_owned())
            })
            .collect();
        Outcome {
            result,
            clients,
            tried,
        }
    }

    fn passwords(clients: &[&str]) -> Vec<(String, String)> {
        clients
            .iter()
            .map(|client| ("password".into(), client.to_string()))
            .collect()
    }

    /// The sign-in page of Crunchyroll, up to the code.
    fn sign_in_page(request: &Seen) -> Option<Answer> {
        match request.path.as_str() {
            "/api/login" => {
                Some(Answer::ok("{}").with("set-cookie", "etp_rt=sso-token; Path=/; HttpOnly"))
            }
            "/authorize" => {
                assert!(request.header("cookie").contains("etp_rt=sso-token"));
                assert!(request.header("cookie").contains("client_id="));
                Some(
                    Answer::new(302, "")
                        .with("location", "sso.crunchyroll://auth?state=1&code=the-code"),
                )
            }
            _ => None,
        }
    }

    #[tokio::test]
    async fn a_retired_tv_client_is_replaced_by_the_current_one() {
        let old = Clients::from_settings(&Default::default())
            .main
            .authorization;
        let outcome = sign_in_with("", {
            let old = old.clone();
            move |request| match request.host.as_str() {
                "codeberg.org" => Answer::ok(NEWER_TV),
                _ if request.header("authorization") == old => Answer::new(401, RETIRED),
                _ => Answer::ok(GRANT),
            }
        })
        .await;
        assert_eq!(outcome.result.ok().unwrap().grant.access_token, "account");
        assert_eq!(outcome.tried, passwords(&[&old, "Basic bmV3OnR2"]));
        assert_eq!(outcome.clients.main.authorization, "Basic bmV3OnR2");
    }

    #[tokio::test]
    async fn every_client_is_tried_before_giving_up_on_passwords() {
        let last = DeviceClient::last_resort().authorization;
        let clients = Clients::from_settings(&Default::default());
        let phone = clients.second.authorization.clone();
        let outcome = sign_in_with("", {
            let (last, phone) = (last.clone(), phone.clone());
            move |request| match request.header("authorization") {
                client if client == last => Answer::ok(GRANT),
                client if client == phone => {
                    Answer::new(400, r#"{"error":"unsupported_grant_type"}"#)
                }
                _ => Answer::new(401, RETIRED),
            }
        })
        .await;
        assert_eq!(
            outcome.tried,
            passwords(&[&clients.main.authorization, &phone, &last])
        );
        assert_eq!(outcome.result.ok().unwrap().client.authorization, last);
        assert_eq!(outcome.clients, clients);
    }

    #[tokio::test]
    async fn a_refused_account_is_not_tried_again() {
        for (body, expected) in [
            (
                r#"{"code":"auth.obtain_access_token.invalid_credentials"}"#,
                "Invalid credentials",
            ),
            (r#"{"error":"too_many_requests"}"#, "Wait a few minutes"),
        ] {
            let outcome = sign_in_with("", move |_| Answer::new(401, body)).await;
            assert!(outcome.result.err().unwrap().contains(expected));
            assert_eq!(outcome.tried.len(), 1);
        }
    }

    #[tokio::test]
    async fn phone_clients_sign_in_with_a_code() {
        let outcome = sign_in_with("android/phone", |request| {
            sign_in_page(request).unwrap_or_else(|| {
                let form = request.form();
                assert_eq!(form["code"], "the-code");
                assert_eq!(form["code_verifier"].len(), 64);
                assert_eq!(request.header("cookie"), "etp_rt=sso-token; c_locale=en-US");
                Answer::ok(GRANT)
            })
        })
        .await;
        assert_eq!(
            outcome.result.ok().unwrap().client.endpoint,
            "android/phone"
        );
    }

    #[tokio::test]
    async fn the_website_client_is_the_last_way() {
        let outcome = sign_in_with("", |request| {
            if let Some(answer) = sign_in_page(request) {
                return answer;
            }
            match request.path.as_str() {
                "/" => Answer::ok(r#"{"accountAuthClientId" : "web-id"}"#),
                "/auth/v1/token" if request.form()["grant_type"] == "etp_rt_cookie" => {
                    assert_eq!(request.header("cookie"), "etp_rt=sso-token");
                    Answer::ok(GRANT)
                }
                _ => Answer::new(400, "{}"),
            }
        })
        .await;
        let client = outcome.result.ok().unwrap().client;
        assert_eq!(client.client_id().as_deref(), Some("web-id"));
        assert_eq!(client.endpoint, "web/chrome");
        let ways: Vec<_> = outcome.tried.iter().map(|(way, _)| way.as_str()).collect();
        assert_eq!(ways, ["password", "authorization_code", "etp_rt_cookie"]);
    }

    #[test]
    fn a_code_is_found_in_pages_and_redirects() {
        for text in [
            "sso.crunchyroll://auth?code=a-1_b&state=x",
            r#""auth\u0026code=a-1_b""#,
            "?x=1&amp;code=a-1_b",
        ] {
            assert_eq!(find_code(text).as_deref(), Some("a-1_b"));
        }
        assert_eq!(find_code("error_code=5"), None);
    }
}
