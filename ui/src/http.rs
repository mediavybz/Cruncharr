//! Requests to the server.

use std::fmt;
use std::future::Future;

use futures_util::future::{select, Either};
use gloo_net::http::{Method, RequestBuilder, Response};
use serde::de::DeserializeOwned;
use serde_json::Value;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::Blob;

use crate::browser;

const KEY: &str = "cruncharrApiKey";

/// Why a request did not work.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Failure {
    /// 0 if there was no answer.
    pub status: u16,
    /// What the server sent with it.
    pub body: Value,
}

impl fmt::Display for Failure {
    fn fmt(&self, text: &mut fmt::Formatter) -> fmt::Result {
        let given = ["detail", "message", "error"].iter().find_map(|name| {
            let reason = self.body.get(name)?.as_str()?;
            (!reason.is_empty()).then_some(reason)
        });
        match given {
            Some(reason) => text.write_str(reason),
            None if self.status == 0 => text.write_str("Cruncharr cannot be reached"),
            None => write!(text, "HTTP {}", self.status),
        }
    }
}

/// The key this browser uses if the server asks for one.
pub fn api_key() -> Option<String> {
    browser::remembered(KEY).filter(|key| !key.is_empty())
}

/// One part of an address.
pub fn part(text: &str) -> String {
    urlencoding::encode(text).into_owned()
}

pub async fn get<T: DeserializeOwned>(path: &str) -> Result<T, Failure> {
    read(path, send(Method::GET, path, None).await?).await
}

/// Gives up after a while, so the page can try again.
pub async fn get_within<T: DeserializeOwned>(path: &str, milliseconds: u32) -> Result<T, Failure> {
    let (answer, limit) = (get(path), browser::pause(milliseconds));
    match select(Box::pin(answer), Box::pin(limit)).await {
        Either::Left((answer, _)) => answer,
        Either::Right(_) => Err(Failure::default()),
    }
}

pub fn post(path: &str, body: Value) -> impl Future<Output = Result<Value, Failure>> + '_ {
    change(Method::POST, path, Some(body))
}

/// A request that says everything with its address.
pub fn act(path: &str) -> impl Future<Output = Result<Value, Failure>> + '_ {
    change(Method::POST, path, None)
}

pub fn put(path: &str, body: Value) -> impl Future<Output = Result<Value, Failure>> + '_ {
    change(Method::PUT, path, Some(body))
}

pub fn delete(path: &str) -> impl Future<Output = Result<Value, Failure>> + '_ {
    change(Method::DELETE, path, None)
}

/// The answer as it came, for files.
pub async fn fetch(path: &str) -> Result<Response, Failure> {
    send(Method::GET, path, None).await
}

/// Leaves the content with the browser, so that it may be larger than the memory of the page.
pub async fn blob(answer: Response) -> Result<Blob, JsValue> {
    let content = web_sys::Response::from(answer).blob()?;
    JsFuture::from(content).await.map(JsCast::unchecked_into)
}

async fn change(method: Method, path: &str, body: Option<Value>) -> Result<Value, Failure> {
    let answer = send(method, path, body).await?;
    // Some answers are empty.
    Ok(answer.json().await.unwrap_or_default())
}

async fn read<T: DeserializeOwned>(path: &str, answer: Response) -> Result<T, Failure> {
    let status = answer.status();
    answer.json().await.map_err(|error| Failure {
        status,
        body: serde_json::json!({"message": format!("{path} sent something unexpected: {error}")}),
    })
}

async fn send(method: Method, path: &str, body: Option<Value>) -> Result<Response, Failure> {
    let mut request = RequestBuilder::new(path).method(method);
    if let Some(key) = api_key() {
        request = request.header("X-Api-Key", &key);
    }
    let request = match &body {
        Some(body) => request.json(body),
        None => request.build(),
    };
    let sent = request.map_err(|_| Failure::default())?.send().await;
    let answer = sent.map_err(|_| Failure::default())?;
    if answer.ok() {
        return Ok(answer);
    }
    // A sign-in that Crunchyroll refuses is a 401 as well, but does not ask for this key.
    let wanted = answer.headers().get("WWW-Authenticate").unwrap_or_default();
    if answer.status() == 401 && wanted.eq_ignore_ascii_case("ApiKey") {
        ask_for_key();
    }
    Err(Failure {
        status: answer.status(),
        body: answer.json().await.unwrap_or_default(),
    })
}

fn ask_for_key() {
    let given = browser::prompt("This Cruncharr server requires an API key. Enter it:");
    if given.is_some_and(|key| !key.is_empty() && browser::remember(KEY, &key)) {
        let _ = browser::window().location().reload();
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_failure_names_the_reason_the_server_gave() {
        let failure = |status, body| Failure { status, body }.to_string();
        assert_eq!(
            failure(409, json!({"message": "Already running", "error": "x"})),
            "Already running"
        );
        assert_eq!(
            failure(500, json!({"message": "", "error": "Sonarr is down"})),
            "Sonarr is down"
        );
        assert_eq!(failure(502, Value::Null), "HTTP 502");
        assert_eq!(failure(0, Value::Null), "Cruncharr cannot be reached");
    }
}
