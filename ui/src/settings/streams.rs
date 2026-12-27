//! The devices as which Cruncharr asks Crunchyroll for streams.

use dioxus::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::change;
use super::page::{frame, row};
use crate::app::use_app;
use crate::widgets::Switch;

pub struct Choice {
    pub path: &'static str,
    /// What the server uses if nothing else is chosen.
    default_path: &'static str,
    name: &'static str,
    is_optional: bool,
}

pub const ENDPOINTS: [Choice; 2] = [
    Choice {
        path: "crunchyroll.streamEndpoint",
        default_path: "crunchyroll.defaultStreamEndpoint",
        name: "Primary",
        is_optional: false,
    },
    Choice {
        path: "crunchyroll.streamEndpointSecondary",
        default_path: "crunchyroll.defaultStreamEndpointSecondary",
        name: "Secondary",
        is_optional: true,
    },
];

const DEVICES: [(&str, &str); 13] = [
    ("tv/android_tv", "Android TV"),
    ("android/phone", "Android Phone"),
    ("android/tablet", "Android Tablet"),
    ("tv/samsung", "Samsung TV"),
    ("tv/vidaa", "Vidaa TV"),
    ("web/firefox", "Firefox"),
    ("web/chrome", "Chrome"),
    ("web/edge", "Edge"),
    ("web/fallback", "Web Fallback"),
    ("console/switch", "Nintendo Switch"),
    ("console/ps4", "PlayStation 4"),
    ("console/ps5", "PlayStation 5"),
    ("console/xbox_one", "Xbox One"),
];

/// The server replaces an endpoint as a whole, so all of it is sent with each change. It sends
/// saved ones with capital letters.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Endpoint {
    #[serde(alias = "Endpoint")]
    endpoint: String,
    /// Empty stands for "unchanged": the server never shows it.
    #[serde(alias = "Authorization")]
    authorization: String,
    #[serde(alias = "UserAgent")]
    user_agent: String,
    #[serde(alias = "DeviceType")]
    device_type: String,
    #[serde(alias = "DeviceName")]
    device_name: String,
    #[serde(alias = "Video")]
    video: bool,
    #[serde(alias = "Audio")]
    audio: bool,
    #[serde(alias = "UseDefault")]
    use_default: bool,
}

impl Default for Endpoint {
    fn default() -> Self {
        Self {
            endpoint: String::new(),
            authorization: String::new(),
            user_agent: String::new(),
            device_type: String::new(),
            device_name: String::new(),
            video: true,
            audio: true,
            use_default: true,
        }
    }
}

type Part = fn(&mut Endpoint) -> &mut String;
const OWN_FIELDS: [(&str, &str, Part); 4] = [
    ("Auth", "Authorization", |endpoint| {
        &mut endpoint.authorization
    }),
    ("User-Agent", "User-Agent", |endpoint| {
        &mut endpoint.user_agent
    }),
    ("Device Type", "Device Type", |endpoint| {
        &mut endpoint.device_type
    }),
    ("Device Name", "Device Name", |endpoint| {
        &mut endpoint.device_name
    }),
];

#[component]
pub fn Streams() -> Element {
    frame(
        "Stream Endpoints",
        "Stream endpoint configuration",
        rsx! {
            EndpointRows { place: 0 }
            EndpointRows { place: 1 }
        },
    )
}

#[component]
fn EndpointRows(place: usize) -> Element {
    let app = use_app();
    let choice = &ENDPOINTS[place];
    let settings = app.settings.read();
    let read = |path| Endpoint::deserialize(settings.get(path)).unwrap_or_default();
    let (mut endpoint, mut default) = (read(choice.path), read(choice.default_path));
    // Changes one part and saves the endpoint.
    let edit = move |change_part: &dyn Fn(&mut Endpoint)| {
        let mut endpoint = {
            let settings = app.settings.peek();
            Endpoint::deserialize(settings.get(choice.path)).unwrap_or_default()
        };
        change_part(&mut endpoint);
        change(app, choice.path, json!(endpoint));
    };
    let label = |part: &str| format!("{} {part}", choice.name);
    let switch = |name: &str, is_on: bool, set: fn(&mut Endpoint, bool)| {
        let label = label(name);
        let control = rsx! {
            Switch {
                label: label.clone(),
                is_label_hidden: true,
                is_on,
                onchange: move |is_on| edit(&|endpoint| set(endpoint, is_on)),
            }
        };
        row(&label, "", control)
    };
    let uses_default = endpoint.use_default;
    let device = DEVICES.iter().find(|(id, _)| *id == endpoint.endpoint);
    let device = device.map_or(endpoint.endpoint.clone(), |(_, name)| (*name).to_owned());
    let own_fields = OWN_FIELDS.map(|(name, example, part)| {
        let default = part(&mut default).clone();
        let shown = match name {
            "Device Type" | "Device Name" if uses_default => device.clone(),
            _ if uses_default => default.clone(),
            _ => part(&mut endpoint).clone(),
        };
        let placeholder = if default.is_empty() {
            example.to_owned()
        } else {
            default
        };
        rsx! {
            // Made anew when the default is switched on or off, to show the other value.
            div {
                key: "{name}{uses_default}",
                class: if uses_default { "setting-row is-disabled" } else { "setting-row" },
                div {
                    div { class: "setting-label", {label(name)} }
                }
                input {
                    r#type: "text",
                    class: "form-input",
                    "aria-label": label(name),
                    disabled: uses_default,
                    placeholder,
                    initial_value: shown,
                    oninput: move |event| {
                        let text = event.value();
                        edit(&|endpoint| part(endpoint).clone_from(&text));
                    },
                }
            }
        }
    });
    let chosen = endpoint.endpoint.clone();
    let devices = rsx! {
        select {
            class: "form-select",
            "aria-label": label("Endpoint"),
            onchange: move |event| {
                let device = event.value();
                edit(&|endpoint| endpoint.endpoint.clone_from(&device));
            },
            if choice.is_optional {
                option { value: "", selected: chosen.is_empty(), "None" }
            }
            for (id, name) in DEVICES {
                option { value: id, selected: id == chosen, "{name}" }
            }
        }
    };
    rsx! {
        {row(&label("Endpoint"), "", devices)}
        {switch("Use Default", uses_default, |endpoint, is_on| endpoint.use_default = is_on)}
        for field in own_fields {
            {field}
        }
        {switch("Video", endpoint.video, |endpoint, is_on| endpoint.video = is_on)}
        {switch("Audio", endpoint.audio, |endpoint, is_on| endpoint.audio = is_on)}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_endpoints_are_read_with_capital_letters_too() {
        let saved = json!({"Endpoint": "web/chrome", "UseDefault": false, "Video": false});
        let endpoint = Endpoint::deserialize(&saved).unwrap();
        assert_eq!(endpoint.endpoint, "web/chrome");
        assert!(!endpoint.use_default && !endpoint.video && endpoint.audio);
        assert_eq!(json!(endpoint)["useDefault"], false);
    }
}
