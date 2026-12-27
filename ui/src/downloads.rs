//! The queue: what is downloaded now, what waits, and what is done.

mod several;

use std::collections::HashSet;

use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::app::{use_app, App};
use crate::browser::{self, run};
use crate::dates::{self, Form};
use crate::http::Failure;
use crate::icons::{self, icon, Symbol};
use crate::schedule;
use crate::widgets::{loading, title, Artwork, Empty, IconButton, Switch};
use crate::{format, http};
use several::{change_all, confirm_removal, Action, ChoiceBox, ChosenBar, CHOSEN};

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Item {
    id: String,
    episode: Episode,
    download_progress: Progress,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Episode {
    title: String,
    series_title: String,
    description: String,
    thumbnail_url: String,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Progress {
    state: Stage,
    doing: String,
    percent: f64,
    #[serde(rename = "downloadSpeedBytes")]
    bytes_per_second: f64,
    #[serde(rename = "time")]
    seconds_left: f64,
    #[serde(rename = "retryAtUtc")]
    retry_at: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Deserialize)]
pub enum Stage {
    #[default]
    Queued,
    Downloading,
    Processing,
    Done,
    Error,
    Paused,
    Cancelled,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Totals {
    total: u32,
    active: u32,
    queued: u32,
    completed: u32,
    failed: u32,
    waiting_for_retry: u32,
    is_globally_paused: bool,
}

impl Item {
    /// Whether it waits for an account that may load videos.
    pub fn needs_premium(&self) -> bool {
        matches!(
            self.download_progress.state,
            Stage::Queued | Stage::Downloading | Stage::Paused
        )
    }
}

impl Progress {
    /// Making the file is work that can be paused too.
    fn is_running(&self) -> bool {
        matches!(self.state, Stage::Downloading | Stage::Processing)
    }

    fn text(&self) -> String {
        let doing = self.doing.trim();
        let retry_at = self.retry_at.as_deref().and_then(dates::moment);
        if let Some(time) = retry_at.filter(|time| *time > dates::now()) {
            let reason = if doing.is_empty() {
                "Retry scheduled"
            } else {
                doing
            };
            return format!(
                "{reason} · retrying at {}",
                dates::written(time, Form::ExactTime)
            );
        }
        if !doing.is_empty() {
            return doing.to_owned();
        }
        let text = match self.state {
            Stage::Queued => "Queued",
            Stage::Downloading => "Downloading...",
            Stage::Processing => "Processing...",
            Stage::Done => "Complete",
            Stage::Error => "Error",
            Stage::Paused => "Paused",
            Stage::Cancelled => "Cancelled",
        };
        text.to_owned()
    }
}

pub fn show(mut app: App, items: Vec<Item>) {
    if app.queue.peek().as_ref() != Some(&items) {
        app.queue.set(Some(items));
    }
}

#[derive(Deserialize)]
struct Queue {
    items: Vec<Item>,
}

pub async fn load(app: App) {
    // The event stream keeps the list as it is until the server answers again.
    if let Ok(queue) = http::get::<Queue>("/api/v1/queue").await {
        show(app, queue.items);
    }
    load_totals(app).await;
}

pub async fn load_totals(mut app: App) {
    if let Ok(totals) = http::get::<Totals>("/api/v1/queue/stats").await {
        app.totals.set(Some(totals));
    }
}

/// Asks the server for a change of the queue, says how it went and shows the queue as it is then.
async fn change(app: App, path: String, done: &'static str, failed: &'static str) {
    report(app, http::act(&path).await, done, failed).await;
}

async fn remove(app: App, path: String, done: &'static str, failed: &'static str) {
    report(app, http::delete(&path).await, done, failed).await;
}

async fn report<T>(app: App, answer: Result<T, Failure>, done: &'static str, failed: &'static str) {
    match answer {
        Ok(_) if done.is_empty() => {}
        Ok(_) => app.succeed(done),
        Err(failure) => app.fail_because(failed, failure),
    }
    load(app).await;
}

fn address(id: &str, action: &str) -> String {
    format!("/api/v1/queue/{}{action}", http::part(id))
}

async fn pause_running(app: App) {
    let queue = app.queue.peek().clone().unwrap_or_default();
    let running = queue
        .into_iter()
        .filter(|item| item.download_progress.state == Stage::Downloading);
    change_all(app, Action::Pause, running.map(|item| item.id).collect()).await;
}

/// Saves a copy on this device. A plain link could not send the key.
async fn save_copy(app: App, id: String) {
    let saved = async {
        let answer = http::fetch(&address(&id, "/file"))
            .await
            .map_err(|failure| failure.to_string())?;
        let header = answer
            .headers()
            .get("Content-Disposition")
            .unwrap_or_default();
        let content = http::blob(answer).await;
        content
            .and_then(|content| browser::save_file(&content, &file_name(&header)))
            .map_err(|_| "the browser refused the file".to_owned())
    };
    if let Err(reason) = saved.await {
        app.fail_because("Failed to save download", reason);
    }
}

/// The name in a `Content-Disposition` header.
fn file_name(header: &str) -> String {
    let given = |start: &str| {
        let rest = &header[header.find(start)? + start.len()..];
        Some(
            rest.split(';')
                .next()
                .unwrap_or_default()
                .trim()
                .trim_matches('"'),
        )
    };
    if let Some(name) = given("filename*=UTF-8''") {
        if let Ok(name) = urlencoding::decode(name) {
            return name.into_owned();
        }
    }
    let plain = given("filename=").filter(|name| !name.is_empty());
    plain.unwrap_or("download").to_owned()
}

/// Saves a setting that can be changed on this page.
async fn change_setting(mut app: App, section: &str, name: &str, value: Value, done: String) {
    // Shown at once, and taken back if it could not be saved.
    let path = format!("{section}.{name}");
    let before = app.settings.peek().get(&path).clone();
    app.settings.write().set(&path, value.clone());
    match http::post("/api/v1/config", json!({section: {name: value}})).await {
        Ok(_) => app.succeed(done),
        Err(failure) => {
            app.settings.write().set(&path, before);
            app.fail_because("Failed to save setting", failure);
        }
    }
}

async fn turn(app: App, section: &str, name: &str, label: &str, is_on: bool) {
    let state = if is_on { "enabled" } else { "disabled" };
    change_setting(app, section, name, json!(is_on), format!("{label} {state}")).await;
}

const LIMIT_PER_DOWNLOAD: &str = "download.downloadSpeedLimitPerDownload";

/// Kilobytes per second, or 0 for no limit.
async fn limit_speed(app: App, limit: u32) {
    let done = match limit {
        0 => "Speed limit removed".to_owned(),
        _ if app.settings.peek().is_on(LIMIT_PER_DOWNLOAD) => {
            format!("Each download is limited to {limit} KB/s")
        }
        _ => format!("All downloads together are limited to {limit} KB/s"),
    };
    change_setting(app, "download", "downloadSpeedLimit", json!(limit), done).await;
}

#[component]
pub fn Downloads() -> Element {
    let app = use_app();
    use_hook(|| {
        run(load(app));
        run(schedule::load(app));
    });
    rsx! {
        {title("Downloads", "Manage your download queue")}
        Figures {}
        Toolbar {}
        div { id: "downloads-list", Items {} }
    }
}

#[component]
fn Figures() -> Element {
    let app = use_app();
    let totals = app.totals.read();
    let figure = |label: &'static str, value: fn(&Totals) -> u32| {
        let value = totals.as_ref().map(value);
        // Only counts that need attention have a colour.
        let class = if value == Some(0) {
            "stat-num is-zero"
        } else {
            "stat-num"
        };
        let id = label.to_lowercase();
        rsx! {
            div { class: "card stat-tile",
                div { class, id: "stat-{id}",
                    if let Some(value) = value { "{value}" } else { "-" }
                }
                div { class: "hint", "{label}" }
            }
        }
    };
    rsx! {
        div { class: "queue-stats",
            {figure("Total", |totals| totals.total)}
            {figure("Active", |totals| totals.active)}
            {figure("Queued", |totals| totals.queued)}
            {figure("Completed", |totals| totals.completed)}
            {figure("Failed", |totals| totals.failed)}
            {figure("Retrying", |totals| totals.waiting_for_retry)}
        }
    }
}

#[component]
fn Toolbar() -> Element {
    let app = use_app();
    let settings = app.settings.read();
    let is_paused = app
        .totals
        .read()
        .as_ref()
        .map(|totals| totals.is_globally_paused);
    let limit = settings
        .number("download.downloadSpeedLimit")
        .unwrap_or_default();
    let queue = app.queue.read();
    let has = |stage| {
        queue
            .iter()
            .flatten()
            .any(|item| item.download_progress.state == stage)
    };
    rsx! {
        div { class: "queue-toolbar",
            Switch {
                label: "Remove finished",
                is_on: settings.is_on("general.removeFinishedDownload"),
                onchange: move |is_on| {
                    run(turn(app, "general", "removeFinishedDownload", "Remove Finished", is_on));
                },
            }
            Switch {
                label: "Auto download",
                is_on: settings.is_on("queue.autoDownload"),
                onchange: move |is_on| {
                    run(turn(app, "queue", "autoDownload", "Auto Download", is_on));
                },
            }
            label {
                class: "speed-limit",
                title: if settings.is_on(LIMIT_PER_DOWNLOAD) {
                    "For each download on its own, as chosen in Settings. 0 = unlimited"
                } else {
                    "For all downloads together. Settings can give each its own limit. 0 = unlimited"
                },
                "Speed limit"
                input {
                    r#type: "number",
                    class: "form-input",
                    min: "0",
                    value: "{limit}",
                    onchange: move |event| {
                        let limit = event.value().trim().parse().unwrap_or_default();
                        run(limit_speed(app, limit));
                    },
                }
                "KB/s"
            }
            schedule::Control {}
            div { class: "queue-actions",
                SelectButton { is_disabled: queue.iter().flatten().next().is_none() }
                if let Some(is_paused) = is_paused {
                    PauseButton { is_paused }
                }
                button {
                    class: "header-btn",
                    title: "Pause the downloads that are running now",
                    disabled: !has(Stage::Downloading),
                    onclick: move |_| run(pause_running(app)),
                    {icon(icons::PAUSE)}
                    " Pause running"
                }
                button {
                    class: "header-btn",
                    title: "Retry every failed download",
                    disabled: !has(Stage::Error),
                    onclick: move |_| {
                        let path = "/api/v1/queue/retry-failed".to_owned();
                        run(change(app, path, "Retrying failed downloads", "Retry failed"));
                    },
                    {icon(icons::RETRY)}
                    " Retry failed"
                }
                button {
                    class: "header-btn",
                    title: "Take finished downloads off the list. Their files stay",
                    disabled: !has(Stage::Done),
                    onclick: move |_| {
                        let path = "/api/v1/queue/finished".to_owned();
                        run(remove(app, path, "Finished downloads cleared", "Clear failed"));
                    },
                    {icon(icons::CHECK)}
                    " Clear finished"
                }
                button {
                    class: "header-btn danger",
                    title: "Remove every item from the queue",
                    onclick: move |_| {
                        if browser::confirm("Clear all items from queue?") {
                            run(remove(app, "/api/v1/queue".into(), "Queue cleared", "Clear failed"));
                        }
                    },
                    {icon(icons::TRASH)}
                    " Clear queue"
                }
            }
        }
    }
}

#[component]
fn SelectButton(is_disabled: bool) -> Element {
    let is_choosing = CHOSEN.read().is_some();
    rsx! {
        button {
            class: if is_choosing { "header-btn active" } else { "header-btn" },
            title: "Choose several downloads to pause, resume, move or remove them together",
            disabled: is_disabled && !is_choosing,
            "aria-pressed": "{is_choosing}",
            onclick: move |_| *CHOSEN.write() = (!is_choosing).then(HashSet::new),
            {icon(icons::SELECT)}
            " Select"
        }
    }
}

#[component]
fn PauseButton(is_paused: bool) -> Element {
    let app = use_app();
    let (symbol, name, title) = if is_paused {
        (
            icons::PLAY,
            "Resume queue",
            "Let queued downloads start again",
        )
    } else {
        (
            icons::PAUSE,
            "Pause queue",
            "Stop the queue from starting downloads",
        )
    };
    rsx! {
        button {
            class: "header-btn",
            title,
            onclick: move |_| {
                let (action, done) = if is_paused {
                    ("resume", "Queue resumed")
                } else {
                    ("pause", "Queue paused globally")
                };
                run(change(app, format!("/api/v1/queue/{action}"), done, "Failed to toggle pause"));
            },
            {icon(symbol)}
            " {name}"
        }
    }
}

/// What the user wants to see of the queue. Kept for as long as the page is open.
#[derive(Default)]
struct Filter {
    text: String,
    group: Option<Group>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Group {
    Active,
    Waiting,
    Finished,
    Failed,
}

impl Group {
    const ALL: [(Self, &'static str); 4] = [
        (Self::Active, "Active"),
        (Self::Waiting, "Waiting"),
        (Self::Finished, "Finished"),
        (Self::Failed, "Failed"),
    ];

    fn of(stage: Stage) -> Self {
        match stage {
            Stage::Downloading | Stage::Processing => Self::Active,
            Stage::Queued | Stage::Paused => Self::Waiting,
            Stage::Done => Self::Finished,
            Stage::Error | Stage::Cancelled => Self::Failed,
        }
    }
}

impl Filter {
    fn shows(&self, item: &Item) -> bool {
        let wanted = self.text.trim().to_lowercase();
        let texts = [&item.episode.title, &item.episode.series_title];
        let is_in_group = self
            .group
            .is_none_or(|group| group == Group::of(item.download_progress.state));
        is_in_group
            && texts
                .iter()
                .any(|text| text.to_lowercase().contains(&wanted))
    }
}

static FILTER: GlobalSignal<Filter> = Signal::global(Filter::default);

/// A short queue is seen at a glance.
const LONG_QUEUE: usize = 6;

#[component]
fn FilterBar(shown: Vec<String>, total: usize) -> Element {
    let app = use_app();
    let filter = FILTER.read();
    let group = |group: Option<Group>, name: &'static str| {
        let is_on = filter.group == group;
        rsx! {
            button {
                class: if is_on { "season-tab active" } else { "season-tab" },
                "aria-pressed": "{is_on}",
                onclick: move |_| FILTER.write().group = group,
                "{name}"
            }
        }
    };
    rsx! {
        div { class: "queue-filter",
            div { class: "search-field",
                {icon(icons::SEARCH)}
                input {
                    r#type: "text",
                    placeholder: "Filter queue...",
                    "aria-label": "Filter queue",
                    value: "{filter.text}",
                    oninput: move |event| FILTER.write().text = event.value(),
                }
            }
            div { class: "season-tabs", role: "group", "aria-label": "State",
                {group(None, "All")}
                for (one, name) in Group::ALL {
                    {group(Some(one), name)}
                }
            }
            if shown.len() < total {
                span { class: "hint", role: "status", "{shown.len()} of {total} shown" }
                if !shown.is_empty() {
                    button {
                        class: "header-btn small danger",
                        onclick: move |_| {
                            if confirm_removal(shown.len()) {
                                run(change_all(app, Action::Remove, shown.clone()));
                            }
                        },
                        {icon(icons::TRASH)}
                        " Remove shown"
                    }
                }
            }
        }
    }
}

#[component]
fn Items() -> Element {
    let app = use_app();
    let queue = app.queue.read();
    let Some(items) = queue.as_ref() else {
        return loading("Loading queue...");
    };
    if items.is_empty() {
        return rsx! {
            Empty {
                symbol: icons::DOWNLOAD,
                title: "Queue is empty",
                detail: "Add episodes to start downloading",
            }
        };
    }
    let filter = FILTER.read();
    let is_filtered = items.len() >= LONG_QUEUE;
    let shown: Vec<_> = items
        .iter()
        .filter(|item| !is_filtered || filter.shows(item))
        .collect();
    let mut waiting = items
        .iter()
        .filter(|item| item.download_progress.state == Stage::Queued);
    let next = waiting.next().map(|item| item.id.as_str());
    rsx! {
        if is_filtered {
            FilterBar {
                shown: shown.iter().map(|item| item.id.clone()).collect::<Vec<_>>(),
                total: items.len(),
            }
        }
        ChosenBar {
            shown: shown
                .iter()
                .map(|item| (item.id.clone(), item.download_progress.state))
                .collect::<Vec<_>>(),
        }
        for item in shown.iter().copied() {
            Row {
                key: "{item.id}",
                item: item.clone(),
                may_be_next: item.download_progress.state == Stage::Queued
                    && next != Some(item.id.as_str()),
            }
        }
        if shown.is_empty() {
            Empty {
                symbol: icons::SEARCH,
                title: "No matches found",
                detail: "Nothing in the queue fits the filter",
            }
        }
    }
}

#[component]
fn Row(item: Item, may_be_next: bool) -> Element {
    let app = use_app();
    let (episode, progress) = (&item.episode, &item.download_progress);
    let (is_done, is_error) = (
        progress.state == Stage::Done,
        progress.state == Stage::Error,
    );
    let percent = if is_done { 100.0 } else { progress.percent };
    let share = if progress.is_running() && percent > 0.0 {
        format!("{percent:.0}%")
    } else {
        String::new()
    };
    let in_bits = app.settings.read().is_on("download.downloadSpeedInBits");
    let transfer = [
        share.as_str(),
        &format::speed(progress.bytes_per_second, in_bits),
        &format::time_left(progress.seconds_left),
    ];
    let transfer = format::joined(&transfer, " · ");
    let name = if episode.title.is_empty() {
        "Unknown"
    } else {
        &episode.title
    };
    let bar = match progress.state {
        Stage::Done => "complete",
        Stage::Error => "error",
        _ => "",
    };
    rsx! {
        div { class: "download-item",
            ChoiceBox { id: item.id.clone(), name }
            div { class: "download-thumb",
                Artwork { address: episode.thumbnail_url.clone() }
            }
            div { class: "download-content",
                div { class: "download-header",
                    div { class: "download-heading",
                        div { class: "download-title", "{name}" }
                        div {
                            class: "download-info",
                            title: "{episode.description}",
                            "{episode.series_title}"
                        }
                    }
                    div { class: "download-actions",
                        if may_be_next {
                            NextButton { id: item.id.clone() }
                        }
                        StateButton { id: item.id.clone(), stage: progress.state }
                        RemoveButtons {
                            id: item.id.clone(),
                            is_done,
                            is_running: progress.is_running(),
                        }
                    }
                }
                div { class: "progress-container",
                    div { class: "progress-bar {bar}", style: "width: {percent}%" }
                }
                div { class: "download-footer",
                    span {
                        class: if is_error { "text-error" },
                        class: if is_done { "text-success" },
                        {progress.text()}
                    }
                    span { class: "download-transfer", "{transfer}" }
                }
            }
        }
    }
}

/// What can be done next. Nothing with a finished download: resuming it would load it again.
fn next_step(stage: Stage) -> Option<(Symbol, &'static str, &'static str)> {
    match stage {
        Stage::Queued => Some((icons::PLAY, "Start", "/start")),
        Stage::Error => Some((icons::RETRY, "Retry", "/retry")),
        Stage::Downloading | Stage::Processing => Some((
            icons::PAUSE,
            "Pause (stops the current download/encode; Resume restarts it)",
            "/pause",
        )),
        Stage::Paused | Stage::Cancelled => Some((icons::PLAY, "Resume", "/resume")),
        Stage::Done => None,
    }
}

#[component]
fn StateButton(id: String, stage: Stage) -> Element {
    let app = use_app();
    let Some((symbol, title, action)) = next_step(stage) else {
        return rsx! {};
    };
    let (done, failed) = match action {
        "/start" => ("Starting download", "Start failed"),
        "/retry" => ("Retrying download", "Retry failed"),
        _ => ("", "Action failed"),
    };
    rsx! {
        IconButton {
            symbol,
            title,
            onclick: move |_| run(change(app, address(&id, action), done, failed)),
        }
    }
}

#[component]
fn NextButton(id: String) -> Element {
    let app = use_app();
    rsx! {
        IconButton {
            symbol: icons::ARROW_UP,
            title: "Download next",
            onclick: move |_| {
                run(change(app, address(&id, "/first"), "Moved to the front", "Move failed"));
            },
        }
    }
}

#[component]
fn RemoveButtons(id: String, is_done: bool, is_running: bool) -> Element {
    let app = use_app();
    let take_out = {
        let id = id.clone();
        move |_| {
            if browser::confirm("Remove this item from queue?") {
                run(remove(
                    app,
                    address(&id, ""),
                    "Removed from queue",
                    "Remove failed",
                ));
            }
        }
    };
    if !is_done {
        return rsx! {
            IconButton {
                symbol: icons::TRASH,
                title: if is_running { "Cancel and remove" } else { "Remove" },
                class: "danger",
                onclick: take_out,
            }
        };
    }
    const DELETE: &str = "Delete the downloaded file from the server?\n\n\
        This permanently deletes the file on the host running Cruncharr.";
    let copied = id.clone();
    rsx! {
        IconButton {
            symbol: icons::SAVE,
            title: "Save a copy to this device",
            onclick: move |_| run(save_copy(app, copied.clone())),
        }
        IconButton {
            symbol: icons::X,
            title: "Remove from list (file kept on server)",
            onclick: take_out,
        }
        IconButton {
            symbol: icons::TRASH,
            title: "Delete the downloaded file from the server",
            class: "danger",
            onclick: move |_| {
                if browser::confirm(DELETE) {
                    run(remove(app, address(&id, "/file"), "Downloaded file deleted", "Delete failed"));
                }
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_unfinished_downloads_can_be_started_paused_or_resumed() {
        let action = |stage| next_step(stage).map(|(_, _, action)| action);
        assert_eq!(action(Stage::Queued), Some("/start"));
        assert_eq!(action(Stage::Processing), Some("/pause"));
        assert_eq!(action(Stage::Paused), Some("/resume"));
        assert_eq!(action(Stage::Error), Some("/retry"));
        assert_eq!(action(Stage::Done), None);
    }

    #[test]
    fn the_filter_looks_at_titles_and_states() {
        let item = |title: &str, state: &str| -> Item {
            serde_json::from_value(json!({
                "episode": {"title": title, "seriesTitle": "Bokurano"},
                "downloadProgress": {"state": state},
            }))
            .unwrap()
        };
        let filter = |text: &str, group| Filter {
            text: text.into(),
            group,
        };
        assert!(filter("", None).shows(&item("Game", "Done")));
        assert!(filter(" bokura", None).shows(&item("Game", "Done")));
        assert!(!filter("secret", None).shows(&item("Game", "Done")));
        let waiting = filter("", Some(Group::Waiting));
        assert!(waiting.shows(&item("Game", "Queued")) && waiting.shows(&item("Game", "Paused")));
        assert!(!waiting.shows(&item("Game", "Processing")));
    }

    #[test]
    fn a_saved_copy_keeps_its_name() {
        assert_eq!(
            file_name("attachment; filename=\"a b.mkv\"; filename*=UTF-8''a%20%C3%A9.mkv"),
            "a é.mkv"
        );
        assert_eq!(file_name("attachment; filename=\"100%.mkv\""), "100%.mkv");
        assert_eq!(file_name(""), "download");
    }

    #[test]
    fn a_queue_item_is_read_as_the_server_sends_it() {
        let item: Item = serde_json::from_value(json!({
            "id": "1",
            "episode": {"title": "One", "seriesTitle": "Show", "seasonNumber": 1},
            "downloadProgress": {"state": "Downloading", "percent": 41.6, "downloadSpeedBytes": 5, "time": 12.5},
            "addedAt": "2026-12-26T00:00:00Z",
        }))
        .unwrap();
        assert!(item.needs_premium() && item.download_progress.is_running());
        assert_eq!(item.download_progress.seconds_left, 12.5);
    }
}
