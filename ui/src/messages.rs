//! Short messages in the corner that go away on their own.

use std::sync::atomic::{AtomicU32, Ordering};

use dioxus::prelude::*;

use crate::app::use_app;
use crate::browser::{pause, run};
use crate::icons::{self, icon};

const SHOWN_FOR: u32 = 3_000;
const LEAVING_FOR: u32 = 300;
static NEXT: AtomicU32 = AtomicU32::new(0);

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    Success,
    Info,
    Warning,
    Error,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    id: u32,
    kind: Kind,
    text: String,
    is_leaving: bool,
}

impl Message {
    pub fn show(mut messages: Signal<Vec<Self>>, kind: Kind, text: String) {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        messages.write().push(Self {
            id,
            kind,
            text,
            is_leaving: false,
        });
        run(async move {
            pause(SHOWN_FOR).await;
            for message in messages
                .write()
                .iter_mut()
                .filter(|message| message.id == id)
            {
                message.is_leaving = true;
            }
            pause(LEAVING_FOR).await;
            messages.write().retain(|message| message.id != id);
        });
    }
}

#[component]
pub fn Messages() -> Element {
    let app = use_app();
    rsx! {
        div {
            class: "toast-container",
            id: "toast-container",
            role: "status",
            "aria-live": "polite",
            for message in app.messages.read().iter() {
                Toast { key: "{message.id}", message: message.clone() }
            }
        }
    }
}

#[component]
fn Toast(message: Message) -> Element {
    let (class, symbol) = match message.kind {
        Kind::Success => ("success", icons::CHECK),
        Kind::Info => ("info", icons::INFO),
        Kind::Warning => ("warning", icons::ALERT),
        Kind::Error => ("error", icons::ERROR),
    };
    let style = if message.is_leaving {
        "opacity: 0; transform: translateX(100%);"
    } else {
        ""
    };
    rsx! {
        div { class: "toast {class}", style,
            {icon(symbol)}
            span { "{message.text}" }
        }
    }
}
