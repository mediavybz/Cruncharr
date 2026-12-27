//! A button that opens a list of actions below it.

use dioxus::prelude::*;
use dioxus::web::WebEventExt;
use wasm_bindgen::JsCast;
use web_sys::{Event, HtmlElement};

use crate::browser;
use crate::icons::{icon, Symbol};

/// Space between the list and the edge of the window.
const MARGIN: f64 = 8.0;

#[derive(Clone, Copy, PartialEq)]
pub struct Action {
    pub symbol: Symbol,
    pub name: &'static str,
    pub run: Callback,
}

#[component]
pub fn Menu(symbol: Symbol, name: &'static str, actions: Vec<Action>) -> Element {
    // Where the list begins, while it is open.
    let mut place = use_signal(|| None::<(f64, f64)>);
    let button_id = format!("menu-{}", name.to_lowercase());
    let mut close = move || {
        if place.peek().is_some() {
            place.set(None);
        }
    };
    browser::use_listener("click", {
        let own = format!("#{button_id}, #{button_id}-list");
        move |event: Event| {
            let target = event
                .target()
                .and_then(|target| target.dyn_into::<web_sys::Element>().ok());
            if target
                .and_then(|target| target.closest(&own).ok().flatten())
                .is_none()
            {
                close();
            }
        }
    });
    browser::use_listener("keydown", move |event: web_sys::KeyboardEvent| {
        if event.key() == "Escape" {
            close();
        }
    });
    browser::use_listener("scroll", move |_: Event| close());
    let open = {
        let id = button_id.clone();
        move |_| {
            if place.peek().is_some() {
                return close();
            }
            let button = browser::element(&id).map(|button| button.get_bounding_client_rect());
            place.set(button.map(|button| (button.left(), button.bottom() + 6.0)));
        }
    };
    rsx! {
        button {
            class: "header-btn",
            id: "{button_id}",
            "aria-haspopup": "true",
            "aria-expanded": "{place.read().is_some()}",
            onclick: open,
            {icon(symbol)}
            " {name}"
        }
        if let Some((left, top)) = place() {
            div {
                class: "dropdown-menu active",
                id: "{button_id}-list",
                style: "left: {left}px; top: {top}px",
                // Moves to the left if it would not fit.
                onmounted: move |event| {
                    let list = event.data().try_as_web_event();
                    let Some(list) = list.and_then(|list| list.dyn_into::<HtmlElement>().ok()) else {
                        return;
                    };
                    let window = browser::window().inner_width().ok().and_then(|width| width.as_f64());
                    let most = window.unwrap_or_default() - f64::from(list.offset_width()) - MARGIN;
                    if left > most {
                        place.set(Some((most.max(MARGIN), top)));
                    }
                },
                for action in actions {
                    button {
                        r#type: "button",
                        class: "dropdown-item",
                        onclick: move |_| {
                            close();
                            action.run.call(());
                        },
                        {icon(action.symbol)}
                        " {action.name}"
                    }
                }
            }
        }
    }
}
