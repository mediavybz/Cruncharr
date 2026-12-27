//! The shows whose new episodes are added on their own.

use dioxus::prelude::*;
use serde_json::{json, Value};

use super::page::{frame, row, say_what_is_wrong};
use crate::app::{use_app, App};
use crate::browser::{self, run, use_work};
use crate::dates::{self, Form};
use crate::icons::{self, icon};
use crate::schedule::{self, Status, Subscription};
use crate::widgets::{loading, LanguageList, Switch};
use crate::{format, http};

const SHORTEST: u32 = 1;
const LONGEST: u32 = 1440;

/// Puts back what a new installation has. The scheduled shows stay.
pub async fn reset(app: App) {
    save(app, json!({"enabled": true, "intervalMinutes": 15})).await;
}

async fn save(app: App, changes: Value) {
    match http::post("/api/v1/scheduler/settings", changes).await {
        Ok(_) => app.succeed("Scheduler settings saved"),
        Err(failure) => app.fail_because("Scheduler settings were not saved", failure),
    }
    schedule::load(app).await;
}

#[component]
pub fn Scheduler() -> Element {
    let app = use_app();
    use_hook(|| run(schedule::load(app)));
    let schedule = app.schedule.read();
    let status = match schedule.as_ref() {
        None => return loading("Loading scheduler..."),
        Some(Err(reason)) => return rsx! { "{reason}" },
        Some(Ok(status)) => status,
    };
    let shows = format::count(status.subscriptions.len(), "show");
    rsx! {
        {frame("Scheduled New Episodes", "", choices(app, status))}
        {frame("Release Checks", "", checks(status))}
        {frame(
            "Scheduled Shows",
            &shows,
            rsx! {
                div { class: "row-list",
                    for show in status.subscriptions.iter().cloned() {
                        Show { key: "{show.series_id}", show }
                    }
                    if status.subscriptions.is_empty() {
                        div { class: "setting-note", "No shows scheduled yet." }
                    }
                }
            },
        )}
    }
}

fn choices(app: App, status: &Status) -> Element {
    // The server wants the interval with every change.
    let interval = status.interval_minutes;
    let change = move |name: &str, value: Value| {
        let mut changes = json!({"intervalMinutes": interval});
        changes[name] = value;
        run(save(app, changes));
    };
    let switch = |label: &str, name: &'static str, is_on: bool| {
        rsx! {
            Switch {
                label,
                is_label_hidden: true,
                is_on,
                onchange: move |is_on: bool| change(name, json!(is_on)),
            }
        }
    };
    let languages = |label: &str, name: &'static str, chosen: &[String]| {
        rsx! {
            LanguageList {
                label,
                chosen: chosen.to_vec(),
                onchange: move |languages: Vec<String>| change(name, json!(languages)),
            }
        }
    };
    let minutes = rsx! {
        input {
            class: "form-input",
            r#type: "number",
            "aria-label": "Check Every (minutes)",
            min: "{SHORTEST}",
            max: "{LONGEST}",
            initial_value: "{interval}",
            onchange: move |event| {
                match event.value().parse::<u32>() {
                    Ok(minutes) if (SHORTEST..=LONGEST).contains(&minutes) => {
                        change("intervalMinutes", json!(minutes));
                    }
                    _ => say_what_is_wrong(event),
                }
            },
        }
    };
    rsx! {
        p { class: "setting-note",
            "Open a series from Browse, Search or History and choose "
            strong { "Schedule new episodes" }
            ". Only episodes released after you subscribe are added; use "
            strong { "Download missing" }
            " to also queue older episodes that have no file. Series and season language settings \
             apply; existing Sonarr files are skipped."
        }
        {row(
            "Enable Scheduler",
            "Pause or resume checks for all subscriptions.",
            switch("Enable Scheduler", "enabled", status.enabled),
        )}
        {row(
            "Check Every (minutes)",
            "New releases enter the queue at the next check. Default: 15 minutes.",
            minutes,
        )}
        {row(
            "Automatically Add New Shows",
            "When a new series releases its first episode with one of the audio languages below, \
             schedule it with that audio and send it to Sonarr. Only shows that premiere after you \
             turn this on are added.",
            switch("Automatically Add New Shows", "autoAddNewSeries", status.auto_add_new_series),
        )}
        {row(
            "Audio (Dub) for New Shows",
            "The spoken language a new show must premiere in, for example English for English dubs \
             or Japanese for the original audio. Hold Ctrl or Cmd to choose more than one.",
            languages("Audio (Dub) for New Shows", "autoAddLanguages", &status.auto_add_languages),
        )}
        {row(
            "Subtitles for New Shows",
            "Subtitles to download with these shows, for example English with Japanese audio. \
             Leave none selected to use the Softsubs Languages setting.",
            languages("Subtitles for New Shows", "autoAddSubtitles", &status.auto_add_subtitles),
        )}
    }
}

fn checks(status: &Status) -> Element {
    let last = status.last_run.as_deref().and_then(dates::moment);
    let last = last.map(|time| {
        let time = dates::written(time, Form::Full);
        format!(
            "Last check: {time} · {} added to queue",
            status.last_queued_count
        )
    });
    let summary = status.last_run_summary.clone().unwrap_or_default();
    rsx! {
        div { class: "setting-row",
            div {
                div { class: "setting-label", role: "status", {status.text()} }
                if let Some(last) = last {
                    div { class: "setting-desc", "{last}" }
                }
            }
            RunNow {}
        }
        if !summary.auto_added.is_empty() {
            p { class: "setting-note", "New shows added: " {summary.auto_added.join(", ")} }
        }
        if let Some(error) = &summary.auto_add_error {
            p { class: "text-error", role: "alert", "{error}" }
        }
        if !summary.shows.is_empty() {
            ul { class: "scheduler-results",
                for show in &summary.shows {
                    li {
                        key: "{show.series_id}",
                        class: show.error.is_some().then_some("text-error"),
                        role: show.error.is_some().then_some("alert"),
                        strong { "{show.title}" }
                        ": "
                        {show.text()}
                    }
                }
            }
        }
        if let Some(error) = &status.last_error {
            p { class: "text-error", role: "alert", "{error}" }
        }
    }
}

#[component]
fn RunNow() -> Element {
    let app = use_app();
    let check = use_work();
    rsx! {
        button {
            class: "header-btn",
            disabled: check.is_busy(),
            onclick: move |_| check.start(schedule::check_now(app)),
            {icon(icons::ZAP)}
            span { if check.is_busy() { " Running…" } else { " Run now" } }
        }
    }
}

#[component]
fn Show(show: Subscription) -> Element {
    let app = use_app();
    let Subscription {
        series_id: id,
        title,
        enabled,
    } = show;
    let backfill = use_work();
    rsx! {
        div { class: "row-item",
            div { class: "row-text row-title", "{title}" }
            div { class: "button-row",
                button {
                    class: "header-btn",
                    onclick: {
                        let id = id.clone();
                        move |_| run(schedule::subscribe(app, id.clone(), !enabled))
                    },
                    if enabled { "Pause" } else { "Resume" }
                }
                button {
                    class: "header-btn",
                    title: "Queue released episodes that have no file yet",
                    disabled: backfill.is_busy(),
                    onclick: {
                        let id = id.clone();
                        move |_| {
                            let question = format!(
                                "Queue every released episode of {title} that has no file yet? New \
                                 releases are still added automatically."
                            );
                            if browser::confirm(&question) {
                                backfill.start(schedule::load_missing(app, id.clone()));
                            }
                        }
                    },
                    if backfill.is_busy() { "Checking…" } else { "Download missing" }
                }
                button {
                    class: "header-btn danger",
                    onclick: move |_| run(schedule::unsubscribe(app, id.clone())),
                    "Remove"
                }
            }
        }
    }
}
