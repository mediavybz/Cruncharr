//! Looks for a newer release of this app, if the user asked to be told about them.

use std::sync::{Arc, RwLock};
use std::time::Duration;

use serde::Deserialize;

use crate::config::ConfigStore;
use crate::notifications::Notifier;

pub const CURRENT_VERSION: &str = env!("CRUNCHARR_VERSION");
const LATEST_RELEASE: &str = "https://api.github.com/repos/mediavybz/Cruncharr/releases/latest";
const BETWEEN_CHECKS: Duration = Duration::from_secs(6 * 60 * 60);

#[derive(Default)]
pub struct Updates {
    latest: RwLock<Option<String>>,
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
}

impl Updates {
    pub fn latest(&self) -> Option<String> {
        self.latest.read().unwrap().clone()
    }

    pub fn is_available(&self) -> bool {
        self.latest()
            .is_some_and(|latest| is_newer(&latest, CURRENT_VERSION))
    }

    pub async fn keep_checking(&self, config: Arc<ConfigStore>, notifier: Arc<Notifier>) {
        let client = reqwest::Client::new();
        let mut changes = config.subscribe();
        loop {
            // Waits here for as long as the setting is off.
            let wanted = changes.wait_for(|config| config.notifications.notify_update_available);
            if wanted.await.is_err() {
                return;
            }
            match latest_release(&client).await {
                Ok(latest) => {
                    *self.latest.write().unwrap() = Some(latest.clone());
                    if self.is_available() {
                        tracing::info!("Update available: {latest} (current: {CURRENT_VERSION})");
                        let latest = latest.trim_start_matches('v');
                        notifier.update_available(CURRENT_VERSION, latest).await;
                    }
                }
                Err(error) => tracing::warn!("Update check failed: {error}"),
            }
            tokio::time::sleep(BETWEEN_CHECKS).await;
        }
    }
}

async fn latest_release(client: &reqwest::Client) -> reqwest::Result<String> {
    let request = client
        .get(LATEST_RELEASE)
        .header("user-agent", "Cruncharr-UpdateChecker/1.0")
        .timeout(Duration::from_secs(30));
    let release: Release = request.send().await?.error_for_status()?.json().await?;
    Ok(release.tag_name)
}

/// Compares versions such as `v1.0.89`, `1.0.89-beta` and `1.0.89-beta.2+abc123`. A beta comes
/// before the release of the same number.
fn is_newer(latest: &str, current: &str) -> bool {
    precedence(latest) > precedence(current)
}

fn precedence(version: &str) -> ([u32; 3], bool, u32) {
    let version = version.trim_start_matches(['v', 'V']);
    let version = version
        .split_once('+')
        .map_or(version, |(version, _build)| version);
    let (numbers, beta) = match version.split_once('-') {
        Some((numbers, beta)) => (numbers, Some(beta)),
        None => (version, None),
    };
    let mut parts = numbers.split('.').map(|part| part.parse().unwrap_or(0));
    let numbers = std::array::from_fn(|_| parts.next().unwrap_or(0));
    let beta_number = beta
        .and_then(|beta| {
            beta.split(|c: char| !c.is_ascii_digit())
                .find(|part| !part.is_empty())
        })
        .and_then(|number| number.parse().ok());
    (numbers, beta.is_none(), beta_number.unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use super::is_newer;

    #[test]
    fn versions_are_compared_by_number_and_a_beta_precedes_its_release() {
        for (latest, current) in [
            ("v1.0.89", "1.0.88"),
            ("1.0.89", "1.0.89-beta+d6f48c9"),
            ("1.0.10", "1.0.9"),
            ("2.0.0-beta.2", "2.0.0-beta.1"),
            ("2.0.0-beta", "1.9.9"),
        ] {
            assert!(is_newer(latest, current), "{latest} after {current}");
            assert!(!is_newer(current, latest), "{current} after {latest}");
        }
        assert!(!is_newer("v1.0.89", "1.0.89+abc123"));
    }
}
