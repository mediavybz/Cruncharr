//! Offers a language as the default once the user keeps choosing it.

use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::app::{use_app, App};
use crate::browser::run;
use crate::{http, languages, settings};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Suggestion {
    pub is_enabled: bool,
    offered: Option<Offer>,
    /// The same offer is made only once while the page is open.
    made: Option<Offer>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
struct Offer {
    /// `dub` or `sub`.
    category: String,
    locale: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Preferences {
    enabled: bool,
    suggestion: Option<Offer>,
}

pub async fn load(mut app: App) {
    if let Ok(preferences) = http::get::<Preferences>("/api/v1/language-prefs").await {
        app.suggestion.write().is_enabled = preferences.enabled;
    }
}

/// Asked after a download was added.
pub async fn check(mut app: App) {
    if !app.suggestion.peek().is_enabled {
        return;
    }
    let Ok(preferences) = http::get::<Preferences>("/api/v1/language-prefs").await else {
        return;
    };
    let is_new =
        preferences.suggestion.is_some() && app.suggestion.peek().made != preferences.suggestion;
    if is_new {
        let mut suggestion = app.suggestion.write();
        suggestion.offered = preferences.suggestion.clone();
        suggestion.made = preferences.suggestion;
    }
}

pub async fn enable(mut app: App, is_enabled: bool) {
    app.suggestion.write().is_enabled = is_enabled;
    match http::post(
        "/api/v1/language-prefs/enabled",
        json!({"enabled": is_enabled}),
    )
    .await
    {
        Ok(_) if is_enabled => app.succeed("Adaptive language defaults on"),
        Ok(_) => app.succeed("Adaptive language defaults off"),
        Err(failure) => {
            app.suggestion.write().is_enabled = !is_enabled;
            app.fail_because("Failed to update setting", failure);
        }
    }
}

pub async fn forget_choices(app: App) {
    match http::act("/api/v1/language-prefs/reset").await {
        Ok(_) => app.succeed("Learned languages reset"),
        Err(failure) => app.fail_because("Reset failed", failure),
    }
}

async fn answer(app: App, offer: Offer, action: &'static str) {
    let choice: Value = json!({"category": offer.category, "locale": offer.locale});
    let sent = http::post(&format!("/api/v1/language-prefs/{action}"), choice).await;
    match sent {
        Ok(_) if action == "accept" => {
            settings::load(app).await;
            let kind = kind(&offer);
            app.succeed(format!(
                "{} is now your default {kind}",
                languages::name(&offer.locale)
            ));
        }
        Ok(_) => {}
        Err(failure) => app.fail_because("The answer was not saved", failure),
    }
}

fn kind(offer: &Offer) -> &'static str {
    if offer.category == "sub" {
        "subtitle"
    } else {
        "audio"
    }
}

#[component]
pub fn SuggestionCard() -> Element {
    let mut app = use_app();
    let Some(offer) = app.suggestion.read().offered.clone() else {
        return rsx! {};
    };
    let kind = kind(&offer);
    let name = languages::name(&offer.locale).to_owned();
    let button = |text: &'static str, class: &'static str, action: &'static str| {
        let offer = offer.clone();
        rsx! {
            button {
                class: "header-btn {class}",
                onclick: move |_| {
                    app.suggestion.write().offered = None;
                    run(answer(app, offer.clone(), action));
                },
                "{text}"
            }
        }
    };
    rsx! {
        div { class: "prompt-card",
            div {
                "You keep choosing "
                strong { "{name}" }
                " {kind}. Make it your default {kind} language?"
            }
            div { class: "button-row",
                {button("Yes, set default", "primary", "accept")}
                {button("Not now", "", "dismiss")}
                {button("Don't ask again", "", "decline")}
            }
        }
    }
}
