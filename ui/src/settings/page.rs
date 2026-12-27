//! The tabs of the settings, and the rows in them.

use dioxus::prelude::*;
use dioxus::web::WebEventExt;
use serde_json::{json, Value};
use wasm_bindgen::JsCast;
use web_sys::HtmlInputElement;

use super::fields::{self, Field, Range, Row, Section, Special};
use super::scheduler::Scheduler;
use super::sonarr::Sonarr;
use super::streams::{Streams, ENDPOINTS};
use super::{change, load, save_before_leaving, save_changes, scheduler, sonarr};
use crate::app::{use_app, App};
use crate::browser::{self, run};
use crate::dialogs::Dialog;
use crate::icons::{self, icon};
use crate::languages::LANGUAGES;
use crate::widgets::{loading, title, IconButton, LanguageList, Switch};
use crate::{http, suggestion};

#[derive(Debug, Clone, Copy, PartialEq)]
enum Tab {
    General,
    Download,
    Queue,
    Scheduler,
    History,
    Sonarr,
    Notifications,
    Proxy,
    FlareSolverr,
    Appearance,
    Crunchyroll,
    Filename,
    Muxing,
    Calendar,
}

const APPLICATION: &[Tab] = &[
    Tab::General,
    Tab::Download,
    Tab::Queue,
    Tab::Scheduler,
    Tab::History,
    Tab::Sonarr,
    Tab::Notifications,
    Tab::Proxy,
    Tab::FlareSolverr,
    Tab::Appearance,
];
const CRUNCHYROLL: &[Tab] = &[Tab::Crunchyroll, Tab::Filename, Tab::Muxing, Tab::Calendar];

impl Tab {
    fn name(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Download => "Download",
            Self::Queue => "Queue",
            Self::Scheduler => "Scheduler",
            Self::History => "History",
            Self::Sonarr => "Sonarr",
            Self::Notifications => "Notifications",
            Self::Proxy => "Proxy",
            Self::FlareSolverr => "FlareSolverr",
            Self::Appearance => "Appearance",
            Self::Crunchyroll => "Account & Languages",
            Self::Filename => "Filename",
            Self::Muxing => "Muxing",
            Self::Calendar => "Calendar",
        }
    }

    fn sections(self) -> &'static [Section] {
        match self {
            Self::General => fields::GENERAL,
            Self::Download => fields::DOWNLOAD,
            Self::Queue => fields::QUEUE,
            Self::History => fields::HISTORY,
            Self::Notifications => fields::NOTIFICATIONS,
            Self::Proxy => fields::PROXY,
            Self::FlareSolverr => fields::FLARESOLVERR,
            Self::Appearance => fields::APPEARANCE,
            Self::Crunchyroll => fields::CRUNCHYROLL,
            Self::Filename => fields::FILENAME,
            Self::Muxing => fields::MUXING,
            Self::Calendar => fields::CALENDAR,
            Self::Scheduler | Self::Sonarr => &[],
        }
    }

    /// Every setting on the tab.
    fn paths(self) -> Vec<&'static str> {
        let in_sections = |sections: &'static [Section]| {
            sections
                .iter()
                .flat_map(|section| section.rows)
                .filter_map(|row| row.field.path())
        };
        let mut paths: Vec<_> = in_sections(self.sections()).collect();
        match self {
            Self::Download => {
                paths.extend(in_sections(fields::MEDIA));
                paths.extend(ENDPOINTS.iter().map(|endpoint| endpoint.path));
            }
            Self::Sonarr => paths.extend(sonarr::paths()),
            _ => {}
        }
        paths
    }
}

/// The tab that was open last, for as long as the page is.
static TAB: GlobalSignal<Tab> = Signal::global(|| Tab::General);
/// Counts up when saved values take the place of what the fields show, so they are made anew.
pub static RESETS: GlobalSignal<u32> = Signal::global(|| 0);

#[component]
pub fn SettingsPage() -> Element {
    let app = use_app();
    use_hook(|| {
        run(async move {
            if load(app).await {
                *RESETS.write() += 1;
            }
        });
    });
    let tab = TAB();
    let group = |name: &'static str, detail: &'static str, tabs: &'static [Tab]| {
        rsx! {
            div { class: "settings-cat",
                span { class: "settings-cat-label", title: detail, "{name}" }
                div { class: "settings-cat-tabs",
                    for choice in tabs.iter().copied() {
                        button {
                            class: if choice == tab { "settings-tab active" } else { "settings-tab" },
                            onclick: move |event| {
                                let clicked = event.data().try_as_web_event();
                                run(open(app, choice));
                                if let Some(tab) = clicked.and_then(|event| event.target()) {
                                    browser::scroll_into_row(&tab.unchecked_into());
                                }
                            },
                            "{choice.name()}"
                        }
                    }
                }
            }
        }
    };
    rsx! {
        {title("Settings", "Configure Cruncharr")}
        div { class: "settings-tabs",
            {group(
                "Application",
                "Settings that affect how the app itself runs and integrates",
                APPLICATION,
            )}
            {group(
                "Crunchyroll",
                "Settings that affect what is fetched from Crunchyroll and how the downloaded \
                 files are built",
                CRUNCHYROLL,
            )}
        }
        div { id: "settings-content",
            for reset in [RESETS()] {
                TabContent { key: "{tab:?}{reset}", tab }
            }
        }
        div { class: "settings-footer",
            span { class: "hint", "Changes are saved automatically" }
            button {
                class: "header-btn",
                title: "Reset only the settings on this tab to their defaults",
                onclick: move |_| {
                    let question = format!("Reset the \"{}\" tab to default settings?", tab.name());
                    if browser::confirm(&question) {
                        run(reset_tab(app, tab));
                    }
                },
                "Reset tab to default"
            }
            button {
                class: "header-btn danger",
                title: "Reset every setting to default (keeps you logged in)",
                onclick: move |_| {
                    let question = "Reset ALL settings to default?\n\nYour Crunchyroll login is \
                                    kept, but every other setting reverts. This cannot be undone.";
                    if browser::confirm(question) {
                        run(reset_all(app));
                    }
                },
                "Reset all settings"
            }
        }
    }
}

#[component]
fn TabContent(tab: Tab) -> Element {
    let app = use_app();
    let is_loaded = use_memo(move || app.settings.read().is_loaded());
    if !is_loaded() {
        return loading("Loading settings...");
    }
    match tab {
        Tab::Scheduler => rsx! { Scheduler {} },
        Tab::Sonarr => rsx! { Sonarr {} },
        _ => rsx! {
            for section in tab.sections() {
                SettingSection { key: "{section.title}", section }
            }
            if tab == Tab::Download {
                Streams {}
                for section in fields::MEDIA {
                    SettingSection { key: "{section.title}", section }
                }
            }
        },
    }
}

/// Stays on the tab at first if its changes could not be saved.
async fn open(app: App, tab: Tab) {
    if save_before_leaving(app).await {
        *TAB.write() = tab;
    }
}

async fn reset_tab(mut app: App, tab: Tab) {
    if tab == Tab::Scheduler {
        scheduler::reset(app).await;
        return;
    }
    let defaults = match http::get::<Value>("/api/v1/config/defaults").await {
        Ok(defaults) => defaults,
        Err(failure) => return app.fail_because("Failed to reset tab", failure),
    };
    for path in tab.paths() {
        let value = path
            .split_once('.')
            .map(|(section, name)| defaults[section][name].clone());
        // The server leaves out keys and passwords that are empty.
        let value = value
            .filter(|value| !value.is_null())
            .unwrap_or_else(|| json!(""));
        app.settings.write().changed.insert(path.to_owned(), value);
    }
    if save_changes(app).await {
        app.succeed(format!("\"{}\" tab reset to default", tab.name()));
    }
    *RESETS.write() += 1;
}

async fn reset_all(mut app: App) {
    // A change that is not saved yet must not come back afterwards.
    app.settings.write().changed.clear();
    if let Err(failure) = http::act("/api/v1/config/reset").await {
        return app.fail_because("Failed to reset settings", failure);
    }
    scheduler::reset(app).await;
    load(app).await;
    *RESETS.write() += 1;
    app.succeed("All settings reset to default");
}

#[component]
pub fn SettingSection(section: &'static Section) -> Element {
    frame(
        section.title,
        section.detail,
        rsx! {
            for row in section.rows {
                SettingRow { key: "{row.label}", row }
            }
        },
    )
}

/// A titled group of rows.
pub fn frame(title: &str, detail: &str, rows: Element) -> Element {
    rsx! {
        div { class: "settings-section",
            div { class: "settings-section-header",
                span { class: "settings-section-title", "{title}" }
                if !detail.is_empty() {
                    span { class: "settings-section-desc", "{detail}" }
                }
            }
            div { class: "settings-section-body", {rows} }
        }
    }
}

pub fn row(label: &str, detail: &str, control: Element) -> Element {
    rsx! {
        div { class: "setting-row",
            div {
                div { class: "setting-label", "{label}" }
                if !detail.is_empty() {
                    div { class: "setting-desc", "{detail}" }
                }
            }
            {control}
        }
    }
}

#[component]
pub fn SettingRow(row: &'static Row) -> Element {
    let app = use_app();
    let settings = app.settings.read();
    let label = row.label;
    let control = match row.field {
        Field::Switch(path) => rsx! {
            Switch {
                label,
                is_label_hidden: true,
                is_on: settings.is_on(path),
                onchange: move |is_on: bool| change(app, path, json!(is_on)),
            }
        },
        Field::Inverse(path) => rsx! {
            Switch {
                label,
                is_label_hidden: true,
                is_on: !settings.is_on(path),
                onchange: move |is_on: bool| change(app, path, json!(!is_on)),
            }
        },
        Field::Text(path, placeholder) => input("text", label, path, placeholder, app),
        Field::Password(path) => input("password", label, path, "", app),
        Field::Lines(path) => rsx! {
            textarea {
                class: "form-input",
                "aria-label": label,
                rows: 3,
                initial_value: "{settings.text(path)}",
                oninput: move |event| change(app, path, json!(event.value())),
            }
        },
        Field::Number(path, range) => number(label, path, range, app),
        Field::Color(path, default) => {
            let color = settings.text(path);
            rsx! {
                input {
                    r#type: "color",
                    class: "form-input",
                    "aria-label": label,
                    initial_value: if color.is_empty() { default } else { color },
                    oninput: move |event| change(app, path, json!(event.value())),
                }
            }
        }
        Field::Choice(path, choices) => {
            let saved = settings.get(path);
            let is_number = saved.is_number();
            let saved = saved.as_str().map_or_else(|| saved.to_string(), Into::into);
            rsx! {
                select {
                    class: "form-select",
                    "aria-label": label,
                    onchange: move |event| {
                        let value = event.value();
                        let number = value.parse::<i64>().ok().filter(|_| is_number);
                        change(app, path, number.map_or_else(|| json!(value), |value| json!(value)));
                    },
                    for (value, name) in choices.iter().copied() {
                        option { value, selected: value == saved, "{name}" }
                    }
                }
            }
        }
        Field::Language(path, none) => {
            let saved = settings.text(path);
            rsx! {
                select {
                    class: "form-select",
                    "aria-label": label,
                    onchange: move |event| change(app, path, json!(event.value())),
                    for (value, name) in none.iter().copied().chain(LANGUAGES) {
                        option { value, selected: value == saved, "{name}" }
                    }
                }
            }
        }
        Field::Languages(path) => rsx! {
            LanguageList {
                label,
                chosen: settings.list(path),
                onchange: move |languages: Vec<String>| change(app, path, json!(languages)),
            }
        },
        Field::List(path, example) => rsx! {
            TextList { path, example }
        },
        Field::Special(special) => rsx! {
            SpecialControl { special, label }
        },
    };
    self::row(label, row.detail, control)
}

/// The browser keeps what is typed. A value that the server corrects shows once the field is
/// opened again.
fn input(kind: &str, label: &str, path: &'static str, placeholder: &str, app: App) -> Element {
    rsx! {
        input {
            r#type: kind,
            class: "form-input",
            "aria-label": label,
            placeholder,
            initial_value: "{app.settings.read().text(path)}",
            oninput: move |event| change(app, path, json!(event.value())),
        }
    }
}

fn number(label: &str, path: &'static str, range: Range, app: App) -> Element {
    let saved = app.settings.read().number(path).unwrap_or(range.least);
    rsx! {
        input {
            r#type: "number",
            class: "form-input",
            "aria-label": label,
            min: "{range.least}",
            max: range.most.map(|most| most.to_string()),
            step: range.step,
            initial_value: "{saved}",
            oninput: move |event| {
                if let Some(value) = event.value().parse().ok().filter(|_| event.valid()) {
                    change(app, path, whole(value));
                }
            },
            onchange: say_what_is_wrong,
        }
    }
}

/// Whole numbers without a fraction: the server takes no `5.0` for them.
fn whole(value: f64) -> Value {
    if value.fract() == 0.0 {
        json!(value as i64)
    } else {
        json!(value)
    }
}

/// Lets the browser point at a field whose value cannot be saved.
pub fn say_what_is_wrong(event: Event<FormData>) {
    let field = event
        .data()
        .try_as_web_event()
        .and_then(|event| event.target());
    if let Some(field) = field.and_then(|field| field.dyn_into::<HtmlInputElement>().ok()) {
        field.report_validity();
    }
}

/// One field per entry. Empty ones are not saved.
#[component]
fn TextList(path: &'static str, example: &'static str) -> Element {
    let app = use_app();
    let mut entries = use_signal(|| app.settings.peek().list(path));
    // Counts up when an entry is removed, so the fields below it get their new text.
    let mut removed = use_signal(|| 0);
    let save = move || {
        let filled: Vec<_> = entries
            .peek()
            .iter()
            .filter(|entry| !entry.is_empty())
            .cloned()
            .collect();
        change(app, path, json!(filled));
    };
    rsx! {
        div { class: "list-input",
            for (place, entry) in entries.read().iter().enumerate() {
                div { key: "{removed}-{place}", class: "list-row",
                    input {
                        r#type: "text",
                        class: "form-input list-item",
                        placeholder: example,
                        initial_value: "{entry}",
                        oninput: move |event| {
                            entries.write()[place] = event.value();
                            save();
                        },
                    }
                    IconButton {
                        class: "danger",
                        symbol: icons::TRASH,
                        title: "Remove",
                        onclick: move |_| {
                            entries.write().remove(place);
                            removed += 1;
                            save();
                        },
                    }
                }
            }
            button {
                r#type: "button",
                class: "header-btn",
                onclick: move |_| entries.write().push(String::new()),
                {icon(icons::PLUS)}
                " Add option"
            }
        }
    }
}

#[component]
fn SpecialControl(special: Special, label: &'static str) -> Element {
    let mut app = use_app();
    match special {
        Special::KeepsQueue => rsx! {
            Switch {
                label,
                is_label_hidden: true,
                is_on: true,
                disabled: true,
                onchange: |_| {},
            }
        },
        Special::AdaptiveLanguage => rsx! {
            Switch {
                label,
                is_label_hidden: true,
                is_on: app.suggestion.read().is_enabled,
                onchange: move |is_on| run(suggestion::enable(app, is_on)),
            }
        },
        Special::ForgetLanguages => rsx! {
            button {
                class: "header-btn",
                onclick: move |_| run(suggestion::forget_choices(app)),
                "Reset"
            }
        },
        Special::SyncHardware => rsx! { SyncHardware { label } },
        Special::EncodingPreset => rsx! { EncodingPreset { label } },
        Special::ManagePresets => rsx! {
            button {
                class: "header-btn",
                onclick: move |_| app.dialog.set(Some(Dialog::Preset)),
                "Manage presets"
            }
        },
        Special::WebhookHeaders => {
            let path = "notifications.webhookHeaders";
            let settings = app.settings.read();
            let headers = settings.get(path).as_object().into_iter().flatten();
            let lines: Vec<_> = headers
                .map(|(name, value)| format!("{name}: {}", value.as_str().unwrap_or_default()))
                .collect();
            rsx! {
                textarea {
                    class: "form-input",
                    "aria-label": label,
                    rows: 3,
                    initial_value: lines.join("\n"),
                    oninput: move |event| change(app, path, headers_of(&event.value())),
                }
            }
        }
        Special::TestWebhook => rsx! {
            button {
                class: "header-btn",
                onclick: move |_| run(test_webhook(app)),
                "Test webhook"
            }
        },
    }
}

/// One header per line, as `Name: value`.
fn headers_of(text: &str) -> Value {
    let headers = text.lines().filter_map(|line| line.split_once(':'));
    let headers = headers.map(|(name, value)| (name.trim().to_owned(), json!(value.trim())));
    Value::Object(headers.filter(|(name, _)| !name.is_empty()).collect())
}

async fn test_webhook(app: App) {
    if !save_changes(app).await {
        return;
    }
    let address = app
        .settings
        .peek()
        .text("notifications.webhookUrl")
        .to_owned();
    match http::post("/api/v1/config/webhook/test", json!({"url": address})).await {
        Ok(_) => app.succeed("Webhook test sent"),
        Err(failure) => app.fail_because("Webhook test failed", failure),
    }
}

#[derive(Clone, PartialEq, serde::Deserialize)]
struct Accelerator {
    value: String,
    label: String,
}

/// The accelerators that FFmpeg supports, with the graphics cards that the container can use.
#[component]
fn SyncHardware(label: &'static str) -> Element {
    const PATH: &str = "download.syncHwAccel";
    let app = use_app();
    let found = use_resource(|| http::get::<Vec<Accelerator>>("/api/v1/hardware/accelerators"));
    let settings = app.settings.read();
    let saved = Some(settings.text(PATH))
        .filter(|saved| !saved.is_empty())
        .unwrap_or("none");
    let found = found
        .read()
        .as_ref()
        .and_then(|found| found.clone().ok())
        .unwrap_or_default();
    let is_missing = found.iter().all(|choice| choice.value != saved);
    rsx! {
        select {
            class: "form-select",
            "aria-label": label,
            onchange: move |event| change(app, PATH, json!(event.value())),
            for choice in found {
                option {
                    key: "{choice.value}",
                    value: "{choice.value}",
                    selected: choice.value == saved,
                    "{choice.label}"
                }
            }
            if is_missing {
                option { value: "{saved}", selected: true,
                    if saved == "none" {
                        "None"
                    } else {
                        "{saved} (saved — not currently available)"
                    }
                }
            }
        }
    }
}

/// The names of all presets. The dialog for them loads this again after a change.
pub static PRESETS: GlobalSignal<Vec<String>> = Signal::global(Vec::new);

pub async fn load_presets(app: App) {
    match http::get("/api/v1/encoding/presets").await {
        Ok(names) => *PRESETS.write() = names,
        Err(failure) => app.fail_because("Presets were not loaded", failure),
    }
}

#[component]
fn EncodingPreset(label: &'static str) -> Element {
    const PATH: &str = "download.encodingPreset";
    let app = use_app();
    use_hook(|| run(load_presets(app)));
    let settings = app.settings.read();
    let saved = settings.text(PATH);
    let is_missing = !saved.is_empty() && PRESETS.read().iter().all(|name| name != saved);
    rsx! {
        select {
            class: "form-select",
            "aria-label": label,
            onchange: move |event| change(app, PATH, json!(event.value())),
            option { value: "", selected: saved.is_empty(), "None" }
            if is_missing {
                option { value: "{saved}", selected: true, "{saved}" }
            }
            for name in PRESETS.read().iter() {
                option { key: "{name}", value: "{name}", selected: name == saved, "{name}" }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn no_tab_has_a_setting_twice() {
        for tab in APPLICATION.iter().chain(CRUNCHYROLL) {
            let paths = tab.paths();
            let different: HashSet<_> = paths.iter().collect();
            assert_eq!(different.len(), paths.len(), "{tab:?}");
            assert!(
                paths.iter().all(|path| path.split('.').count() == 2),
                "{tab:?}"
            );
        }
    }

    #[test]
    fn whole_numbers_are_sent_without_a_fraction() {
        assert_eq!(whole(10.0), json!(10));
        assert_eq!(whole(0.5), json!(0.5));
    }

    #[test]
    fn webhook_headers_are_read_line_by_line() {
        let headers = headers_of("Authorization: Bearer a:b\nno header\n: nameless\nX-One:1");
        assert_eq!(
            headers,
            json!({"Authorization": "Bearer a:b", "X-One": "1"})
        );
    }
}
