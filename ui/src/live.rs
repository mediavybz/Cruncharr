//! Keeps the page up to date while it is open.

use dioxus::prelude::*;
use futures_util::StreamExt;
use gloo_net::eventsource::futures::EventSource;
use serde::Deserialize;

use crate::app::{App, Page};
use crate::browser::{is_hidden, pause, run};
use crate::dates::now;
use crate::downloads::{self, Item};
use crate::{account, history, http, library};

const FIRST_WAIT: u32 = 6_000;
const LONGEST_WAIT: u32 = 60_000;
const WARN_EVERY: f64 = 60_000.0;

#[derive(Deserialize)]
struct Update {
    #[serde(default)]
    items: Vec<Item>,
}

/// The server sends the queue whenever it changes. Waits longer after each failure in a row, and
/// asks for the queue once in between, so an open page is never far behind.
pub async fn follow_queue(app: App) {
    let mut wait = FIRST_WAIT;
    loop {
        // An event stream cannot send headers, so here the key is part of the address.
        let key = http::api_key().map(|key| format!("?apiKey={}", http::part(&key)));
        let address = format!("/api/v1/queue/sse{}", key.unwrap_or_default());
        if let Ok(mut source) = EventSource::new(&address) {
            if let Ok(mut updates) = source.subscribe("message") {
                while let Some(Ok((_, update))) = updates.next().await {
                    let text = update.data().as_string().unwrap_or_default();
                    if let Ok(update) = serde_json::from_str::<Update>(&text) {
                        downloads::show(app, update.items);
                        run(downloads::load_totals(app));
                        wait = FIRST_WAIT;
                    }
                }
            }
        }
        pause(wait).await;
        wait = (wait * 2).min(LONGEST_WAIT);
        downloads::load(app).await;
    }
}

/// What has no events of its own is asked for again and again.
pub async fn keep_up(app: App) {
    let mut warned_at = 0.0;
    account::load(app).await;
    for second in (5_u64..).step_by(5) {
        pause(5_000).await;
        if second % 30 == 0 {
            account::load(app).await;
            let is_waiting = app.queue.peek().iter().flatten().any(Item::needs_premium);
            if is_waiting && !app.account.peek().can_download() && now() - warned_at > WARN_EVERY {
                warned_at = now();
                app.warn("Log in to a Crunchyroll Premium account to download queued episodes.");
            }
        }
        if is_hidden() {
            continue;
        }
        let page = *app.page.peek();
        if page == Page::History {
            history::poll(app).await;
        }
        let has_badges = matches!(
            page,
            Page::Browse | Page::Seasonal | Page::AddDownload | Page::History
        );
        if second % 60 == 0 && has_badges {
            library::load(app).await;
        }
    }
}
