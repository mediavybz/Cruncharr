//! Colours and background as chosen in the settings.

use dioxus::prelude::*;
use wasm_bindgen::JsCast;
use web_sys::HtmlElement;

use crate::app::use_app;
use crate::browser;
use crate::http;
use crate::settings::Settings;
use crate::widgets::ProtectedPicture;

/// The colour of Crunchyroll stands for "no own colour": each theme has one that suits it.
pub const DEFAULT_ACCENT: &str = "#F47521";
const ACCENT_NAMES: [&str; 7] = [
    "--accent",
    "--title-color",
    "--accent-soft",
    "--accent-fill",
    "--accent-fill-hover",
    "--accent-grad",
    "--on-accent",
];

/// The names in the settings, and what the style sheet calls them. Dark is what it does without.
pub const THEMES: [(&str, &str); 8] = [
    ("System", "system"),
    ("Dark", ""),
    ("Light", "light"),
    ("AMOLED", "amoled"),
    ("Cinematic", "cinematic"),
    ("Nebula", "nebula"),
    ("Seerr", "seerr"),
    ("Sonarr", "sonarr"),
];

pub fn apply(settings: &Settings) {
    let Some(root) = browser::document().document_element() else {
        return;
    };
    let chosen = settings.text("appearance.theme");
    let chosen = if chosen.is_empty() { "System" } else { chosen };
    let theme = THEMES.iter().find(|(name, _)| *name == chosen);
    let _ = match theme
        .map(|(_, attribute)| *attribute)
        .filter(|name| !name.is_empty())
    {
        Some(name) => root.set_attribute("data-theme", name),
        None => root.remove_attribute("data-theme"),
    };
    let style = root.unchecked_into::<HtmlElement>().style();
    for name in ACCENT_NAMES {
        let _ = style.remove_property(name);
    }
    for (name, value) in accent(settings.text("appearance.accentColor")) {
        let _ = style.set_property(name, &value);
    }
}

/// The own colour, and the colours made from it.
fn accent(color: &str) -> Vec<(&'static str, String)> {
    let Some(rgb) = parts(color).filter(|_| !color.eq_ignore_ascii_case(DEFAULT_ACCENT)) else {
        return Vec::new();
    };
    let [red, green, blue] = rgb;
    let clear = |share: f64| format!("rgba({red}, {green}, {blue}, {share})");
    let ink = if brightness(rgb) > 0.179 {
        "#0a0a0a"
    } else {
        "#ffffff"
    };
    let gradient = format!("linear-gradient(135deg, {color}, {})", clear(0.78));
    let values = [
        color.to_owned(),
        color.to_owned(),
        clear(0.16),
        color.to_owned(),
        clear(0.85),
        gradient,
        ink.to_owned(),
    ];
    ACCENT_NAMES.into_iter().zip(values).collect()
}

fn parts(color: &str) -> Option<[u8; 3]> {
    let digits = color
        .strip_prefix('#')
        .filter(|digits| digits.len() == 6 && digits.is_ascii())?;
    let part = |at: usize| u8::from_str_radix(&digits[at..at + 2], 16).ok();
    Some([part(0)?, part(2)?, part(4)?])
}

/// The relative luminance of WCAG, to find out whether black or white is easier to read on it.
fn brightness(rgb: [u8; 3]) -> f64 {
    let [red, green, blue] = rgb.map(|part| {
        let part = f64::from(part) / 255.0;
        if part <= 0.03928 {
            part / 12.92
        } else {
            ((part + 0.055) / 1.055).powf(2.4)
        }
    });
    0.2126 * red + 0.7152 * green + 0.0722 * blue
}

#[component]
pub fn Background() -> Element {
    let app = use_app();
    let settings = app.settings.read();
    let path = settings.text("appearance.backgroundImagePath");
    if path.is_empty() {
        return rsx! {};
    }
    let source = format!("/api/v1/config/background?path={}", http::part(path));
    let opacity = settings
        .number("appearance.backgroundImageOpacity")
        .unwrap_or(0.5);
    let blur = settings
        .number("appearance.backgroundImageBlurRadius")
        .unwrap_or(10.0);
    rsx! {
        div {
            id: "custom-background",
            "aria-hidden": "true",
            style: "opacity: {opacity}; filter: blur({blur}px);",
            if http::api_key().is_some() {
                ProtectedPicture { key: "{source}", source: source.clone(), onbroken: |_| {} }
            } else {
                img { src: source, alt: "" }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn value(color: &str, name: &str) -> String {
        let values = accent(color);
        values
            .into_iter()
            .find(|(known, _)| *known == name)
            .unwrap_or_default()
            .1
    }

    #[test]
    fn an_own_colour_also_changes_the_colours_made_from_it() {
        assert_eq!(value("#336699", "--accent"), "#336699");
        assert_eq!(
            value("#336699", "--accent-soft"),
            "rgba(51, 102, 153, 0.16)"
        );
        assert_eq!(
            value("#336699", "--accent-grad"),
            "linear-gradient(135deg, #336699, rgba(51, 102, 153, 0.78))"
        );
    }

    #[test]
    fn text_on_the_colour_is_readable() {
        assert_eq!(value("#FFE066", "--on-accent"), "#0a0a0a");
        assert_eq!(value("#1A237E", "--on-accent"), "#ffffff");
    }

    #[test]
    fn the_default_or_an_odd_colour_leaves_the_theme_alone() {
        for color in ["#f47521", "", "red", "#12345", "#ééé"] {
            assert!(accent(color).is_empty(), "{color}");
        }
    }
}
