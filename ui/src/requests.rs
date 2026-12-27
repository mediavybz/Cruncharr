//! Asks the server for an episode, which it downloads itself or requests from Sonarr.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use dioxus::prelude::*;
use futures_channel::oneshot;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::app::{use_app, App};
use crate::dialogs::{Dialog, Frame};
use crate::{format, http, library};

/// The TVDB number the user chose for a show on Crunchyroll, for as long as the page is open.
pub type SonarrChoices = HashMap<String, i64>;

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Candidate {
    #[serde(default)]
    title: String,
    year: Option<i32>,
    tvdb_id: i64,
}

/// The question which series is meant. Closing the dialog drops it, which answers "none".
#[derive(Clone)]
pub struct Choice {
    candidates: Vec<Candidate>,
    answer: Rc<RefCell<Option<oneshot::Sender<i64>>>>,
}

impl PartialEq for Choice {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.answer, &other.answer)
    }
}

/// What the server did with a request.
pub struct Admission {
    /// Not if the episode is there already.
    pub is_added: bool,
    pub message: String,
}

pub async fn submit(mut app: App, mut wanted: Value) -> Result<Admission, String> {
    let mut answer = http::post("/api/v1/queue", wanted.clone()).await;
    if let Err(failure) = &answer {
        let candidates =
            Vec::<Candidate>::deserialize(&failure.body["candidates"]).unwrap_or_default();
        if failure.status == 409 && !candidates.is_empty() {
            let series = failure.body["seriesId"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            let chosen = choose(app, &series, candidates).await;
            let chosen = chosen.ok_or("Request cancelled. No episodes were queued or searched.")?;
            app.sonarr_choices.write().insert(series, chosen);
            wanted["sonarrTvdbId"] = json!(chosen);
            answer = http::post("/api/v1/queue", wanted).await;
        }
    }
    let answer = answer.map_err(|failure| failure.to_string())?;
    if app.settings.peek().is_on("sonarr.enabled") {
        library::expire(app);
    }
    let message = answer["message"].as_str().unwrap_or_default().to_owned();
    // It is queued, but would be gone after a restart. The server says why.
    if answer["persisted"] == false {
        app.warn(message.clone());
    }
    Ok(Admission {
        is_added: answer["added"] != false,
        message,
    })
}

async fn choose(mut app: App, series: &str, candidates: Vec<Candidate>) -> Option<i64> {
    let known = app.sonarr_choices.peek().get(series).copied();
    if known.is_some_and(|known| {
        candidates
            .iter()
            .any(|candidate| candidate.tvdb_id == known)
    }) {
        return known;
    }
    let (sender, answer) = oneshot::channel();
    let answer_box = Rc::new(RefCell::new(Some(sender)));
    app.dialog.set(Some(Dialog::Choice(Choice {
        candidates,
        answer: answer_box,
    })));
    answer.await.ok()
}

/// Adds one episode and says how it went.
pub async fn add_one(app: App, wanted: Value) {
    match submit(app, wanted).await {
        Err(reason) => app.fail(reason),
        Ok(Admission {
            is_added: true,
            message,
        }) if message.is_empty() => app.succeed("Added to queue"),
        Ok(Admission {
            is_added: true,
            message,
        }) => app.succeed(message),
        Ok(Admission { message, .. }) if message.is_empty() => {
            app.inform("Episode is already in the queue");
        }
        Ok(Admission { message, .. }) => app.inform(message),
    }
}

/// Adds episodes one after the other, and says how it went. Stops at the first that is refused.
pub async fn add_several(app: App, wanted: Vec<Value>) {
    let mut added = 0;
    let mut result = Ok(());
    for wanted in wanted {
        match submit(app, wanted).await {
            Ok(admission) => added += usize::from(admission.is_added),
            Err(reason) => {
                result = Err(reason);
                break;
            }
        }
    }
    report(app, added, result);
}

pub fn report(app: App, added: usize, result: Result<(), String>) {
    match (result, added) {
        (Ok(()), 0) => app.inform("Selected episodes are already available or queued."),
        (Ok(()), _) => {
            app.succeed(format!(
                "Submitted {}",
                format::count(added, "episode request")
            ));
        }
        (Err(reason), 0) => app.fail_because("Failed to add to queue", reason),
        (Err(reason), _) => {
            app.fail(format!(
                "Only {} added: {reason}",
                format::count(added, "episode")
            ));
        }
    }
}

/// The number of an episode as the server wants it. Labels such as "SP1" and "24.9" are sent as
/// text, and the server looks up the rest.
pub fn number(label: &str) -> Value {
    let label = label.trim();
    let number = label.parse::<u32>().unwrap_or_default();
    match label {
        "" => json!({"episodeNumber": 0}),
        _ => json!({"episode": label, "episodeNumber": number}),
    }
}

/// What the button does with the account and settings of this installation.
pub fn action_name(app: App) -> &'static str {
    let settings = app.settings.read();
    if app.account.read().can_download() {
        "Download with Cruncharr"
    } else if settings.is_on("sonarr.enabled") && !settings.is_off("sonarr.searchWithoutPremium") {
        "Request in Sonarr"
    } else {
        "Download"
    }
}

#[component]
pub fn ChoiceDialog(choice: Choice) -> Element {
    let app = use_app();
    let footer = rsx! {
        button { class: "header-btn", onclick: move |_| app.close_dialog(), "Cancel" }
    };
    rsx! {
        Frame { title: "Choose the matching series", footer,
            p { class: "hint",
                "Confirm the series Sonarr should use. Similar titles can refer to different editions."
            }
            div { class: "row-list",
                for candidate in choice.candidates.clone() {
                    div { key: "{candidate.tvdb_id}", class: "row-item",
                        div { class: "row-text",
                            div { class: "row-title",
                                "{candidate.title}"
                                if let Some(year) = candidate.year.filter(|year| *year > 0) {
                                    " ({year})"
                                }
                            }
                            div { class: "hint", "TVDB {candidate.tvdb_id}" }
                        }
                        button {
                            class: "header-btn",
                            onclick: {
                                let answer = choice.answer.clone();
                                move |_| {
                                    if let Some(answer) = answer.take() {
                                        let _ = answer.send(candidate.tvdb_id);
                                    }
                                    app.close_dialog();
                                }
                            },
                            "Use this series"
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_that_are_no_number_are_sent_as_text() {
        assert_eq!(number("12"), json!({"episode": "12", "episodeNumber": 12}));
        assert_eq!(
            number("24.9"),
            json!({"episode": "24.9", "episodeNumber": 0})
        );
        assert_eq!(
            number(" SP1 "),
            json!({"episode": "SP1", "episodeNumber": 0})
        );
        assert_eq!(number(""), json!({"episodeNumber": 0}));
    }
}
