//! The settings of the server. The page keeps a copy, and saves changes shortly after they are made.

mod fields;
mod page;
mod presets;
mod scheduler;
mod sonarr;
mod streams;

use std::collections::BTreeMap;

use dioxus::prelude::*;
use serde_json::{json, Map, Value};

pub use fields::VIDEO_QUALITIES;
pub use page::SettingsPage;
pub use presets::PresetDialog;

use crate::app::App;
use crate::browser::{pause, run};
use crate::http;

const LONGEST_LOAD: u32 = 10_000;
const TRIES: u32 = 5;
const NEXT_TRY: u32 = 3_000;
/// Saves once the user stops typing for this long.
const PAUSE_IN_TYPING: u32 = 500;

/// Settings are named by section and name, such as `general.logMode`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Settings {
    known: Value,
    /// Not saved yet. The page already shows them.
    changed: BTreeMap<String, Value>,
    /// The changes that could not be saved the last time.
    refused: BTreeMap<String, Value>,
    edits: u32,
    is_saving: bool,
}

impl Settings {
    pub fn is_loaded(&self) -> bool {
        !self.known.is_null()
    }

    pub fn get(&self, path: &str) -> &Value {
        const NOTHING: &Value = &Value::Null;
        let known = || {
            path.split('.')
                .try_fold(&self.known, |part, name| part.get(name))
        };
        self.changed.get(path).or_else(known).unwrap_or(NOTHING)
    }

    /// Certainly on. A setting that is not known yet is neither on nor off.
    pub fn is_on(&self, path: &str) -> bool {
        *self.get(path) == true
    }

    pub fn is_off(&self, path: &str) -> bool {
        *self.get(path) == false
    }

    pub fn text(&self, path: &str) -> &str {
        self.get(path).as_str().unwrap_or_default()
    }

    pub fn number(&self, path: &str) -> Option<f64> {
        self.get(path).as_f64()
    }

    pub fn list(&self, path: &str) -> Vec<String> {
        let items = self.get(path).as_array().into_iter().flatten();
        items
            .filter_map(|item| item.as_str().map(Into::into))
            .collect()
    }

    /// Takes over what is saved already. Before the settings are loaded there is no need to.
    pub fn set(&mut self, path: &str, value: Value) {
        if !self.is_loaded() {
            return;
        }
        if let Some((section, name)) = path.split_once('.') {
            self.known[section][name] = value;
        }
    }
}

/// The changes as the server takes them: names in their sections.
fn request(changed: &BTreeMap<String, Value>) -> Value {
    let mut sections = Map::new();
    for (path, value) in changed {
        if let Some((section, name)) = path.split_once('.') {
            let section = sections.entry(section).or_insert_with(|| json!({}));
            section[name] = value.clone();
        }
    }
    Value::Object(sections)
}

/// Loads the settings, and tries again for a while if the server does not answer. Returns whether
/// fields that are shown already have to be made anew.
pub async fn load(mut app: App) -> bool {
    for attempt in 1..=TRIES {
        match http::get_within::<Value>("/api/v1/config", LONGEST_LOAD).await {
            Ok(settings) => {
                // Set if the saved settings cannot be read. The server then refuses to replace them.
                let problem = settings["loadError"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned();
                let is_first = !app.settings.peek().is_loaded();
                let is_news = app.settings.peek().known != settings;
                // What the user is changing right now stays.
                let is_editing = !app.settings.peek().changed.is_empty();
                app.settings.write().known = settings;
                app.is_connected.set(Some(true));
                if is_first && !problem.is_empty() {
                    app.fail(problem);
                }
                return is_news && !is_first && !is_editing;
            }
            Err(failure) => app.fail_because("Settings were not loaded", failure),
        }
        app.is_connected.set(Some(false));
        if attempt < TRIES {
            pause(NEXT_TRY).await;
        }
    }
    false
}

/// Shows a change at once, and saves it after a pause.
pub fn change(mut app: App, path: &str, value: Value) {
    if *app.settings.peek().get(path) == value {
        return;
    }
    let edit = {
        let mut settings = app.settings.write();
        settings.changed.insert(path.to_owned(), value);
        settings.edits += 1;
        settings.edits
    };
    run(async move {
        pause(PAUSE_IN_TYPING).await;
        if app.settings.peek().edits == edit {
            save_changes(app).await;
        }
    });
}

/// Saves what is not saved yet. Returns false if the user should stay and correct it. They are told
/// once; after that, the change is given up, so that they are never locked in here.
pub async fn save_before_leaving(mut app: App) -> bool {
    let is_hopeless = {
        let settings = app.settings.peek();
        !settings.changed.is_empty() && settings.changed == settings.refused
    };
    if is_hopeless {
        let mut settings = app.settings.write();
        settings.changed.clear();
        settings.refused.clear();
        return true;
    }
    save_changes(app).await
}

/// Whether everything is saved. One request at a time, so an older one cannot win.
pub async fn save_changes(mut app: App) -> bool {
    while app.settings.peek().is_saving {
        pause(50).await;
    }
    let sent = app.settings.peek().changed.clone();
    if sent.is_empty() {
        return true;
    }
    app.settings.write().is_saving = true;
    let answer = http::post("/api/v1/config", request(&sent)).await;
    // The server may have corrected a value.
    let saved = match &answer {
        Ok(_) => http::get::<Value>("/api/v1/config").await.ok(),
        Err(_) => None,
    };
    {
        let mut settings = app.settings.write();
        settings.is_saving = false;
        settings.refused = match &answer {
            Ok(_) => BTreeMap::new(),
            Err(_) => sent.clone(),
        };
        if let Some(saved) = saved {
            settings.known = saved;
            settings
                .changed
                .retain(|path, value| sent.get(path) != Some(value));
        }
    }
    match answer {
        Ok(_) => app.succeed("Settings saved"),
        Err(ref failure) => app.fail_because("Settings were not saved", failure),
    }
    answer.is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings() -> Settings {
        let known = json!({
            "general": {"logMode": true},
            "download": {"partSize": 10, "softSubs": ["en-US"], "videoTitle": "a"},
        });
        Settings {
            known,
            ..Settings::default()
        }
    }

    #[test]
    fn a_change_shows_before_it_is_saved() {
        let mut settings = settings();
        assert!(settings.is_on("general.logMode"));
        settings
            .changed
            .insert("general.logMode".into(), json!(false));
        assert!(settings.is_off("general.logMode"));
        assert_eq!(settings.list("download.softSubs"), ["en-US"]);
        assert_eq!(settings.number("download.partSize"), Some(10.0));
    }

    #[test]
    fn unknown_settings_are_neither_on_nor_off() {
        let settings = Settings::default();
        assert!(!settings.is_on("general.logMode") && !settings.is_off("general.logMode"));
        assert_eq!(settings.text("general.tokenFilePath"), "");
        assert!(!settings.is_loaded());
    }

    #[test]
    fn only_changed_settings_are_sent() {
        let changed = BTreeMap::from([
            ("download.muxMp4".to_owned(), json!(true)),
            ("download.partSize".to_owned(), json!(5)),
            ("queue.autoDownload".to_owned(), json!(true)),
        ]);
        let expected = json!({
            "download": {"muxMp4": true, "partSize": 5},
            "queue": {"autoDownload": true},
        });
        assert_eq!(request(&changed), expected);
    }
}
