//! The window in front of the page. There is one at a time.

use dioxus::prelude::*;

use crate::account::SignIn;
use crate::add_download::{Music, MusicDialog};
use crate::app::use_app;
use crate::browser;
use crate::history::{HistoryDialog, MatchDialog, MatchOf, OverridesDialog, OverridesOf};
use crate::icons;
use crate::requests::{Choice, ChoiceDialog};
use crate::seasons::ShowDialog;
use crate::settings::PresetDialog;
use crate::widgets::IconButton;

#[derive(Clone)]
pub enum Dialog {
    SignIn,
    /// Which series in Sonarr is meant.
    Choice(Choice),
    Music(Vec<Music>),
    /// The episodes of a show that starts soon.
    Show {
        id: String,
        title: String,
    },
    History(String),
    /// Which series or episode in Sonarr belongs to one in the History.
    Match(MatchOf),
    Overrides(OverridesOf),
    Preset,
}

#[component]
pub fn Dialogs() -> Element {
    let app = use_app();
    let Some(dialog) = app.dialog.read().clone() else {
        return rsx! {};
    };
    match dialog {
        Dialog::SignIn => rsx! { SignIn {} },
        Dialog::Choice(choice) => rsx! { ChoiceDialog { choice } },
        Dialog::Music(videos) => rsx! { MusicDialog { videos } },
        Dialog::Show { id, title } => rsx! { ShowDialog { id, title } },
        Dialog::History(series) => rsx! { HistoryDialog { series } },
        Dialog::Match(of) => rsx! { MatchDialog { of } },
        Dialog::Overrides(of) => rsx! { OverridesDialog { of } },
        Dialog::Preset => rsx! { PresetDialog {} },
    }
}

#[component]
pub fn Frame(title: String, footer: Element, children: Element) -> Element {
    let app = use_app();
    // Closes on a click beside it, but not when marking text ends there.
    let mut began_beside = use_signal(|| false);
    rsx! {
        div {
            class: "modal-overlay active",
            id: "modal",
            onmousedown: move |_| began_beside.set(true),
            onclick: move |_| {
                if *began_beside.peek() && !browser::is_marking_text() {
                    app.close_dialog();
                }
            },
            div {
                class: "modal",
                role: "dialog",
                "aria-modal": "true",
                "aria-label": "{title}",
                onmousedown: move |event| {
                    event.stop_propagation();
                    began_beside.set(false);
                },
                onclick: move |event| event.stop_propagation(),
                div { class: "modal-header",
                    div { class: "modal-title", "{title}" }
                    IconButton {
                        symbol: icons::X,
                        title: "Close",
                        onclick: move |_| app.close_dialog(),
                    }
                }
                div { class: "modal-body", {children} }
                div { class: "modal-footer", {footer} }
            }
        }
    }
}
