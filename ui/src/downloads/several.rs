//! Work on several items of the queue at once.

use std::collections::HashSet;

use dioxus::prelude::*;

use super::{address, load, Stage};
use crate::app::{use_app, App};
use crate::browser::{confirm, run};
use crate::http;
use crate::icons::{self, icon};

/// The ids of the chosen items, or `None` while the user is not choosing.
pub static CHOSEN: GlobalSignal<Option<HashSet<String>>> = Signal::global(|| None);

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Action {
    PutFirst,
    Resume,
    Pause,
    Remove,
}

impl Action {
    fn fits(self, stage: Stage) -> bool {
        match self {
            Self::PutFirst => stage == Stage::Queued,
            Self::Resume => matches!(stage, Stage::Paused | Stage::Cancelled | Stage::Error),
            Self::Pause => matches!(
                stage,
                Stage::Queued | Stage::Downloading | Stage::Processing
            ),
            Self::Remove => true,
        }
    }

    fn done(self) -> &'static str {
        match self {
            Self::PutFirst => "Moved to the front",
            Self::Resume => "Resumed",
            Self::Pause => "Paused",
            Self::Remove => "Removed from queue",
        }
    }
}

/// `ids` are in the order of the queue.
pub async fn change_all(app: App, action: Action, mut ids: Vec<String>) {
    if action == Action::PutFirst {
        // Each one goes before all others, so the first has to be the last to move.
        ids.reverse();
    }
    let (mut changed, mut failure) = (0, None);
    for id in &ids {
        let answer = match action {
            Action::PutFirst => http::act(&address(id, "/first")).await,
            Action::Resume => http::act(&address(id, "/resume")).await,
            Action::Pause => http::act(&address(id, "/pause")).await,
            Action::Remove => http::delete(&address(id, "")).await,
        };
        match answer {
            Ok(_) => changed += 1,
            Err(reason) => failure = Some(reason),
        }
    }
    if changed > 0 {
        app.succeed(format!("{}: {changed}", action.done()));
    }
    if let Some(reason) = failure {
        let left = ids.len() - changed;
        app.fail_because(&format!("{left} of {} not changed", ids.len()), reason);
    }
    load(app).await;
}

pub fn confirm_removal(count: usize) -> bool {
    confirm(&format!("Remove {count} items from the queue?"))
}

/// What can be done with the chosen ones of the items that are shown.
#[component]
pub fn ChosenBar(shown: Vec<(String, Stage)>) -> Element {
    let app = use_app();
    let chosen = CHOSEN.read();
    let Some(chosen) = chosen.as_ref() else {
        return rsx! {};
    };
    let is_chosen = |(id, _): &&(String, Stage)| chosen.contains(id);
    let count = shown.iter().filter(is_chosen).count();
    let has_all = count == shown.len();
    let button = |action: Action, symbol, name: &'static str| {
        let fitting = shown.iter().filter(is_chosen);
        let ids: Vec<_> = fitting
            .filter(|(_, stage)| action.fits(*stage))
            .map(|(id, _)| id.clone())
            .collect();
        rsx! {
            button {
                class: if action == Action::Remove { "header-btn danger" } else { "header-btn" },
                disabled: ids.is_empty(),
                onclick: move |_| {
                    if action != Action::Remove || confirm_removal(ids.len()) {
                        run(change_all(app, action, ids.clone()));
                    }
                },
                {icon(symbol)}
                " {name}"
            }
        }
    };
    rsx! {
        div { class: "queue-filter", role: "group", "aria-label": "Selected downloads",
            label { class: "checkbox-label",
                input {
                    r#type: "checkbox",
                    checked: has_all && count > 0,
                    onchange: {
                        let all: HashSet<_> = shown.iter().map(|(id, _)| id.clone()).collect();
                        move |_| {
                            let wanted = if has_all { HashSet::new() } else { all.clone() };
                            *CHOSEN.write() = Some(wanted);
                        }
                    },
                }
                " Select all"
            }
            span { class: "hint", role: "status", "{count} selected" }
            {button(Action::PutFirst, icons::ARROW_UP, "Download next")}
            {button(Action::Resume, icons::PLAY, "Resume")}
            {button(Action::Pause, icons::PAUSE, "Pause")}
            {button(Action::Remove, icons::TRASH, "Remove")}
        }
    }
}

/// The box before an item, while the user is choosing.
#[component]
pub fn ChoiceBox(id: String, name: String) -> Element {
    let is_chosen = CHOSEN.read().as_ref().map(|chosen| chosen.contains(&id));
    let Some(is_chosen) = is_chosen else {
        return rsx! {};
    };
    rsx! {
        input {
            r#type: "checkbox",
            class: "episode-check",
            "aria-label": "Select {name}",
            checked: is_chosen,
            onchange: move |event| {
                if let Some(chosen) = CHOSEN.write().as_mut() {
                    match event.checked() {
                        true => chosen.insert(id.clone()),
                        false => chosen.remove(&id),
                    };
                }
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_action_only_touches_items_that_it_can_change() {
        assert!(Action::Pause.fits(Stage::Processing) && !Action::Pause.fits(Stage::Done));
        assert!(Action::Resume.fits(Stage::Error) && !Action::Resume.fits(Stage::Done));
        assert!(Action::PutFirst.fits(Stage::Queued) && !Action::PutFirst.fits(Stage::Paused));
        assert!(Action::Remove.fits(Stage::Done));
    }
}
