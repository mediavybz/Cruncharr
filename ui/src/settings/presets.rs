//! The dialog for presets that encode finished downloads again.

use dioxus::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::page::load_presets;
use crate::app::use_app;
use crate::browser::pause;
use crate::dialogs::Frame;
use crate::http;
use crate::icons;
use crate::widgets::IconButton;

/// The command follows once the user stops typing for this long.
const PAUSE_IN_TYPING: u32 = 150;

const RESOLUTIONS: [(&str, &str); 31] = [
    ("", "Keep source resolution"),
    ("3840:2160", "4K exact (3840:2160)"),
    ("-2:2160", "4K keep AR (-2:2160)"),
    ("3440:1440", "UWQHD exact (3440:1440)"),
    ("2560:1440", "1440p exact (2560:1440)"),
    ("-2:1440", "1440p keep AR (-2:1440)"),
    ("2560:1080", "UW FHD exact (2560:1080)"),
    ("2160:1080", "2:1 exact (2160:1080)"),
    ("1920:1080", "1080p exact (1920:1080)"),
    ("-2:1080", "1080p keep AR (-2:1080)"),
    ("1920:800", "Cinema exact (1920:800)"),
    ("1600:900", "900p exact (1600:900)"),
    ("1366:768", "768p exact (1366:768)"),
    ("1280:960", "SXGA exact (1280:960)"),
    ("1280:720", "720p exact (1280:720)"),
    ("-2:720", "720p keep AR (-2:720)"),
    ("1024:576", "576p exact (1024:576)"),
    ("-2:576", "576p keep AR (-2:576)"),
    ("960:540", "540p exact (960:540)"),
    ("-2:540", "540p keep AR (-2:540)"),
    ("854:480", "480p exact (854:480)"),
    ("-2:480", "480p keep AR (-2:480)"),
    ("800:600", "SVGA exact (800:600)"),
    ("768:432", "432p exact (768:432)"),
    ("-2:432", "432p keep AR (-2:432)"),
    ("720:480", "NTSC exact (720:480)"),
    ("704:576", "PAL exact (704:576)"),
    ("640:360", "360p exact (640:360)"),
    ("-2:360", "360p keep AR (-2:360)"),
    ("426:240", "240p exact (426:240)"),
    ("-2:240", "240p keep AR (-2:240)"),
];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Preset {
    preset_name: String,
    codec: String,
    resolution: String,
    frame_rate: String,
    crf: i32,
    additional_parameters: Vec<String>,
    #[serde(skip_serializing)]
    built_in: bool,
}

impl Default for Preset {
    fn default() -> Self {
        Self {
            preset_name: String::new(),
            codec: String::new(),
            resolution: String::new(),
            frame_rate: String::new(),
            crf: 28,
            additional_parameters: vec!["-map 0".into()],
            built_in: false,
        }
    }
}

impl Preset {
    /// As the server should get it, without blanks around the texts.
    fn trimmed(&self) -> Self {
        let trim = |text: &String| text.trim().to_owned();
        let parameters = self.additional_parameters.iter().map(trim);
        Self {
            preset_name: trim(&self.preset_name),
            codec: trim(&self.codec),
            resolution: self.resolution.clone(),
            frame_rate: trim(&self.frame_rate),
            crf: self.crf,
            additional_parameters: parameters.filter(|line| !line.is_empty()).collect(),
            built_in: false,
        }
    }
}

fn command(answer: &Value) -> String {
    let arguments = answer["arguments"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str);
    let quoted = arguments.map(|argument| {
        let has_blank = argument.contains(char::is_whitespace);
        if has_blank {
            json!(argument).to_string()
        } else {
            argument.to_owned()
        }
    });
    std::iter::once("ffmpeg".to_owned())
        .chain(quoted)
        .collect::<Vec<_>>()
        .join(" ")
}

#[component]
pub fn PresetDialog() -> Element {
    let app = use_app();
    let mut preset = use_signal(Preset::default);
    // The preset the form was filled with, and a number that is new each time it is filled.
    let mut opened = use_signal(|| (String::new(), 0));
    let mut presets = use_resource(|| http::get::<Vec<Preset>>("/api/v1/encoding/presets/all"));
    // A change drops the request for the text before it.
    let preview = use_resource(move || {
        let mut preset = preset.read().trimmed();
        if preset.preset_name.is_empty() {
            preset.preset_name = "Preview".into();
        }
        async move {
            pause(PAUSE_IN_TYPING).await;
            match http::post("/api/v1/encoding/preview", json!(preset)).await {
                Ok(answer) => command(&answer),
                Err(failure) => failure.to_string(),
            }
        }
    });
    let mut fill = move |with: Preset| {
        let number = opened.peek().1 + 1;
        opened.set((with.preset_name.clone(), number));
        let name = if with.built_in {
            format!("{} (custom)", with.preset_name)
        } else {
            with.preset_name.clone()
        };
        preset.set(Preset {
            preset_name: name,
            built_in: false,
            ..with
        });
    };
    let save = move |_| async move {
        let wanted = preset.peek().trimmed();
        if wanted.preset_name.is_empty() {
            app.fail("Preset name required");
            return;
        }
        match http::post("/api/v1/encoding/presets", json!(wanted)).await {
            Ok(_) => {
                app.succeed("Preset saved");
                opened.write().0 = wanted.preset_name;
                presets.restart();
                load_presets(app).await;
            }
            Err(failure) => app.fail_because("Save failed", failure),
        }
    };
    let delete = move |name: String| {
        spawn(async move {
            let path = format!("/api/v1/encoding/presets/{}", http::part(&name));
            match http::delete(&path).await {
                Ok(_) => {
                    app.succeed("Preset deleted");
                    if opened.peek().0 == name {
                        fill(Preset::default());
                    }
                    presets.restart();
                    load_presets(app).await;
                }
                Err(failure) => app.fail_because("Delete failed", failure),
            }
        });
    };
    let list = match &*presets.read() {
        None => rsx! { div { class: "hint", "Loading…" } },
        Some(Err(_)) => rsx! { div { class: "text-error", "Failed to load presets" } },
        Some(Ok(presets)) if presets.is_empty() => {
            rsx! { div { class: "hint", "No custom presets yet." } }
        }
        Some(Ok(presets)) => rsx! {
            for preset in presets.iter().cloned() {
                div { key: "{preset.preset_name}", class: "row-item",
                    button {
                        r#type: "button",
                        class: "row-text row-link",
                        onclick: {
                            let preset = preset.clone();
                            move |_| fill(preset.clone())
                        },
                        "{preset.preset_name}"
                        if preset.built_in { " (built-in)" }
                    }
                    if !preset.built_in {
                        IconButton {
                            class: "danger",
                            symbol: icons::TRASH,
                            title: "Delete preset",
                            onclick: {
                                let name = preset.preset_name.clone();
                                move |_| delete(name.clone())
                            },
                        }
                    }
                }
            }
        },
    };
    let footer = rsx! {
        button { class: "header-btn", onclick: move |_| app.close_dialog(), "Close" }
        button { class: "header-btn", onclick: move |_| fill(Preset::default()), "New preset" }
        button { class: "header-btn primary", onclick: save, "Save preset" }
    };
    rsx! {
        Frame { title: "Encoding Presets", footer,
            div { class: "preset-editor",
                div {
                    div { class: "card-title", "Presets" }
                    div { class: "row-list", {list} }
                }
                for number in [opened.read().1] {
                    PresetForm { key: "{number}", preset,
                        label { class: "form-label", "Generated FFmpeg command" }
                        div { class: "code-block", {preview.read().clone()} }
                    }
                }
            }
        }
    }
}

#[component]
fn PresetForm(preset: Signal<Preset>, children: Element) -> Element {
    let shown = preset.read();
    let known = RESOLUTIONS
        .iter()
        .any(|(value, _)| *value == shown.resolution);
    let own = (!known).then(|| shown.resolution.clone());
    type Part = fn(&mut Preset) -> &mut String;
    let text = |label: &str, example: &str, value: &str, part: Part| {
        rsx! {
            label { class: "form-label", "{label}" }
            input {
                class: "form-input",
                "aria-label": label,
                placeholder: example,
                initial_value: value,
                oninput: move |event| *part(&mut preset.write()) = event.value(),
            }
        }
    };
    rsx! {
        div { class: "preset-form",
            {text("Preset name", "H.265 1080p", &shown.preset_name, |preset| &mut preset.preset_name)}
            {text("Codec", "libx265", &shown.codec, |preset| &mut preset.codec)}
            div { class: "setting-desc",
                "Leave empty to provide the encoding options through Additional Parameters only."
            }
            label { class: "form-label", "Resolution" }
            select {
                class: "form-select",
                "aria-label": "Resolution",
                onchange: move |event| preset.write().resolution = event.value(),
                for (value, name) in RESOLUTIONS {
                    option { value, selected: value == shown.resolution, "{name}" }
                }
                if let Some(own) = own {
                    option { value: "{own}", selected: true, "{own}" }
                }
            }
            {text("Frame rate", "24000/1001", &shown.frame_rate, |preset| &mut preset.frame_rate)}
            label { class: "form-label", "Quality (CRF / CQ / QP; -1 = encoder default)" }
            input {
                class: "form-input",
                r#type: "number",
                "aria-label": "Quality",
                min: "-1",
                max: "63",
                initial_value: "{shown.crf}",
                oninput: move |event| {
                    if let Ok(quality) = event.value().parse() {
                        preset.write().crf = quality;
                    }
                },
            }
            label { class: "form-label", "Additional parameters" }
            textarea {
                class: "form-input",
                "aria-label": "Additional parameters",
                rows: 3,
                placeholder: "-map 0",
                initial_value: shown.additional_parameters.join("\n"),
                oninput: move |event| {
                    let lines = event.value().lines().map(str::to_owned).collect();
                    preset.write().additional_parameters = lines;
                },
            }
            div { class: "setting-desc", "One parameter (or flag + value) per line." }
            {children}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blank_lines_are_not_sent() {
        let parameters = [" -map 0 ", "", "-preset 5"].map(str::to_owned).to_vec();
        let preset = Preset {
            additional_parameters: parameters,
            ..Preset::default()
        };
        let sent = json!(preset.trimmed());
        assert_eq!(sent["additionalParameters"], json!(["-map 0", "-preset 5"]));
        assert!(sent.get("builtIn").is_none());
    }

    #[test]
    fn arguments_with_blanks_are_quoted() {
        let answer = json!({"arguments": ["-i", "a b.mkv", "-crf", "28"]});
        assert_eq!(command(&answer), "ffmpeg -i \"a b.mkv\" -crf 28");
    }
}
