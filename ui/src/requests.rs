//! Asks the server for an episode, which it downloads itself or requests from Sonarr.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use dioxus::prelude::*;
use futures_channel::oneshot;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::app::{use_app, App};
use crate::candidates::{self, Candidate, CandidateList, SonarrSeries};
use crate::dialogs::{Dialog, Frame};
use crate::icons;
use crate::widgets::{loading, Empty};
use crate::{format, http, library};

/// The TVDB number the user chose for a show on Crunchyroll, for as long as the page is open.
pub type SonarrChoices = HashMap<String, i32>;

#[derive(Debug, Clone, Copy)]
enum Chosen {
    /// The TVDB number of a series.
    Series(i32),
    WithoutSonarr,
}

/// The question which series is meant. Closing the dialog drops it, which answers "none".
#[derive(Clone)]
pub struct Choice {
    /// The name on Crunchyroll.
    title: String,
    /// What the server suggests. It may be that no name in Sonarr is similar.
    suggested: Vec<SonarrSeries>,
    answer: Rc<RefCell<Option<oneshot::Sender<Chosen>>>>,
}

impl Choice {
    fn answer(&self, app: App, chosen: Chosen) {
        if let Some(answer) = self.answer.take() {
            let _ = answer.send(chosen);
        }
        app.close_dialog();
    }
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
        let suggested = Vec::<SonarrSeries>::deserialize(&failure.body["candidates"]);
        if let (409, Ok(suggested)) = (failure.status, suggested) {
            let text = |name: &str| failure.body[name].as_str().unwrap_or_default().to_owned();
            let series = text("seriesId");
            let chosen = choose(app, &series, text("seriesTitle"), suggested).await;
            match chosen.ok_or("Request cancelled. No episodes were queued or searched.")? {
                Chosen::Series(tvdb_id) => {
                    app.sonarr_choices.write().insert(series, tvdb_id);
                    wanted["sonarrTvdbId"] = json!(tvdb_id);
                }
                Chosen::WithoutSonarr => wanted["withoutSonarr"] = json!(true),
            }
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

async fn choose(
    mut app: App,
    series: &str,
    title: String,
    suggested: Vec<SonarrSeries>,
) -> Option<Chosen> {
    let known = app.sonarr_choices.peek().get(series).copied();
    if let Some(known) = known.filter(|known| suggested.iter().any(|one| one.tvdb_id == *known)) {
        return Some(Chosen::Series(known));
    }
    let (sender, answer) = oneshot::channel();
    let answer_box = Rc::new(RefCell::new(Some(sender)));
    app.dialog.set(Some(Dialog::Choice(Choice {
        title,
        suggested,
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

/// The suggested series first, then all others that Sonarr has.
fn series_to_choose(choice: &Choice, library: &[SonarrSeries]) -> Vec<Candidate> {
    let is_suggested = |series: &&SonarrSeries| {
        let mut suggested = choice.suggested.iter();
        suggested.any(|one| one.tvdb_id == series.tvdb_id)
    };
    let as_candidate = |series: &SonarrSeries| series.as_candidate(series.tvdb_id);
    let others = library.iter().filter(|series| !is_suggested(series));
    let mut others: Vec<_> = others.map(as_candidate).collect();
    candidates::sort_by_likeness(&mut others, &choice.title);
    let mut all: Vec<_> = choice.suggested.iter().map(as_candidate).collect();
    all.extend(others);
    all
}

#[component]
pub fn ChoiceDialog(choice: Choice) -> Element {
    let app = use_app();
    let library = use_resource(candidates::load_series);
    let footer = rsx! {
        button { class: "header-btn", onclick: move |_| app.close_dialog(), "Cancel" }
        if app.account.read().can_download() {
            button {
                class: "header-btn",
                title: "Cruncharr then leaves Sonarr out of it. You can change that in History",
                onclick: {
                    let choice = choice.clone();
                    move |_| choice.answer(app, Chosen::WithoutSonarr)
                },
                "Download without Sonarr"
            }
        }
    };
    let list = match &*library.read() {
        None => loading("Loading from Sonarr..."),
        Some(Err(failure)) if choice.suggested.is_empty() => rsx! {
            Empty { symbol: icons::ERROR, title: "Sonarr did not answer", detail: failure.to_string() }
        },
        Some(library) => rsx! {
            CandidateList {
                candidates: series_to_choose(&choice, library.as_deref().unwrap_or_default()),
                kind: "series",
                onchoose: {
                    let choice = choice.clone();
                    move |tvdb_id| choice.answer(app, Chosen::Series(tvdb_id))
                },
            }
        },
    };
    rsx! {
        Frame { title: "Which series in Sonarr is this?", footer,
            p { class: "hint",
                if choice.suggested.is_empty() {
                    "Sonarr has no series called \"{choice.title}\". Films and OVAs are often specials \
                     of their show, so choose the show they belong to."
                } else {
                    "Several series could be \"{choice.title}\". Similar titles can refer to \
                     different editions."
                }
            }
            {list}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggested_series_come_first_and_only_once() {
        let series = |tvdb_id: i32, title: &str| -> SonarrSeries {
            serde_json::from_value(json!({"id": 1, "tvdbId": tvdb_id, "title": title})).unwrap()
        };
        let mut choice = Choice {
            title: "Black Butler: Book of the Atlantic".into(),
            suggested: vec![series(30, "Atlantis")],
            answer: Rc::default(),
        };
        let library = [
            series(10, "Aria"),
            series(20, "Black Butler"),
            series(30, "Atlantis"),
        ];
        let ids = |choice: &Choice| -> Vec<_> {
            let all = series_to_choose(choice, &library);
            all.iter().map(|candidate| candidate.id).collect()
        };
        assert_eq!(ids(&choice), [30, 20, 10]);
        choice.suggested.clear();
        assert_eq!(ids(&choice), [20, 10, 30]);
    }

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
