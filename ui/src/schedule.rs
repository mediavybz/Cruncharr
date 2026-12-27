//! Shows whose new episodes are added on their own, and what the last check did.

use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::app::{use_app, App};
use crate::browser::{run, use_work};
use crate::dates::{self, Form};
use crate::icons::{self, icon};
use crate::{downloads, format, http};

/// `None` until the server answered, then its answer or why there is none.
pub type Schedule = Option<Result<Status, String>>;

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Status {
    pub enabled: bool,
    pub interval_minutes: u32,
    pub is_running: bool,
    pub last_run: Option<String>,
    pub last_error: Option<String>,
    pub last_queued_count: usize,
    pub last_run_summary: Option<Summary>,
    pub auto_add_new_series: bool,
    pub auto_add_languages: Vec<String>,
    pub auto_add_subtitles: Vec<String>,
    pub next_run: Option<String>,
    pub history_enabled: bool,
    pub can_download: bool,
    pub destination: String,
    pub auto_download: bool,
    pub subscriptions: Vec<Subscription>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Subscription {
    pub series_id: String,
    pub title: String,
    pub enabled: bool,
}

/// What one check did.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Summary {
    /// Asked for missing episodes instead of new ones.
    pub backfill: bool,
    pub added: usize,
    pub failed: usize,
    pub auto_added: Vec<String>,
    pub auto_add_error: Option<String>,
    pub shows: Vec<ShowResult>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ShowResult {
    pub series_id: String,
    pub title: String,
    pub added: usize,
    pub already_queued: usize,
    pub have_file: usize,
    pub missing_from_baseline: usize,
    pub waiting_for_language: usize,
    pub not_released: usize,
    pub excluded: usize,
    pub error: Option<String>,
}

impl ShowResult {
    /// Every episode that was not added is counted under its reason.
    pub fn text(&self) -> String {
        if let Some(error) = &self.error {
            return error.clone();
        }
        let reasons = [
            (self.added, "added"),
            (self.already_queued, "already queued"),
            (self.have_file, "already downloaded"),
            (
                self.missing_from_baseline,
                "missing from before you subscribed",
            ),
            (self.waiting_for_language, "waiting for your languages"),
            (self.not_released, "not released yet"),
            (self.excluded, "skipped (specials or unmonitored)"),
        ];
        let given = reasons.iter().filter(|(count, _)| *count > 0);
        let parts: Vec<_> = given
            .map(|(count, reason)| format!("{count} {reason}"))
            .collect();
        if parts.is_empty() {
            return "No episodes in History".into();
        }
        parts.join(" · ")
    }
}

impl Status {
    fn find(&self, series: &str) -> Option<&Subscription> {
        self.subscriptions
            .iter()
            .find(|subscription| subscription.series_id == series)
    }

    /// The state in a few words, for the queue page.
    fn short(&self) -> String {
        if self.is_running {
            return "running…".into();
        }
        let text = match (&self.last_run, self) {
            (_, Self { enabled: false, .. }) => "paused",
            (
                _,
                Self {
                    can_download: false,
                    ..
                },
            ) if self.is_watching() => "Premium login needed",
            (
                Some(time),
                Self {
                    can_download: true, ..
                },
            ) => match dates::moment(time) {
                Some(time) => {
                    return format!("idle, last run {}", dates::written(time, Form::Time));
                }
                None => "waiting for next check",
            },
            _ if !self.is_watching() => "no subscriptions",
            _ => "waiting for next check",
        };
        text.into()
    }

    fn is_watching(&self) -> bool {
        self.subscriptions
            .iter()
            .any(|subscription| subscription.enabled)
    }

    /// The state in full, for the settings.
    pub fn text(&self) -> String {
        let next = self.next_run.as_deref().and_then(dates::moment);
        let state = match next {
            _ if !self.history_enabled => {
                "History is disabled. Enable it in Settings → History.".into()
            }
            _ if !self.enabled => "Scheduler paused.".into(),
            _ if self.is_running => "Checking releases…".into(),
            Some(time) => format!("Next check: {}.", dates::written(time, Form::Full)),
            None => "No active subscriptions.".into(),
        };
        let is_sonarr = self.destination == "sonarr";
        let target = match (self.can_download, is_sonarr) {
            (false, _) => " Enable Sonarr requests or sign in with Premium.",
            (true, true) => " New episodes will be requested from Sonarr.",
            (true, false) => "",
        };
        let start = match (is_sonarr, self.auto_download) {
            (true, _) => "",
            (false, true) => " Queued downloads start automatically.",
            (false, false) => {
                " Enable Settings → Queue → Auto Download to start queued episodes automatically."
            }
        };
        format!("{state}{target}{start}")
    }
}

pub async fn load(mut app: App) {
    let answer = http::get::<Status>("/api/v1/scheduler/status").await;
    app.schedule
        .set(Some(answer.map_err(|failure| failure.to_string())));
}

fn address(series: &str) -> String {
    format!("/api/v1/scheduler/subscriptions/{}", http::part(series))
}

fn say(app: App, answer: &Value) {
    let summary = Option::<Summary>::deserialize(&answer["summary"])
        .ok()
        .flatten();
    let Some(summary) = summary else {
        app.succeed("Scheduler check finished");
        return;
    };
    if !summary.auto_added.is_empty() {
        app.succeed(format!(
            "New shows added: {}",
            summary.auto_added.join(", ")
        ));
    }
    let added = format::count(summary.added, "episode");
    let missing: usize = summary
        .shows
        .iter()
        .map(|show| show.missing_from_baseline)
        .sum();
    if summary.failed > 0 {
        app.fail(format!(
            "{added} added, but {} of {} shows could not be checked. See Settings → Scheduler.",
            summary.failed,
            summary.shows.len()
        ));
    } else if summary.added > 0 {
        let how = if summary.backfill {
            "queued from the back catalog"
        } else {
            "added"
        };
        app.succeed(format!("{added} {how}"));
    } else if summary.backfill {
        app.inform(
            "Nothing missing: every released episode is downloaded, queued, or waiting for your \
             languages.",
        );
    } else if missing > 0 {
        app.inform(format!(
            "No new episodes. {} without a file came out before you subscribed. Use Download \
             missing in Settings → Scheduler.",
            format::count(missing, "older episode")
        ));
    } else {
        app.inform("No new episodes.");
    }
}

pub async fn check_now(app: App) {
    match http::act("/api/v1/scheduler/trigger").await {
        Ok(answer) => say(app, &answer),
        Err(failure) => app.fail_because("The check did not run", failure),
    }
    load(app).await;
    downloads::load(app).await;
}

/// Queues every released episode that has no file yet.
pub async fn load_missing(app: App, series: String) {
    match http::act(&format!("{}/backfill", address(&series))).await {
        Ok(answer) => say(app, &answer),
        Err(failure) => app.fail_because("Missing episodes were not queued", failure),
    }
    load(app).await;
    downloads::load_totals(app).await;
}

pub async fn unsubscribe(app: App, series: String) {
    if let Err(failure) = http::delete(&address(&series)).await {
        app.fail_because("The schedule was not removed", failure);
    }
    load(app).await;
}

pub async fn subscribe(app: App, series: String, is_on: bool) {
    match http::put(&address(&series), json!({"enabled": is_on})).await {
        Ok(status) => {
            app.succeed(if is_on {
                "New episodes scheduled. Existing episodes stay unchanged."
            } else {
                "Schedule paused"
            });
            if status["canDownload"] == false {
                app.inform(
                    "The schedule is saved. Enable Sonarr requests or sign in with Premium.",
                );
            }
        }
        Err(failure) => app.fail_because("The schedule was not saved", failure),
    }
    load(app).await;
}

/// The state of the scheduler on the queue page.
#[component]
pub fn Control() -> Element {
    let app = use_app();
    let check = use_work();
    let schedule = app.schedule.read();
    let (class, text) = match schedule.as_ref() {
        None => ("", "—".to_owned()),
        Some(Err(_)) => ("error", "unavailable".to_owned()),
        Some(Ok(status)) if status.is_running => ("ok", status.short()),
        Some(Ok(status)) => ("", status.short()),
    };
    rsx! {
        div { class: "scheduler-control",
            span {
                class: "hint",
                id: "scheduler-status",
                title: "Checks scheduled series for new episodes",
                span { class: "status-dot {class}" }
                span { "Scheduler: {text}" }
            }
            button {
                class: "header-btn",
                title: "Check scheduled series for new episodes now",
                disabled: check.is_busy(),
                onclick: move |_| check.start(check_now(app)),
                {icon(icons::ZAP)}
                span { if check.is_busy() { " Running…" } else { " Run now" } }
            }
        }
    }
}

#[component]
pub fn ScheduleButton(series: String) -> Element {
    let app = use_app();
    use_hook(|| run(load(app)));
    let mut is_busy = use_signal(|| false);
    let schedule = app.schedule.read();
    let known = schedule
        .as_ref()
        .and_then(|schedule| schedule.as_ref().ok());
    let is_on = known
        .and_then(|status| status.find(&series))
        .map(|found| found.enabled);
    // Stays busy until the state it shows is the new one.
    use_effect(move || {
        app.schedule.read();
        is_busy.set(false);
    });
    rsx! {
        button {
            class: "header-btn",
            disabled: *is_busy.read() || known.is_none(),
            onclick: move |_| {
                is_busy.set(true);
                run(subscribe(app, series.clone(), is_on != Some(true)));
            },
            if *is_busy.read() {
                "Saving schedule…"
            } else {
                match is_on {
                    Some(true) => "Pause schedule",
                    Some(false) => "Resume schedule",
                    None => "Schedule new episodes",
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_show_says_why_episodes_were_not_added() {
        let show = ShowResult {
            added: 1,
            waiting_for_language: 2,
            ..ShowResult::default()
        };
        assert_eq!(show.text(), "1 added · 2 waiting for your languages");
        assert_eq!(ShowResult::default().text(), "No episodes in History");
        let failed = ShowResult {
            added: 1,
            error: Some("Sonarr is down".into()),
            ..show
        };
        assert_eq!(failed.text(), "Sonarr is down");
    }

    #[test]
    fn the_queue_page_names_what_the_scheduler_waits_for() {
        let mut status = Status::default();
        assert_eq!(status.short(), "paused");
        status.enabled = true;
        assert_eq!(status.short(), "no subscriptions");
        status.subscriptions = vec![Subscription {
            enabled: true,
            ..Subscription::default()
        }];
        assert_eq!(status.short(), "Premium login needed");
        status.can_download = true;
        assert_eq!(status.short(), "waiting for next check");
    }
}
