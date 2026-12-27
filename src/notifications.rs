//! Tells the user's webhook what happened, and starts their own program when the queue is done.

use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use serde_json::{json, Value};
use tokio::sync::Mutex;

use crate::config::{ConfigStore, Notifications};
use crate::webhook::{checked_address, WebhookSender};

pub struct Notifier {
    config: Arc<ConfigStore>,
    webhooks: WebhookSender,
    /// Sign-in is checked often, so an expired one is reported once until it works again.
    login_expired_sent: Mutex<bool>,
    update_sent: Mutex<String>,
}

impl Notifier {
    pub fn new(config: Arc<ConfigStore>, webhooks: WebhookSender) -> Self {
        Self {
            config,
            webhooks,
            login_expired_sent: Mutex::default(),
            update_sent: Mutex::default(),
        }
    }

    pub async fn download_finished(&self, episode: Value, output_path: &str) {
        let payload = json!({
            "event_type": "download_complete",
            "success": true,
            "episode": episode,
            "output_path": output_path,
        });
        self.send(|settings| settings.notify_download_finished, payload)
            .await;
    }

    pub async fn download_failed(&self, episode: Value, error: &str) {
        let payload = json!({
            "event_type": "download_error",
            "success": false,
            "error": error,
            "episode": episode,
        });
        self.send(|settings| settings.notify_download_failed, payload)
            .await;
    }

    pub async fn queue_finished(&self) {
        self.run_program().await;
        let payload = json!({
            "event_type": "queue_complete",
            "message": "All downloads completed",
        });
        self.send(|settings| settings.notify_queue_finished, payload)
            .await;
    }

    pub async fn episode_released(&self, series: &str, episode: &str, episode_id: &str) {
        let payload = json!({
            "event_type": "tracked_series_episode_released",
            "title": "Tracked series episode released",
            "message": format!("A new episode is available for {series}: {episode}."),
            "series_title": series,
            "episode_title": episode,
            "episode_id": episode_id,
        });
        self.send(|settings| settings.notify_tracked_series_released, payload)
            .await;
    }

    pub async fn login_expired(&self, username: &str) {
        let mut sent = self.login_expired_sent.lock().await;
        if *sent {
            return;
        }
        let payload = json!({
            "event_type": "login_expired",
            "title": "Crunchyroll login expired",
            "message": "The saved Crunchyroll session could not be refreshed. Please log in again.",
            "username": username,
        });
        *sent = self
            .send(|settings| settings.notify_login_expired, payload)
            .await;
    }

    /// Reported only to those who heard that it had expired.
    pub async fn login_works(&self) {
        let was_expired = std::mem::take(&mut *self.login_expired_sent.lock().await);
        if !was_expired {
            return;
        }
        let payload = json!({
            "event_type": "login_restored",
            "title": "Crunchyroll login works again",
            "message": "The Crunchyroll session was refreshed. Downloads can continue.",
        });
        self.send(|settings| settings.notify_login_expired, payload)
            .await;
    }

    pub async fn update_available(&self, current: &str, latest: &str) {
        let mut sent = self.update_sent.lock().await;
        if *sent == latest {
            return;
        }
        let payload = json!({
            "event_type": "update_available",
            "title": "Update available",
            "message": format!("Version {latest} is available. Current version: {current}."),
            "current_version": current,
            "latest_version": latest,
        });
        if self
            .send(|settings| settings.notify_update_available, payload)
            .await
        {
            *sent = latest.to_owned();
        }
    }

    /// Sends the payload if webhooks and this kind of event are turned on. True if it arrived.
    async fn send(&self, is_wanted: fn(&Notifications) -> bool, mut payload: Value) -> bool {
        let config = self.config.get();
        let settings = &config.notifications;
        let address = settings.webhook_url.as_deref().unwrap_or_default();
        if !settings.webhook_enabled || address.is_empty() || !is_wanted(settings) {
            return false;
        }
        payload["timestamp"] = json!(Utc::now());
        let event = payload["event_type"].clone();
        let sent = async {
            let address = checked_address(address).await?;
            let status = self
                .webhooks
                .send(settings, address, &payload, true)
                .await?;
            if status.is_success() {
                Ok(())
            } else {
                Err(format!("the server answered {status}"))
            }
        };
        match sent.await {
            Ok(()) => {
                tracing::info!("Sent the {event} webhook");
                true
            }
            Err(error) => {
                tracing::error!("Failed to send the {event} webhook: {error}");
                false
            }
        }
    }

    async fn run_program(&self) {
        let config = self.config.get();
        let settings = &config.notifications;
        let program = settings
            .download_finished_execute_path
            .as_deref()
            .unwrap_or_default();
        if !settings.download_finished_execute || program.trim().is_empty() {
            return;
        }
        let started = tokio::process::Command::new(program)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        match started {
            Ok(mut running) => {
                tracing::info!("Started {program}");
                // A program that takes longer keeps running, but nothing waits for it.
                let _ = tokio::time::timeout(Duration::from_secs(30), running.wait()).await;
            }
            Err(error) => tracing::error!("Failed to start {program}: {error}"),
        }
    }
}
