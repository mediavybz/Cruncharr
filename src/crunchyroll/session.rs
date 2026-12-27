//! The saved sign-in, and the token to use for each request.
//!
//! Access tokens last only minutes. Renewing one also replaces the token used for renewing, and
//! using an old one twice makes Crunchyroll end the whole session. So only one renewal runs at a
//! time, and its result is saved before anything else happens, even if nobody waits for it any more.

use std::future::Future;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use chrono::{DateTime, Local, TimeDelta, Utc};
use reqwest::StatusCode;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use tokio::sync::Mutex;

use super::clients::{Clients, DeviceClient};
use super::device_code::{self, DeviceCode};
use super::login::{self, is_retired, refresh_cookie, request_grant, Grant, SignedIn};
use super::{address, API, SITE};
use crate::config::{Config, ConfigStore};
use crate::http::{Failure, Http};
use crate::notifications::Notifier;
use crate::{files, json};

/// Renews a token this long before it ends, so it lasts for the request it is used for.
const RENEW_EARLY: TimeDelta = TimeDelta::seconds(60);
/// How long the end of the app may be delayed by a renewal.
const LAST_RENEWAL: Duration = Duration::from_secs(5);
const LONGEST_WAIT: Duration = Duration::from_secs(15 * 60);
const BETWEEN_CLIENT_UPDATES: Duration = Duration::from_secs(10 * 60);
/// How long the profile and the subscription are trusted before they are loaded again.
const PROFILE_LASTS: Duration = Duration::from_secs(60 * 60);
/// The website's client for visitors who are not signed in.
const VISITOR_CLIENT: &str = "cr_web";

pub struct Session {
    config: Arc<ConfigStore>,
    http: Arc<Http>,
    notifier: Arc<Notifier>,
    state: RwLock<State>,
    /// Held while signing in or renewing.
    renewing: Mutex<Attempts>,
    visitor: Mutex<Option<Visitor>>,
    /// The last code that was asked for.
    code: std::sync::Mutex<Option<CodeSignIn>>,
}

/// A sign-in that the user confirms on Crunchyroll's website.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CodeSignIn {
    pub code: String,
    /// Where to enter it.
    pub address: String,
    pub expires: DateTime<Utc>,
    pub state: CodeState,
    /// Why it failed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub enum CodeState {
    Waiting,
    Done,
    Failed,
}

struct State {
    token: Option<Token>,
    /// The profile in use, once it has been loaded.
    profile: Option<Profile>,
    profiles: Vec<Profile>,
    profile_loaded: Option<Instant>,
    /// Missing until Crunchyroll has answered.
    premium: Option<bool>,
    /// Why the saved sign-in cannot be used right now.
    error: Option<String>,
    clients: Clients,
}

#[derive(Default)]
struct Attempts {
    failed: u32,
    next: Option<Instant>,
    client_update: Option<Instant>,
}

struct Visitor {
    access_token: String,
    expires: DateTime<Local>,
}

/// The contents of the sign-in file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Token {
    access_token: String,
    refresh_token: String,
    expires_in: i64,
    token_type: Option<String>,
    scope: Option<String>,
    country: Option<String>,
    account_id: String,
    profile_id: Option<String>,
    device_id: String,
    #[serde(deserialize_with = "time_or_past")]
    expires: DateTime<Local>,
    /// The client that signed in, if it is not the usual one.
    #[serde(skip_serializing_if = "Option::is_none")]
    client: Option<DeviceClient>,
}

impl Default for Token {
    fn default() -> Self {
        Self {
            access_token: String::new(),
            refresh_token: String::new(),
            expires_in: 0,
            token_type: None,
            scope: None,
            country: None,
            account_id: String::new(),
            profile_id: None,
            device_id: String::new(),
            expires: DateTime::UNIX_EPOCH.into(),
            client: None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Profile {
    pub profile_id: String,
    pub profile_name: String,
    pub username: String,
    pub avatar: String,
    pub preferred_content_audio_language: String,
    pub preferred_content_subtitle_language: String,
    pub is_selected: bool,
    pub can_switch: bool,
    pub is_pin_protected: bool,
}

/// What a request for the signed-in user needs.
#[derive(Debug, Clone, PartialEq)]
pub struct Account {
    pub access_token: String,
    pub account_id: String,
    pub client: DeviceClient,
}

/// What the page shows about the sign-in.
#[derive(Debug, Clone, Default)]
pub struct Status {
    pub profile: Option<Profile>,
    pub profiles: Vec<Profile>,
    /// Missing if somebody is signed in, but it is not known right now what they pay for.
    pub premium: Option<bool>,
    pub error: Option<String>,
}

impl Token {
    fn new(grant: Grant, device_id: String, client: Option<DeviceClient>) -> Self {
        Self {
            expires: Local::now() + TimeDelta::seconds(grant.expires_in),
            access_token: grant.access_token,
            refresh_token: grant.refresh_token.unwrap_or_default(),
            expires_in: grant.expires_in,
            token_type: grant.token_type,
            scope: grant.scope,
            country: grant.country,
            account_id: grant.account_id.unwrap_or_default(),
            profile_id: grant.profile_id,
            device_id,
            client,
        }
    }

    fn is_fresh(&self) -> bool {
        !self.access_token.is_empty() && Local::now() + RENEW_EARLY < self.expires
    }
}

impl State {
    fn sign_out(&mut self) {
        self.token = None;
        self.profile = None;
        self.profiles.clear();
        self.premium = None;
        self.error = None;
    }
}

impl Attempts {
    fn is_waiting(&self) -> bool {
        self.next.is_some_and(|next| Instant::now() < next)
    }

    /// Waits 1, 2, 4, 8 and then 15 minutes. Trying again with every request looks like an
    /// attack and can get the account blocked.
    fn failed(&mut self) {
        let minutes = 1 << self.failed.min(6);
        let wait = Duration::from_secs(minutes * 60).min(LONGEST_WAIT);
        self.failed += 1;
        self.next = Some(Instant::now() + wait);
        tracing::warn!(
            "Next try to renew the sign-in in {} min",
            wait.as_secs() / 60
        );
    }

    fn succeeded(&mut self) {
        self.failed = 0;
        self.next = None;
    }
}

impl Session {
    pub fn open(config: Arc<ConfigStore>, http: Arc<Http>, notifier: Arc<Notifier>) -> Self {
        let settings = config.get();
        let state = State {
            token: read_token(&settings),
            profile: None,
            profiles: Vec::new(),
            profile_loaded: None,
            premium: None,
            error: None,
            clients: Clients::from_settings(&settings.crunchyroll),
        };
        Self {
            config,
            http,
            notifier,
            state: RwLock::new(state),
            renewing: Mutex::default(),
            visitor: Mutex::default(),
            code: Default::default(),
        }
    }

    pub fn status(&self) -> Status {
        let state = self.state.read().unwrap();
        let works = state.token.is_some() && state.error.is_none();
        let profile = state.profile.clone().filter(|_| works);
        Status {
            premium: match state.token {
                Some(_) => state.premium.filter(|_| profile.is_some()),
                None => Some(false),
            },
            profile,
            profiles: state.profiles.clone(),
            error: state.error.clone(),
        }
    }

    /// Whose catalog is being shown. It differs by account, profile and country.
    pub fn viewer(&self) -> String {
        let state = self.state.read().unwrap();
        match &state.token {
            Some(token) if state.error.is_none() => {
                let profile = state
                    .profile
                    .as_ref()
                    .map(|profile| profile.profile_id.as_str());
                let profile = profile.or(token.profile_id.as_deref()).unwrap_or_default();
                let country = token.country.as_deref().unwrap_or_default();
                format!("{}|{profile}|{country}", token.account_id)
            }
            _ => String::new(),
        }
    }

    /// Brings back the saved sign-in, or signs in with the email address and password from the
    /// settings.
    pub async fn start(self: &Arc<Self>) {
        let signed_in = if self.account().await.is_some() {
            Ok(())
        } else {
            let settings = self.config.get();
            let (email, password) = (&settings.crunchyroll.email, &settings.crunchyroll.password);
            if email.is_empty() || password.is_empty() {
                Err("no saved sign-in".to_owned())
            } else {
                tracing::info!("Signing in with the email address and password from the settings");
                self.sign_in(email, password).await
            }
        };
        match signed_in {
            Ok(()) => {
                let name = self.status().profile.unwrap_or_default().username;
                tracing::info!("Signed in to Crunchyroll as {name}");
            }
            Err(error) => tracing::warn!("Not signed in to Crunchyroll: {error}"),
        }
    }

    /// The signed-in user, with a token that can be used now.
    pub async fn account(self: &Arc<Self>) -> Option<Account> {
        if !self.renew(false).await {
            return None;
        }
        let is_known = {
            let state = self.state.read().unwrap();
            state.profile.is_some() && state.premium.is_some()
        };
        if !is_known {
            self.load_profiles().await;
        }
        let state = self.state.read().unwrap();
        let token = state.token.as_ref().filter(|_| state.profile.is_some())?;
        Some(Account {
            access_token: token.access_token.clone(),
            account_id: token.account_id.clone(),
            client: token.client.as_ref().unwrap_or(&state.clients.main).clone(),
        })
    }

    /// A token for browsing the catalog: the user's own, or that of a visitor.
    pub async fn catalog_token(self: &Arc<Self>) -> Result<String, Failure> {
        if self.renew(false).await {
            if let Some(token) = &self.state.read().unwrap().token {
                return Ok(token.access_token.clone());
            }
        }
        let mut visitor = self.visitor.lock().await;
        if let Some(visitor) = &*visitor {
            if Local::now() + RENEW_EARLY < visitor.expires {
                return Ok(visitor.access_token.clone());
            }
        }
        let grant = self.visit().await?;
        let expires = Local::now() + TimeDelta::seconds(grant.expires_in);
        *visitor = Some(Visitor {
            access_token: grant.access_token.clone(),
            expires,
        });
        Ok(grant.access_token)
    }

    async fn visit(&self) -> Result<Grant, Failure> {
        let Clients { main, second, .. } = self.state.read().unwrap().clients.clone();
        let mut failure = Failure::new("no client");
        for client in [DeviceClient::website(VISITOR_CLIENT), main, second] {
            let form = client.form("client_id", &login::new_id());
            match request_grant(&self.http, &client, &form, None).await {
                Ok(grant) => return Ok(grant),
                Err(error) => failure = error,
            }
            if !is_retired(&failure) {
                break;
            }
        }
        tracing::error!("Crunchyroll did not let a visitor in: {failure}");
        Err(failure)
    }

    /// Makes sure the user's token can be used. False if nobody is signed in or it cannot be
    /// renewed right now.
    pub async fn renew(self: &Arc<Self>, always: bool) -> bool {
        let session = self.clone();
        to_the_end(async move { session.renew_now(always).await }).await
    }

    async fn renew_now(&self, always: bool) -> bool {
        let mut attempts = self.renewing.lock().await;
        let Some(token) = self.state.read().unwrap().token.clone() else {
            return false;
        };
        if token.is_fresh() && !always {
            return true;
        }
        if attempts.is_waiting() {
            return false;
        }
        match self.request_renewal(&token, &mut attempts).await {
            Ok(grant) => {
                attempts.succeeded();
                self.keep(Token::new(grant, token.device_id, token.client));
                self.notifier.login_works().await;
                let loaded = self.state.read().unwrap().profile_loaded;
                if loaded.is_some_and(|loaded| loaded.elapsed() > PROFILE_LASTS) {
                    self.load_profiles().await;
                }
                true
            }
            Err(failure) => {
                attempts.failed();
                self.renewal_failed(&failure, attempts.failed).await;
                false
            }
        }
    }

    async fn request_renewal(
        &self,
        token: &Token,
        attempts: &mut Attempts,
    ) -> Result<Grant, Failure> {
        let request = |client: DeviceClient| async move {
            let mut form = client.form("refresh_token", &token.device_id);
            form.push(("refresh_token", token.refresh_token.clone()));
            let cookie = refresh_cookie(&token.refresh_token);
            request_grant(&self.http, &client, &form, Some(cookie)).await
        };
        let client = self.client_of(token);
        let result = request(client.clone()).await;
        let was_updated = attempts
            .client_update
            .is_some_and(|last| last.elapsed() < BETWEEN_CLIENT_UPDATES);
        if !result.as_ref().is_err_and(is_retired) || was_updated {
            return result;
        }
        tracing::warn!("Crunchyroll retired this version of its app");
        attempts.client_update = Some(Instant::now());
        let mut clients = self.state.read().unwrap().clients.clone();
        clients.update(&self.http).await;
        self.state.write().unwrap().clients = clients;
        let updated = self.client_of(token);
        if updated == client {
            result
        } else {
            request(updated).await
        }
    }

    fn client_of(&self, token: &Token) -> DeviceClient {
        token
            .client
            .clone()
            .unwrap_or_else(|| self.state.read().unwrap().clients.main.clone())
    }

    /// Ends the session if Crunchyroll refused it for good. After any other problem it stays,
    /// because it will work again later.
    async fn renewal_failed(&self, failure: &Failure, failed: u32) {
        let user = {
            let state = self.state.read().unwrap();
            state
                .profile
                .as_ref()
                .map(|profile| profile.username.clone())
        };
        let is_over = failure.status == Some(StatusCode::BAD_REQUEST)
            || failure.body.to_ascii_lowercase().contains("invalid_grant");
        if is_over {
            tracing::warn!("Crunchyroll ended the session. Sign in again: {failure}");
            self.forget();
        } else {
            tracing::error!("The Crunchyroll sign-in could not be renewed: {failure}");
            self.state.write().unwrap().error = Some(format!(
                "Crunchyroll did not renew the saved sign-in ({failure}). It is kept and tried \
                 again later."
            ));
        }
        if let Some(user) = user.filter(|_| is_over || failed >= 3) {
            self.notifier.login_expired(&user).await;
        }
    }

    pub async fn sign_in(self: &Arc<Self>, email: &str, password: &str) -> Result<(), String> {
        let (session, email, password) = (self.clone(), email.to_owned(), password.to_owned());
        to_the_end(async move { session.sign_in_now(&email, &password).await }).await
    }

    async fn sign_in_now(&self, email: &str, password: &str) -> Result<(), String> {
        let mut attempts = self.renewing.lock().await;
        tracing::info!("Signing in to Crunchyroll");
        let mut clients = self.state.read().unwrap().clients.clone();
        let result = login::sign_in(&self.http, &mut clients, email, password).await;
        self.state.write().unwrap().clients = clients;
        self.use_sign_in(result?, &mut attempts).await;
        Ok(())
    }

    async fn use_sign_in(&self, signed_in: SignedIn, attempts: &mut Attempts) {
        attempts.succeeded();
        let usual = self.state.read().unwrap().clients.main.clone();
        let client = Some(signed_in.client).filter(|client| *client != usual);
        self.keep(Token::new(signed_in.grant, signed_in.device_id, client));
        // It may be another account.
        self.state.write().unwrap().premium = None;
        self.load_profiles().await;
        self.notifier.login_works().await;
    }

    /// Asks for a code and waits in the background until the user has confirmed it. The page may
    /// be closed in the meantime, such as on a phone.
    pub async fn sign_in_with_code(self: &Arc<Self>) -> Result<CodeSignIn, String> {
        let mut clients = self.state.read().unwrap().clients.clone();
        let code = device_code::request(&self.http, &mut clients).await;
        self.state.write().unwrap().clients = clients;
        let code = code.map_err(|failure| format!("Crunchyroll gave no code: {failure}"))?;
        let sign_in = CodeSignIn {
            code: code.code.clone(),
            address: format!("https://{SITE}/activate"),
            expires: Utc::now() + code.lasts,
            state: CodeState::Waiting,
            error: None,
        };
        *self.code.lock().unwrap() = Some(sign_in.clone());
        let session = self.clone();
        tokio::spawn(async move { session.wait_for(code).await });
        Ok(sign_in)
    }

    pub fn code_sign_in(&self) -> Option<CodeSignIn> {
        self.code.lock().unwrap().clone()
    }

    async fn wait_for(&self, code: DeviceCode) {
        let end = Instant::now() + code.lasts;
        let result = loop {
            tokio::time::sleep(code.between_questions).await;
            // Somebody asked for another code.
            if self
                .code_sign_in()
                .is_none_or(|last| last.code != code.code)
            {
                return;
            }
            if Instant::now() >= end {
                break Err("The code has expired. Get a new one.".to_owned());
            }
            match code.redeem(&self.http).await {
                Ok(Some(signed_in)) => break Ok(signed_in),
                Ok(None) => {}
                Err(failure) if !failure.is_temporary() => {
                    tracing::warn!("The sign-in code was refused: {failure}: {}", failure.body);
                    break Err("Crunchyroll no longer accepts this code. Get a new one.".into());
                }
                Err(failure) => tracing::warn!("Crunchyroll did not answer: {failure}"),
            }
        };
        let error = match result {
            Ok(signed_in) => {
                let mut attempts = self.renewing.lock().await;
                self.use_sign_in(signed_in, &mut attempts).await;
                tracing::info!("Signed in to Crunchyroll with a code");
                None
            }
            Err(reason) => Some(reason),
        };
        let mut last = self.code.lock().unwrap();
        if let Some(last) = last.as_mut().filter(|last| last.code == code.code) {
            last.state = match error {
                None => CodeState::Done,
                Some(_) => CodeState::Failed,
            };
            last.error = error;
        }
    }

    pub async fn sign_out(&self) {
        let _renewing = self.renewing.lock().await;
        self.forget();
    }

    pub async fn switch_profile(
        self: &Arc<Self>,
        profile_id: &str,
        pin: Option<&str>,
    ) -> Result<(), String> {
        let (session, profile_id) = (self.clone(), profile_id.to_owned());
        let pin = pin.map(str::to_owned);
        to_the_end(async move {
            let pin = pin.as_deref();
            session.switch_profile_now(&profile_id, pin).await
        })
        .await
    }

    async fn switch_profile_now(&self, profile_id: &str, pin: Option<&str>) -> Result<(), String> {
        let _renewing = self.renewing.lock().await;
        let token = self
            .state
            .read()
            .unwrap()
            .token
            .clone()
            .ok_or("Nobody is signed in")?;
        let client = self.client_of(&token);
        let mut form = client.form("refresh_token_profile_id", &token.device_id);
        form.retain(|(name, _)| *name != "scope");
        form.push(("profile_id", profile_id.to_owned()));
        if let Some(pin) = pin.map(str::trim).filter(|pin| !pin.is_empty()) {
            form.push(("profile_pin", pin.to_owned()));
        }
        let cookie = format!("etp_rt={}", token.refresh_token);
        match request_grant(&self.http, &client, &form, Some(cookie)).await {
            Ok(grant) => {
                self.keep(Token::new(grant, token.device_id, token.client));
                self.load_profiles().await;
                Ok(())
            }
            Err(failure) => {
                tracing::error!("Switching the profile failed: {failure}: {}", failure.body);
                let detail = failure.body.trim();
                Err(if detail.is_empty() {
                    failure.to_string()
                } else {
                    detail.to_owned()
                })
            }
        }
    }

    /// Before the app ends: waits a moment for a renewal that is still running.
    pub async fn settle(&self) {
        let _ = tokio::time::timeout(LAST_RENEWAL, self.renewing.lock()).await;
    }

    /// Uses the settings again after the user changed them. Another kind of device brings its own
    /// saved sign-in.
    pub async fn apply_settings(self: &Arc<Self>, before: &Config) {
        let settings = self.config.get();
        let endpoints = |config: &Config| {
            let crunchyroll = config.crunchyroll.clone();
            (
                crunchyroll.stream_endpoint,
                crunchyroll.stream_endpoint_secondary,
            )
        };
        if endpoints(before) == endpoints(&settings) {
            return;
        }
        {
            let mut attempts = self.renewing.lock().await;
            *attempts = Attempts::default();
            let mut state = self.state.write().unwrap();
            state.clients = Clients::from_settings(&settings.crunchyroll);
            if token_path(before) != token_path(&settings) {
                state.sign_out();
                state.token = read_token(&settings);
            }
        }
        self.start().await;
    }

    /// Loads the profiles and the subscription of the user.
    pub async fn load_profiles(&self) {
        let Some(token) = self.state.read().unwrap().token.clone() else {
            return;
        };
        let profiles = self.fetch_profiles(&token.access_token).await;
        let selected = match profiles.iter().find(|profile| profile.is_selected) {
            Some(selected) => Some(selected.clone()),
            // Not every account and country has profiles.
            None => {
                self.fetch("/accounts/v1/me/profile", &token.access_token)
                    .await
            }
        };
        let Some(selected) = selected.filter(|profile| !profile.username.is_empty()) else {
            return;
        };
        let premium = self.fetch_premium(&token).await;
        {
            let mut state = self.state.write().unwrap();
            state.profile = Some(selected.clone());
            state.profiles = profiles;
            // Without an answer, what was known stays, and is asked for again soon.
            if premium.is_some() {
                state.premium = premium;
                state.profile_loaded = Some(Instant::now());
            }
        }
        self.follow_profile_languages(&selected);
    }

    async fn fetch_profiles(&self, access_token: &str) -> Vec<Profile> {
        #[derive(Default, Deserialize)]
        #[serde(default)]
        struct Answer {
            profiles: Vec<Profile>,
        }
        let answer: Option<Answer> = self
            .fetch("/accounts/v1/me/multiprofile", access_token)
            .await;
        answer.unwrap_or_default().profiles
    }

    /// Missing if Crunchyroll did not say.
    async fn fetch_premium(&self, token: &Token) -> Option<bool> {
        #[derive(Default, Deserialize)]
        #[serde(default)]
        struct Subscription {
            subscription_products: Vec<Value>,
            third_party_subscription_products: Vec<Value>,
            nonrecurring_subscription_products: Vec<Value>,
            funimation_subscriptions: Vec<Value>,
        }
        let path = format!("/subs/v3/subscriptions/{}", token.account_id);
        let found = match self.ask(&path, &token.access_token).await {
            Ok(found) => found,
            // An account that never had a subscription.
            Err(failure) if failure.status == Some(StatusCode::NOT_FOUND) => {
                Subscription::default()
            }
            Err(failure) => {
                tracing::warn!("Crunchyroll did not say whether this is Premium: {failure}");
                return None;
            }
        };
        let products = [
            found.subscription_products,
            found.third_party_subscription_products,
            found.nonrecurring_subscription_products,
            found.funimation_subscriptions,
        ];
        Some(products.iter().any(|products| !products.is_empty()))
    }

    async fn fetch<T: DeserializeOwned>(&self, path: &str, token: &str) -> Option<T> {
        let answer = self.ask(path, token).await;
        answer
            .map_err(|failure| tracing::warn!("Crunchyroll did not answer {path}: {failure}"))
            .ok()
    }

    async fn ask<T: DeserializeOwned>(&self, path: &str, token: &str) -> Result<T, Failure> {
        let request = self.http.get(&address(API, path)).bearer_auth(token);
        let reply = self.http.load(request).await?;
        json::from_slice(reply.text.as_bytes()).map_err(|error| Failure::new(error.to_string()))
    }

    fn follow_profile_languages(&self, profile: &Profile) {
        let mut candidate = (*self.config.get()).clone();
        if !use_profile_languages(&mut candidate, profile) {
            return;
        }
        let saved = self.config.update(|config| {
            use_profile_languages(config, profile);
            Ok(())
        });
        match saved {
            Ok(_) => tracing::info!("The default languages now follow the Crunchyroll profile"),
            Err(error) => tracing::warn!("The profile languages were not saved: {error:?}"),
        }
    }

    fn keep(&self, token: Token) {
        save_token(&self.config.get(), &token);
        let mut state = self.state.write().unwrap();
        state.token = Some(token);
        state.error = None;
    }

    fn forget(&self) {
        let path = token_path(&self.config.get());
        if let Err(error) = std::fs::remove_file(&path) {
            if error.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!("{} could not be removed: {error}", path.display());
            }
        }
        self.state.write().unwrap().sign_out();
    }
}

/// Runs work whose result must not get lost. Crunchyroll replaces the saved sign-in with its
/// answer, so if a closed page or a stopped download took the work with it, the user would have to
/// sign in again.
async fn to_the_end<T: Send + 'static>(work: impl Future<Output = T> + Send + 'static) -> T {
    let result = tokio::spawn(work).await;
    result.expect("the work does not panic")
}

/// Makes the languages of the profile the default ones. True if that changes anything.
///
/// The defaults follow only when the profile changes, so a choice the user makes later stays. The
/// language lists also follow while they still hold every language, because then nobody chose them.
fn use_profile_languages(config: &mut Config, profile: &Profile) -> bool {
    let key = [&profile.profile_id, &profile.username]
        .into_iter()
        .find(|key| !key.is_empty());
    let Some(key) = key.filter(|_| config.download.sync_defaults_from_profile) else {
        return false;
    };
    let before = config.clone();
    let usual = Config::default().download;
    let is_new = config.crunchyroll.last_synced_profile_id != *key;
    let is_untouched = |list: &[String], usual: &[String]| {
        list.len() == usual.len() && usual.iter().all(|language| list.contains(language))
    };
    let download = &mut config.download;
    let audio = profile.preferred_content_audio_language.trim();
    if !audio.is_empty() {
        if is_new {
            download.default_audio = audio.to_owned();
        }
        if is_new || is_untouched(&download.dub_languages, &usual.dub_languages) {
            download.dub_languages = vec![audio.to_owned()];
        }
    }
    let subtitles = profile.preferred_content_subtitle_language.trim();
    if !subtitles.is_empty() {
        if is_new {
            download.default_sub = subtitles.to_owned();
        }
        if is_new || is_untouched(&download.soft_subs, &usual.soft_subs) {
            download.soft_subs = vec![subtitles.to_owned()];
        }
        if is_new || is_untouched(&download.subtitle_languages, &usual.subtitle_languages) {
            download.subtitle_languages = vec![subtitles.to_owned()];
        }
    }
    config.crunchyroll.last_synced_profile_id = key.clone();
    *config != before
}

/// Each kind of device has a sign-in file of its own, because their sessions do not mix.
fn token_path(config: &Config) -> PathBuf {
    let endpoint = config.crunchyroll.stream_endpoint.endpoint.as_str();
    let kind = match endpoint.split('/').next() {
        Some("tv" | "") => "_tv",
        Some("android") => "_android",
        Some("console") => "_console",
        Some("---") => "_guest",
        _ => "",
    };
    config
        .token_file
        .replace(".json", &format!("{kind}.json"))
        .into()
}

fn read_token(config: &Config) -> Option<Token> {
    let path = token_path(config);
    let content = std::fs::read(&path).ok()?;
    match json::from_slice::<Token>(&content) {
        // A visitor's token may have been saved here. It holds no account.
        Ok(token) => {
            Some(token).filter(|t| !t.account_id.is_empty() && !t.refresh_token.is_empty())
        }
        Err(error) => {
            tracing::warn!(
                "The sign-in file {} cannot be read: {error}",
                path.display()
            );
            None
        }
    }
}

fn save_token(config: &Config, token: &Token) {
    let path = token_path(config);
    let saved = serde_json::to_vec_pretty(token)
        .map_err(std::io::Error::from)
        .and_then(|content| files::write_private(&path, &content));
    if let Err(error) = saved {
        tracing::error!(
            "The sign-in could not be saved to {}: {error}",
            path.display()
        );
    }
}

/// Reads the time a token ends. A time that makes no sense counts as past.
fn time_or_past<'de, D: Deserializer<'de>>(source: D) -> Result<DateTime<Local>, D::Error> {
    let text = Option::<String>::deserialize(source)?.unwrap_or_default();
    let time = DateTime::parse_from_rfc3339(&text).unwrap_or(DateTime::UNIX_EPOCH.into());
    Ok(time.into())
}

#[cfg(test)]
mod tests;
