//! Signing in the way a TV does: Crunchyroll gives a code, and the user confirms it on the website.
//! This app never sees the password.

use std::time::Duration;

use reqwest::header::{AUTHORIZATION, USER_AGENT};
use reqwest::StatusCode;
use serde::Deserialize;
use serde_json::{json, Value};

use super::clients::{Clients, DeviceClient};
use super::login::{self, is_retired, SignedIn};
use super::{address, API};
use crate::http::{send, Failure, Http, Reply};

/// Crunchyroll allows more, but nobody types that fast.
const BETWEEN_QUESTIONS: Duration = Duration::from_secs(if cfg!(test) { 0 } else { 2 });

/// A code that waits for the user.
pub struct DeviceCode {
    /// What the user types on the website.
    pub code: String,
    pub lasts: Duration,
    pub between_questions: Duration,
    secret: String,
    device_id: String,
    client: DeviceClient,
}

#[derive(Deserialize)]
struct Answer {
    user_code: String,
    device_code: String,
    /// In milliseconds.
    #[serde(default)]
    interval: u64,
    /// In seconds.
    expires_in: u64,
}

/// Asks for a new code. `clients` is brought up to date if Crunchyroll retired the TV app.
pub async fn request(http: &Http, clients: &mut Clients) -> Result<DeviceCode, Failure> {
    let device_id = login::new_id();
    let ask = async |client: &DeviceClient| {
        let details = json!({
            "device_id": device_id,
            "device_type": client.device_type,
            "device_name": client.device_name,
        });
        post(http, client, "/auth/v1/device/code", &details).await
    };
    let mut client = clients.tv();
    let mut reply = ask(&client).await;
    if reply.as_ref().is_err_and(is_retired) {
        clients.update(http).await;
        client = clients.tv();
        reply = ask(&client).await;
    }
    let answer: Answer = read(&reply?)?;
    Ok(DeviceCode {
        code: answer.user_code,
        lasts: Duration::from_secs(answer.expires_in),
        between_questions: Duration::from_millis(answer.interval).max(BETWEEN_QUESTIONS),
        secret: answer.device_code,
        device_id,
        client,
    })
}

impl DeviceCode {
    /// The sign-in, once the user has confirmed the code. Crunchyroll hands it out only once.
    pub async fn redeem(&self, http: &Http) -> Result<Option<SignedIn>, Failure> {
        let details = json!({
            "device_code": self.secret,
            "device_id": self.device_id,
            "device_type": self.client.device_type,
            "device_name": self.client.device_name,
        });
        let reply = post(http, &self.client, "/auth/v1/device/token", &details).await?;
        if reply.status == StatusCode::NO_CONTENT || reply.text.trim().is_empty() {
            return Ok(None);
        }
        Ok(Some(SignedIn {
            grant: read(&reply)?,
            device_id: self.device_id.clone(),
            client: self.client.clone(),
        }))
    }
}

async fn post(
    http: &Http,
    client: &DeviceClient,
    path: &str,
    details: &Value,
) -> Result<Reply, Failure> {
    let request = http
        .client()
        .post(address(API, path))
        .header(AUTHORIZATION, &client.authorization)
        .header(USER_AGENT, &client.user_agent)
        .json(details);
    send(request).await
}

fn read<T: serde::de::DeserializeOwned>(reply: &Reply) -> Result<T, Failure> {
    serde_json::from_str(&reply.text)
        .map_err(|error| Failure::new(format!("the answer could not be read: {error}")))
}
