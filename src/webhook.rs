//! Sends webhooks, and only to public addresses. A webhook address can come from anyone who can
//! change settings, so it must not become a way to reach the local network.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;

use chrono::{SecondsFormat, Utc};
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::{redirect, Method, StatusCode};
use serde_json::Value;
use url::{Host, Url};

use crate::config::Notifications;

const PRIVATE_ADDRESS: &str = "Private, loopback, or link-local IP addresses are not allowed";

#[derive(Clone)]
pub struct WebhookSender {
    client: reqwest::Client,
}

impl WebhookSender {
    pub fn new() -> reqwest::Result<Self> {
        // The addresses are checked again when connecting, so a name cannot point somewhere
        // public while it is checked and somewhere private when it is used.
        let client = reqwest::Client::builder()
            .redirect(redirect::Policy::none())
            .no_proxy()
            .dns_resolver(std::sync::Arc::new(PublicOnly))
            .timeout(Duration::from_secs(30))
            .build()?;
        Ok(Self { client })
    }

    /// Sends a payload the way the settings describe. Headers often hold a token, so they are
    /// only added when `with_headers` says the address is the saved one.
    pub async fn send(
        &self,
        settings: &Notifications,
        address: Url,
        payload: &Value,
        with_headers: bool,
    ) -> Result<StatusCode, String> {
        let method = Method::from_bytes(settings.webhook_method.to_ascii_uppercase().as_bytes())
            .map_err(|_| "Invalid webhook method".to_owned())?;
        let json = payload.to_string();
        let body = match settings.webhook_body_template.as_str() {
            "" => json,
            template => {
                let now = Utc::now().to_rfc3339_opts(SecondsFormat::Micros, true);
                template
                    .replace("{{payload}}", &json)
                    .replace("{{timestamp}}", &now)
            }
        };
        let content_type = format!("{}; charset=utf-8", settings.webhook_content_type);
        let mut request = self
            .client
            .request(method, address)
            .header("content-type", content_type)
            .body(body);
        if with_headers {
            for (name, value) in &settings.webhook_headers {
                if !name.is_empty() && !value.is_empty() {
                    request = request.header(name, value);
                }
            }
        }
        let response = request.send().await.map_err(|e| with_causes(&e))?;
        Ok(response.status())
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

/// Checks an address before use, with a reason the user can act on.
pub async fn checked_address(address: &str) -> Result<Url, String> {
    let url = Url::parse(address.trim()).map_err(|_| "Invalid URL format".to_owned())?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err("Only HTTP and HTTPS URLs are allowed".into());
    }
    let public = |address: IpAddr| {
        if is_public(address) {
            Ok(())
        } else {
            Err(PRIVATE_ADDRESS.to_owned())
        }
    };
    match url.host() {
        Some(Host::Ipv4(address)) => public(address.into())?,
        Some(Host::Ipv6(address)) => public(address.into())?,
        Some(Host::Domain(name))
            if name.trim_end_matches('.').eq_ignore_ascii_case("localhost") =>
        {
            return Err("Localhost URLs are not allowed".into());
        }
        Some(Host::Domain(name)) => {
            let found = tokio::net::lookup_host((name, 0)).await;
            for address in found.map_err(|_| "Unable to resolve hostname".to_owned())? {
                public(address.ip())?;
            }
        }
        None => return Err("Invalid URL format".into()),
    }
    Ok(url)
}

struct PublicOnly;

impl Resolve for PublicOnly {
    fn resolve(&self, name: Name) -> Resolving {
        Box::pin(async move {
            let found: Vec<SocketAddr> =
                tokio::net::lookup_host((name.as_str(), 0)).await?.collect();
            if found.is_empty() || !found.iter().all(|address| is_public(address.ip())) {
                return Err(PRIVATE_ADDRESS.into());
            }
            Ok(Box::new(found.into_iter()) as Addrs)
        })
    }
}

fn is_public(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(address) => is_public_v4(address),
        IpAddr::V6(address) => match address.to_ipv4_mapped() {
            Some(mapped) => is_public_v4(mapped),
            None => is_public_v6(address),
        },
    }
}

fn is_public_v4(address: Ipv4Addr) -> bool {
    let [a, b, c, _] = address.octets();
    let special = address.is_private()
        || address.is_loopback()
        || address.is_link_local()
        || address.is_documentation()
        || a == 0
        || a >= 224
        || (a == 100 && (64..=127).contains(&b))
        || (a == 192 && b == 0 && c == 0)
        || (a == 192 && b == 88 && c == 99)
        || (a == 198 && (18..=19).contains(&b));
    !special
}

fn is_public_v6(address: Ipv6Addr) -> bool {
    let first = address.segments()[0];
    let special = address.is_loopback()
        || address.is_unspecified()
        || address.is_multicast()
        || address.is_unique_local()
        || address.is_unicast_link_local()
        || (first & 0xffc0) == 0xfec0
        || (first == 0x2001 && address.segments()[1] == 0x0db8);
    !special
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn only_public_web_addresses_are_accepted() {
        for address in [
            "http://224.0.0.1/hook",
            "http://240.0.0.1/hook",
            "http://192.0.2.1/hook",
            "http://198.18.0.1/hook",
            "http://[::]/hook",
            "http://[2001:db8::1]/hook",
            "http://10.0.0.1/",
            "http://192.168.1.4:9000/",
            "http://100.64.0.1/",
            "http://169.254.169.254/",
            "http://[::ffff:10.0.0.1]/",
            "http://[fd00::1]/",
            "http://2130706433/",
            "http://localhost/",
            "ftp://8.8.8.8/",
            "not an address",
            "",
        ] {
            assert!(checked_address(address).await.is_err(), "{address}");
        }
        assert!(checked_address("https://8.8.8.8/hook").await.is_ok());
        assert!(checked_address("https://[2606:4700:4700::1111]/hook")
            .await
            .is_ok());
    }

    #[tokio::test]
    async fn a_name_that_leads_to_a_private_address_is_refused_when_connecting() {
        let sender = WebhookSender::new().unwrap();
        let address = Url::parse("http://localhost:1/hook").unwrap();
        let sent = sender
            .send(&Notifications::default(), address, &Value::Null, false)
            .await;
        assert!(sent.unwrap_err().contains(PRIVATE_ADDRESS));
    }
}
