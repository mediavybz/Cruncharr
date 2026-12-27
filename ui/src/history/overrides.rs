//! The dialog for the settings of one show or season.

use dioxus::prelude::*;
use serde_json::json;

use super::load;
use super::shows::{Overrides, Season, Show};
use crate::app::{use_app, App};
use crate::browser::run;
use crate::dialogs::{Dialog, Frame};
use crate::http;
use crate::settings::VIDEO_QUALITIES;
use crate::widgets::LanguageList;

/// What the settings are for, and what they are now.
#[derive(Debug, Clone, PartialEq)]
pub struct OverridesOf {
    kind: &'static str,
    path: String,
    overrides: Overrides,
}

pub fn open_for_show(mut app: App, show: &Show) {
    let path = format!("/api/v1/history/series/{}/settings", http::part(&show.id));
    let of = OverridesOf {
        kind: "Series",
        path,
        overrides: show.overrides.clone(),
    };
    app.dialog.set(Some(Dialog::Overrides(of)));
}

pub fn open_for_season(mut app: App, season: &Season) {
    let path = format!("/api/v1/history/season/{}/settings", http::part(&season.id));
    let of = OverridesOf {
        kind: "Season",
        path,
        overrides: season.overrides.clone(),
    };
    app.dialog.set(Some(Dialog::Overrides(of)));
}

async fn save(app: App, of: OverridesOf, chosen: Overrides) {
    match http::post(&of.path, json!(chosen)).await {
        Ok(_) => {
            app.succeed(format!("{} settings saved", of.kind));
            app.close_dialog();
            load(app, "").await;
        }
        Err(failure) => app.fail_because("Failed to save settings", failure),
    }
}

#[component]
pub fn OverridesDialog(of: OverridesOf) -> Element {
    let app = use_app();
    let mut chosen = use_signal(|| of.overrides.clone());
    let title = format!("{} Settings Override", of.kind);
    let footer = rsx! {
        button { class: "header-btn", onclick: move |_| app.close_dialog(), "Cancel" }
        button {
            class: "header-btn primary",
            onclick: move |_| run(save(app, of.clone(), chosen.peek().clone())),
            "Save"
        }
    };
    let shown = chosen.read();
    rsx! {
        Frame { title, footer,
            div { class: "form-group",
                label { class: "form-label", r#for: "override-quality", "Video Quality" }
                select {
                    class: "form-select",
                    id: "override-quality",
                    onchange: move |event| chosen.write().video_quality = event.value(),
                    option { value: "", selected: shown.video_quality.is_empty(), "Inherit default" }
                    for (value, name) in VIDEO_QUALITIES.iter().copied() {
                        option { value, selected: value == shown.video_quality, "{name}" }
                    }
                }
            }
            div { class: "form-group",
                label { class: "form-label", r#for: "override-dubs", "Dub Languages" }
                LanguageList {
                    label: "Dub Languages",
                    id: "override-dubs",
                    chosen: shown.dubs.clone(),
                    onchange: move |dubs| chosen.write().dubs = dubs,
                }
            }
            div { class: "form-group",
                label { class: "form-label", r#for: "override-subs", "Subtitle Languages" }
                LanguageList {
                    label: "Subtitle Languages",
                    id: "override-subs",
                    chosen: shown.subs.clone(),
                    onchange: move |subs| chosen.write().subs = subs,
                }
            }
            div { class: "hint",
                "Empty language lists inherit defaults. Hold Ctrl or Command to select multiple \
                 languages."
            }
        }
    }
}
