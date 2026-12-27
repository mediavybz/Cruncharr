//! Parts that several pages use.

use dioxus::prelude::*;
use dioxus::web::WebEventExt;
use wasm_bindgen::JsCast;
use web_sys::{HtmlOptionElement, HtmlSelectElement};

use crate::app::use_app;
use crate::browser;
use crate::http;
use crate::icons::{self, icon, Symbol};
use crate::languages::LANGUAGES;
use crate::library::{Badge, LibraryBadge, SonarrBadge};

/// Pictures of Crunchyroll come through the server, which keeps them.
fn picture_address(address: &str) -> Option<String> {
    let lower = address.to_ascii_lowercase();
    if !["https:", "http:", "//", "data:image/"]
        .iter()
        .any(|start| lower.starts_with(start))
    {
        return None;
    }
    let host = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"));
    let host = host
        .and_then(|rest| rest.split('/').next())
        .unwrap_or_default();
    if host == "crunchyroll.com" || host.ends_with(".crunchyroll.com") {
        return Some(format!("/api/v1/images?url={}", http::part(address)));
    }
    Some(address.to_owned())
}

/// A picture, or an icon if there is none or it cannot be loaded.
#[component]
pub fn Artwork(address: String, #[props(default = icons::FILM)] placeholder: Symbol) -> Element {
    let mut broken = use_signal(String::new);
    let source = picture_address(&address).filter(|_| *broken.read() != address);
    let Some(source) = source else {
        return icon(placeholder);
    };
    if source.starts_with("/api/") && http::api_key().is_some() {
        return rsx! {
            for source in [source] {
                ProtectedPicture {
                    key: "{source}",
                    source,
                    onbroken: {
                        let address = address.clone();
                        move |_| broken.set(address.clone())
                    },
                }
            }
        };
    }
    rsx! {
        img {
            loading: "lazy",
            decoding: "async",
            src: source,
            alt: "",
            onerror: move |_| broken.set(address.clone()),
        }
    }
}

/// A browser cannot send the key for a picture, so the page loads it once it comes into view.
#[component]
pub fn ProtectedPicture(source: String, onbroken: EventHandler) -> Element {
    const NOTHING: &str = "data:image/gif;base64,R0lGODlhAQABAAD/ACwAAAAAAQABAAACADs=";
    let mut is_wanted = use_signal(|| false);
    let mut loaded = use_signal(|| None::<String>);
    use_drop(move || forget_picture(loaded.peek().as_deref()));
    use_future(move || {
        let source = source.clone();
        async move {
            while !*is_wanted.read() {
                browser::pause(100).await;
            }
            match load_picture(&source).await {
                Some(address) => loaded.set(Some(address)),
                None => onbroken.call(()),
            }
        }
    });
    let shown = loaded.read().clone();
    rsx! {
        img {
            decoding: "async",
            src: shown.unwrap_or_else(|| NOTHING.to_owned()),
            alt: "",
            onvisible: move |event| {
                if event.data().is_intersecting().unwrap_or(true) && !*is_wanted.peek() {
                    is_wanted.set(true);
                }
            },
        }
    }
}

async fn load_picture(source: &str) -> Option<String> {
    let answer = http::fetch(source).await.ok()?;
    let picture = http::blob(answer).await.ok()?;
    web_sys::Url::create_object_url_with_blob(&picture).ok()
}

fn forget_picture(address: Option<&str>) {
    if let Some(address) = address {
        let _ = web_sys::Url::revoke_object_url(address);
    }
}

pub fn loading(text: &str) -> Element {
    rsx! {
        div { class: "loading",
            div { class: "spinner" }
            "{text}"
        }
    }
}

/// Says that there is nothing to see, and why.
#[component]
pub fn Empty(
    symbol: Symbol,
    title: String,
    #[props(default)] detail: String,
    children: Element,
) -> Element {
    rsx! {
        div { class: "empty-state",
            div { class: "empty-state-icon", {icon(symbol)} }
            div { class: "empty-state-title", "{title}" }
            if !detail.is_empty() {
                div { "{detail}" }
            }
            {children}
        }
    }
}

#[component]
pub fn LoadFailure(title: String, onretry: EventHandler) -> Element {
    rsx! {
        Empty { symbol: icons::ERROR, title,
            button { class: "header-btn", onclick: move |_| onretry.call(()),
                {icon(icons::RETRY)}
                " Retry"
            }
        }
    }
}

pub fn title(name: &str, detail: &str) -> Element {
    rsx! {
        div { class: "page-title", "{name}" }
        div { class: "page-subtitle", "{detail}" }
    }
}

/// A round button with only an icon.
#[component]
pub fn IconButton(
    symbol: Symbol,
    title: String,
    #[props(default)] class: String,
    #[props(default)] disabled: bool,
    onclick: EventHandler<MouseEvent>,
) -> Element {
    rsx! {
        button {
            r#type: "button",
            class: "btn-icon {class}",
            title: "{title}",
            "aria-label": "{title}",
            disabled,
            onclick: move |event| onclick.call(event),
            {icon(symbol)}
        }
    }
}

/// Copies a text, such as the title of a show.
#[component]
pub fn CopyButton(text: String, what: &'static str) -> Element {
    let app = use_app();
    rsx! {
        IconButton {
            symbol: icons::COPY,
            title: "Copy {what.to_lowercase()}",
            onclick: move |event: MouseEvent| {
                event.stop_propagation();
                if browser::copy(&text) {
                    app.succeed(format!("{what} copied"));
                } else {
                    app.fail("The browser did not allow copying");
                }
            },
        }
    }
}

/// Shows what is chosen, and only follows a click once the page takes it over.
#[component]
pub fn Switch(
    label: String,
    /// Only for screen readers, if the page has the label beside the switch.
    #[props(default)]
    is_label_hidden: bool,
    is_on: bool,
    #[props(default)] disabled: bool,
    onchange: EventHandler<bool>,
) -> Element {
    rsx! {
        label { class: "toggle-switch",
            input {
                r#type: "checkbox",
                "aria-label": is_label_hidden.then(|| label.clone()),
                checked: is_on,
                disabled,
                onchange: move |event| {
                    let is_wanted = event.checked();
                    browser::check(&event, is_on);
                    onchange.call(is_wanted);
                },
            }
            span { class: "toggle-slider" }
            if !is_label_hidden {
                " {label}"
            }
        }
    }
}

/// A list from which several languages can be chosen.
#[component]
pub fn LanguageList(
    label: String,
    #[props(default)] id: String,
    chosen: Vec<String>,
    onchange: EventHandler<Vec<String>>,
) -> Element {
    // A saved language that Cruncharr does not know stays in the list.
    let is_unknown = |code: &&String| LANGUAGES.iter().all(|(known, _)| known != code);
    let unknown: Vec<_> = chosen.iter().filter(is_unknown).cloned().collect();
    rsx! {
        select {
            class: "form-select",
            id: (!id.is_empty()).then_some(id),
            "aria-label": label,
            multiple: true,
            onmousedown: move |event| {
                if let Some(languages) = toggle_clicked(&event) {
                    event.prevent_default();
                    onchange.call(languages);
                }
            },
            onchange: move |event| {
                let texts = event.values().into_iter().filter_map(|(_, value)| match value {
                    FormValue::Text(code) => Some(code),
                    FormValue::File(_) => None,
                });
                onchange.call(texts.collect());
            },
            for (code, name) in LANGUAGES {
                option { value: code, selected: chosen.iter().any(|chosen| chosen == code), "{name}" }
            }
            for code in unknown {
                option { value: "{code}", selected: true, "{code}" }
            }
        }
    }
}

/// Chooses the language below the pointer or takes it out. On its own, the browser would take out all
/// others with a plain click. Returns what is chosen then.
fn toggle_clicked(event: &MouseEvent) -> Option<Vec<String>> {
    let event = event.data().try_as_web_event()?;
    let option: HtmlOptionElement = event.target()?.dyn_into().ok()?;
    let list: HtmlSelectElement = option.closest("select").ok()??.dyn_into().ok()?;
    option.set_selected(!option.selected());
    let chosen = list.selected_options();
    let chosen = (0..chosen.length()).filter_map(|place| chosen.item(place));
    let options = chosen.filter_map(|option| option.dyn_into::<HtmlOptionElement>().ok());
    Some(options.map(|option| option.value()).collect())
}

/// The card of a show in every grid, so pictures, badges and text line up everywhere.
#[component]
pub fn Poster(
    title: String,
    picture: String,
    #[props(default)] tooltip: String,
    #[props(default)] is_movie: bool,
    #[props(default)] flag: String,
    /// The Crunchyroll id, to show whether Sonarr has the series.
    library_id: Option<String>,
    /// For shows whose files are known already.
    badge: Option<Badge>,
    #[props(default)] lines: Vec<String>,
    #[props(default)] next_air: String,
    onopen: Option<EventHandler>,
) -> Element {
    rsx! {
        div {
            class: if onopen.is_some() { "history-poster clickable" } else { "history-poster unavailable" },
            title: (!tooltip.is_empty()).then_some(tooltip),
            onclick: move |_| {
                if let Some(open) = onopen.filter(|_| !browser::is_marking_text()) {
                    open.call(());
                }
            },
            div { class: "history-poster-img",
                Artwork { address: picture }
                if is_movie {
                    span { class: "poster-flag poster-type", "Movie" }
                }
                if !flag.is_empty() {
                    span { class: "poster-flag", "{flag}" }
                }
                if let Some(id) = library_id {
                    LibraryBadge { id, title: title.clone() }
                }
                if let Some(badge) = badge {
                    SonarrBadge { badge }
                }
            }
            div { class: "history-poster-info",
                div { class: "history-poster-title", title: "{title}", "{title}" }
                for line in lines.iter().filter(|line| !line.is_empty()) {
                    div { class: "history-poster-meta", "{line}" }
                }
                if !next_air.is_empty() {
                    div { class: "history-poster-meta next-air", "{next_air}" }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::picture_address;

    #[test]
    fn only_pictures_of_crunchyroll_come_through_the_server() {
        let address = |given| picture_address(given).unwrap_or_default();
        assert_eq!(
            address("https://www.crunchyroll.com/a b.png"),
            "/api/v1/images?url=https%3A%2F%2Fwww.crunchyroll.com%2Fa%20b.png"
        );
        assert_eq!(
            address("https://notcrunchyroll.com/a.png"),
            "https://notcrunchyroll.com/a.png"
        );
        assert_eq!(
            address("https://s4.anilist.co/a.jpg"),
            "https://s4.anilist.co/a.jpg"
        );
        assert_eq!(address("javascript:alert(1)"), "");
        assert_eq!(address(""), "");
    }
}
