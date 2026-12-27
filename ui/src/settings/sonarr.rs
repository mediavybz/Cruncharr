//! The connection to Sonarr, and what became of the shows sent to it.

use dioxus::prelude::*;
use futures_util::future::try_join;
use serde::Deserialize;
use serde_json::{json, Value};

use super::change;
use super::fields::{SONARR_CONNECTION, SONARR_FOLDER};
use super::page::{frame, row, SettingRow};
use crate::app::{use_app, App};
use crate::browser::pause;
use crate::icons::{self, icon};
use crate::widgets::Switch;
use crate::{format, http};

const ENABLED: &str = "sonarr.enabled";
const PROFILE: &str = "sonarr.qualityProfileId";
const FOLDER: &str = "sonarr.rootFolderPath";
const NUMBERING: &str = "sonarr.useSonarrNumbering";
/// Stands for a saved key, which the server does not show.
const SAVED_KEY: &str = "[configured]";
const NEXT_LOOK: u32 = 60_000;

/// Every setting on the tab.
pub fn paths() -> Vec<&'static str> {
    let connection = SONARR_CONNECTION.iter().chain([&SONARR_FOLDER]);
    let mut paths: Vec<_> = connection.filter_map(|row| row.field.path()).collect();
    paths.extend([ENABLED, PROFILE, FOLDER, NUMBERING]);
    paths
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Options {
    quality_profiles: Vec<Profile>,
    root_folders: Vec<Folder>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
struct Profile {
    id: i64,
    name: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
struct Folder {
    path: String,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Request {
    title: String,
    status: String,
    last_error: Option<String>,
    episode_file_count: usize,
    episode_count: usize,
    pending_episodes: usize,
    pending_imports: usize,
}

impl Request {
    fn progress(&self) -> String {
        let files = format::count(self.episode_count, "file");
        let mut text = format!("{} of {files}", self.episode_file_count);
        for (count, noun) in [
            (self.pending_episodes, "episode"),
            (self.pending_imports, "import"),
        ] {
            if count > 0 {
                text += &format!(" · {} pending", format::count(count, noun));
            }
        }
        text
    }
}

#[component]
pub fn Sonarr() -> Element {
    let app = use_app();
    let is_enabled = app.settings.read().is_on(ENABLED);
    let mut known = use_resource(|| {
        try_join(
            http::get::<Options>("/api/v1/sonarr/options"),
            http::get::<Vec<Request>>("/api/v1/sonarr/requests"),
        )
    });
    use_future(move || async move {
        loop {
            pause(NEXT_LOOK).await;
            known.restart();
        }
    });
    let known_now = known.read();
    let options = known_now
        .as_ref()
        .and_then(|known| known.as_ref().ok())
        .map(|(options, _)| options);
    let requests = match &*known_now {
        None => rsx! { div { class: "setting-note", "Loading Sonarr request status…" } },
        Some(Err(failure)) => rsx! { "{failure}" },
        Some(Ok((_, requests))) if requests.is_empty() => {
            rsx! { div { class: "setting-note", "No Sonarr requests yet." } }
        }
        Some(Ok((_, requests))) => rsx! {
            for request in requests {
                div { key: "{request.title}", class: "row-item",
                    div { class: "row-text",
                        div { class: "row-title", "{request.title}" }
                        if let Some(error) = &request.last_error {
                            div { class: "text-error", "{error}" }
                        } else {
                            div { class: "hint", "{request.status}" }
                        }
                    }
                    div { class: "hint", {request.progress()} }
                }
            }
        },
    };
    let switch = |label: &str, path: &'static str, disabled: bool| {
        rsx! {
            Switch {
                label,
                is_label_hidden: true,
                is_on: app.settings.read().is_on(path),
                disabled,
                onchange: move |is_on: bool| change(app, path, json!(is_on)),
            }
        }
    };
    let connection = rsx! {
        if !is_enabled {
            div { class: "notice error",
                strong { "Sonarr is disabled." }
                " The settings below — including "
                em { "Use TVDB Numbering" }
                " — do nothing until you enable Sonarr, fill in Host / Port / API Key, and "
                em { "Test connection" }
                " succeeds. With Sonarr off, filenames use Crunchyroll's own numbering and titles."
            }
        }
        {row(
            "Enabled",
            "Connect to a Sonarr server so the options below can use its data",
            switch("Enabled", ENABLED, false),
        )}
        for row in SONARR_CONNECTION {
            SettingRow { key: "{row.label}", row }
        }
        {row(
            "Quality Profile for New Sonarr Series",
            "Automatic uses the most common profile in the current Sonarr library.",
            profiles(app, options),
        )}
        {row(
            "Root Folder for New Sonarr Series",
            "Automatic uses the folder containing the most existing Sonarr series.",
            folders(app, options),
        )}
        SettingRow { row: &SONARR_FOLDER }
        div { class: "setting-row",
            div {
                div { class: "setting-label", "Use Sonarr Naming / TVDB Numbering" }
                div { class: "setting-desc",
                    "Use the matched Sonarr series path/title, naming replacements, season-folder \
                     format, TVDB season/episode numbers, and Sonarr episode title. If a saved Sonarr \
                     match is temporarily unavailable, the download retries instead of writing a \
                     differently named fallback."
                    if !is_enabled {
                        " "
                        span { class: "text-error",
                            "Requires Sonarr to be enabled and connected above."
                        }
                    }
                }
            }
            {switch("Use Sonarr Naming / TVDB Numbering", NUMBERING, !is_enabled)}
        }
        ConnectionTest {}
    };
    let requests = rsx! {
        div { class: "setting-row",
            div { class: "setting-desc",
                "Counts are Sonarr's files out of its episodes for each show."
            }
            button { class: "header-btn", onclick: move |_| known.restart(),
                {icon(icons::REFRESH)}
                " Refresh status"
            }
        }
        div { class: "row-list", role: "status", {requests} }
    };
    rsx! {
        {frame("Sonarr Settings", "Sonarr integration", connection)}
        {frame(
            "Sonarr Requests",
            "Import progress of the shows Cruncharr sent to Sonarr",
            requests,
        )}
    }
}

/// `options` are missing until Sonarr has answered.
fn profiles(app: App, options: Option<&Options>) -> Element {
    let saved = app.settings.read().number(PROFILE).unwrap_or_default() as i64;
    let profiles = options
        .map(|options| options.quality_profiles.as_slice())
        .unwrap_or_default();
    let is_listed = saved == 0 || profiles.iter().any(|profile| profile.id == saved);
    let missing = if options.is_some() {
        "Saved profile unavailable"
    } else {
        "Saved profile"
    };
    rsx! {
        select {
            class: "form-select",
            "aria-label": "Quality Profile for New Sonarr Series",
            onchange: move |event| {
                change(app, PROFILE, json!(event.value().parse::<i64>().unwrap_or_default()));
            },
            option { value: "0", selected: saved == 0, "Automatic" }
            for profile in profiles {
                option {
                    key: "{profile.id}",
                    value: "{profile.id}",
                    selected: profile.id == saved,
                    "{profile.name}"
                }
            }
            if !is_listed {
                option { value: "{saved}", selected: true, "{missing}" }
            }
        }
    }
}

fn folders(app: App, options: Option<&Options>) -> Element {
    let settings = app.settings.read();
    let saved = settings.text(FOLDER);
    let folders = options
        .map(|options| options.root_folders.as_slice())
        .unwrap_or_default();
    let is_listed = saved.is_empty() || folders.iter().any(|folder| folder.path == saved);
    let missing = if options.is_some() {
        "Saved folder unavailable"
    } else {
        saved
    };
    rsx! {
        select {
            class: "form-select",
            "aria-label": "Root Folder for New Sonarr Series",
            onchange: move |event| change(app, FOLDER, json!(event.value())),
            option { value: "", selected: saved.is_empty(), "Automatic" }
            for folder in folders {
                option {
                    key: "{folder.path}",
                    value: "{folder.path}",
                    selected: folder.path == saved,
                    "{folder.path}"
                }
            }
            if !is_listed {
                option { value: "{saved}", selected: true, "{missing}" }
            }
        }
    }
}

/// Tests what is in the fields, saved or not.
#[component]
fn ConnectionTest() -> Element {
    let app = use_app();
    let mut result = use_signal(|| None::<Result<String, String>>);
    let mut is_testing = use_signal(|| false);
    let test = move |_| async move {
        is_testing.set(true);
        let answer = test_connection(app).await;
        match &answer {
            Ok(text) => app.succeed(text),
            Err(reason) => app.fail(reason),
        }
        result.set(Some(answer));
        is_testing.set(false);
    };
    let button = rsx! {
        button {
            class: "header-btn",
            disabled: is_testing(),
            onclick: test,
            if is_testing() { "Testing..." } else { "Test connection" }
        }
    };
    rsx! {
        {row("Connection", "Verify host, port and API key against your Sonarr server", button)}
        if is_testing() {
            div { class: "setting-row",
                div { class: "info-line", "Testing connection..." }
            }
        } else if let Some(result) = result.read().as_ref() {
            div { class: "setting-row",
                match result {
                    Ok(text) => rsx! {
                        div { class: "info-line text-success", {icon(icons::CHECK)} " " span { "{text}" } }
                    },
                    Err(reason) => rsx! {
                        div { class: "info-line text-error", {icon(icons::ERROR)} " " span { "{reason}" } }
                    },
                }
            }
        }
    }
}

async fn test_connection(app: App) -> Result<String, String> {
    let wanted = {
        let settings = app.settings.peek();
        let mut wanted = json!({
            "host": settings.text("sonarr.host"),
            "port": settings.number("sonarr.port").unwrap_or_default() as i64,
            "useSsl": settings.is_on("sonarr.useSsl"),
            "urlBase": settings.text("sonarr.urlBase"),
        });
        let key = settings.text("sonarr.apiKey");
        // Without a key the server uses the saved one.
        if !key.is_empty() && key != SAVED_KEY {
            wanted["apiKey"] = json!(key);
        }
        wanted
    };
    let text = |answer: &Value, otherwise: &str| {
        let given = answer["message"].as_str().filter(|text| !text.is_empty());
        given.unwrap_or(otherwise).to_owned()
    };
    match http::post("/api/v1/config/sonarr/test", wanted).await {
        Ok(answer) if answer["success"] == true => Ok(text(&answer, "Connected.")),
        Ok(answer) => Err(text(&answer, "Connection failed.")),
        Err(failure) => Err(failure.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_say_how_many_files_are_still_missing() {
        let mut request = Request {
            episode_count: 12,
            episode_file_count: 3,
            ..Request::default()
        };
        assert_eq!(request.progress(), "3 of 12 files");
        request.pending_episodes = 1;
        request.pending_imports = 2;
        assert_eq!(
            request.progress(),
            "3 of 12 files · 1 episode pending · 2 imports pending"
        );
    }
}
