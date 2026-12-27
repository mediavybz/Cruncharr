//! What Sonarr knows about a show: episodes to come, and matches that the user corrects.

use std::rc::Rc;

use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::{json, Value};

use super::load_show;
use super::shows::{Episode, Show};
use crate::app::{use_app, App};
use crate::browser::use_work;
use crate::dates::{self, Form};
use crate::dialogs::{Dialog, Frame};
use crate::icons::{self, icon};
use crate::widgets::{loading, Empty};
use crate::{format, http, library};

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct SonarrSeries {
    id: i32,
    title: String,
    year: i32,
    tvdb_id: i32,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct SonarrEpisode {
    id: i32,
    title: String,
    season_number: i32,
    episode_number: i32,
    has_file: bool,
    air_date_utc: Option<String>,
}

impl SonarrEpisode {
    /// Such as "S01E05 · Title".
    fn name(&self) -> String {
        let number = format!("S{:02}E{:02}", self.season_number, self.episode_number);
        format::joined(&[&number, &self.title], " · ")
    }

    fn airs_at(&self) -> Option<f64> {
        dates::moment(self.air_date_utc.as_deref()?)
    }
}

async fn load_episodes(series: &str) -> Result<Vec<SonarrEpisode>, http::Failure> {
    http::get(&format!(
        "/api/v1/sonarr/series/{}/episodes",
        http::part(series)
    ))
    .await
}

/// The next episodes that Sonarr expects.
#[component]
pub fn ComingUp(sonarr_series: String) -> Element {
    const SHOWN_AT_MOST: usize = 5;
    let episodes = use_resource(use_reactive!(|sonarr_series| async move {
        let mut episodes = load_episodes(&sonarr_series).await.unwrap_or_default();
        let is_ahead = |time: f64| time > dates::now();
        episodes.retain(|episode| episode.airs_at().is_some_and(is_ahead));
        episodes.sort_by(|a, b| a.airs_at().partial_cmp(&b.airs_at()).unwrap());
        episodes
    }));
    let episodes = episodes.read();
    let coming = episodes.as_deref().unwrap_or_default();
    if coming.is_empty() {
        return rsx! {};
    }
    rsx! {
        div { class: "coming-up",
            div { class: "row-title", "Coming up in Sonarr" }
            for episode in coming.iter().take(SHOWN_AT_MOST) {
                div { key: "{episode.id}", class: "coming-up-episode",
                    span { {episode.name()} }
                    span { class: "hint",
                        {dates::air_time(episode.air_date_utc.as_deref().unwrap_or_default())}
                    }
                }
            }
            if coming.len() > SHOWN_AT_MOST {
                div { class: "hint", "and {coming.len() - SHOWN_AT_MOST} more" }
            }
        }
    }
}

/// The show or episode whose match is corrected.
#[derive(Debug, Clone, PartialEq)]
pub struct MatchOf {
    show: String,
    name: String,
    /// Where the choice is sent.
    path: String,
    /// The series in which an episode is looked for.
    sonarr_series: Option<String>,
    /// The id of what it is matched with now, or empty.
    current: String,
    is_chosen: bool,
}

pub fn choose_for_show(mut app: App, show: &Show) {
    let of = MatchOf {
        show: show.id.clone(),
        name: show.name().to_owned(),
        path: format!("/api/v1/history/series/{}/sonarr", http::part(&show.id)),
        sonarr_series: None,
        current: show.sonarr_series_id.clone(),
        is_chosen: show.sonarr_match_chosen,
    };
    app.dialog.set(Some(Dialog::Match(of)));
}

pub fn choose_for_episode(mut app: App, show: &Show, season: &str, episode: &Episode) {
    let place = [&show.id, season, &episode.id].map(http::part).join("/");
    let of = MatchOf {
        show: show.id.clone(),
        name: episode.name().to_owned(),
        path: format!("/api/v1/history/episode/{place}/sonarr"),
        sonarr_series: Some(show.sonarr_series_id.clone()),
        current: episode.sonarr_episode_id.clone(),
        is_chosen: episode.sonarr_match_chosen,
    };
    app.dialog.set(Some(Dialog::Match(of)));
}

/// One series or episode in Sonarr that can be chosen.
#[derive(Debug, Clone, PartialEq)]
struct Candidate {
    id: i32,
    name: String,
    detail: String,
}

impl From<SonarrSeries> for Candidate {
    fn from(series: SonarrSeries) -> Self {
        Self {
            id: series.id,
            name: match series.year {
                1.. => format!("{} ({})", series.title, series.year),
                _ => series.title,
            },
            detail: format!("TVDB {}", series.tvdb_id),
        }
    }
}

impl From<SonarrEpisode> for Candidate {
    fn from(episode: SonarrEpisode) -> Self {
        let aired = episode
            .airs_at()
            .map(|time| dates::written(time, Form::Date));
        let file = if episode.has_file {
            "File in Sonarr"
        } else {
            ""
        };
        Self {
            id: episode.id,
            name: episode.name(),
            detail: format::joined(&[&aired.unwrap_or_default(), file], " · "),
        }
    }
}

async fn load_candidates(of: &MatchOf) -> Result<Vec<Candidate>, http::Failure> {
    let mut candidates: Vec<Candidate> = match &of.sonarr_series {
        Some(series) => {
            let episodes = load_episodes(series).await?;
            episodes.into_iter().map(Candidate::from).collect()
        }
        None => {
            let series: Vec<SonarrSeries> = http::get("/api/v1/sonarr/series").await?;
            series.into_iter().map(Candidate::from).collect()
        }
    };
    let wanted = words(&of.name);
    let shared = |candidate: &Candidate| {
        let words = words(&candidate.name);
        words.iter().filter(|word| wanted.contains(word)).count()
    };
    // The likely ones first. The rest stays in the order of Sonarr.
    candidates.sort_by_cached_key(|candidate| std::cmp::Reverse(shared(candidate)));
    Ok(candidates)
}

/// The words that say something, in small letters.
fn words(text: &str) -> Vec<String> {
    let text = text.to_lowercase();
    let words = text.split(|letter: char| !letter.is_alphanumeric());
    let words = words.filter(|word| word.chars().count() > 3);
    words.map(str::to_owned).collect()
}

fn has_text(candidate: &Candidate, wanted: &str) -> bool {
    let text = format!("{} {}", candidate.name, candidate.detail).to_lowercase();
    let wanted = wanted.to_lowercase();
    wanted.split_whitespace().all(|word| text.contains(word))
}

async fn save(mut app: App, of: Rc<MatchOf>, wanted: Value) {
    if let Err(failure) = http::post(&of.path, wanted).await {
        return app.fail_because("The Sonarr match was not changed", failure);
    }
    app.succeed("Sonarr match changed");
    load_show(app, &of.show).await;
    library::expire(app);
    // The user may have closed the dialog in the meantime.
    let is_open = matches!(&*app.dialog.peek(), Some(Dialog::Match(open)) if *open == *of);
    if is_open {
        app.dialog.set(Some(Dialog::History(of.show.clone())));
    }
}

#[component]
pub fn MatchDialog(of: MatchOf) -> Element {
    const SHOWN_AT_MOST: usize = 50;
    let mut app = use_app();
    let work = use_work();
    let of = use_hook(|| Rc::new(of));
    let mut text = use_signal(String::new);
    let candidates = use_resource({
        let of = of.clone();
        move || {
            let of = of.clone();
            async move { load_candidates(&of).await }
        }
    });
    let choose = {
        let of = of.clone();
        move |wanted: Value| work.start(save(app, of.clone(), wanted))
    };
    let back = {
        let of = of.clone();
        move |_| app.dialog.set(Some(Dialog::History(of.show.clone())))
    };
    let is_kept_out = of.is_chosen && of.current.is_empty();
    let kind = if of.sonarr_series.is_some() {
        "episode"
    } else {
        "series"
    };
    let footer = rsx! {
        button { class: "header-btn", onclick: back, "Back" }
        if of.is_chosen {
            button {
                class: "header-btn",
                title: "Let Cruncharr find the match again",
                disabled: work.is_busy(),
                onclick: {
                    let choose = choose.clone();
                    move |_| choose(json!({"automatic": true}))
                },
                {icon(icons::REFRESH)}
                " Match automatically"
            }
        }
        if !is_kept_out {
            button {
                class: "header-btn",
                title: "Cruncharr then leaves Sonarr out of it",
                disabled: work.is_busy(),
                onclick: {
                    let choose = choose.clone();
                    move |_| choose(json!({"id": null}))
                },
                {icon(icons::X)}
                " Not in Sonarr"
            }
        }
    };
    let list = match &*candidates.read() {
        None => loading("Loading from Sonarr..."),
        Some(Err(failure)) => rsx! {
            Empty { symbol: icons::ERROR, title: "Sonarr did not answer", detail: failure.to_string() }
        },
        Some(Ok(candidates)) => {
            let found = candidates.iter().filter(|one| has_text(one, &text.read()));
            let found: Vec<_> = found.collect();
            rsx! {
                div { class: "row-list",
                    for candidate in found.iter().take(SHOWN_AT_MOST).copied() {
                        div { key: "{candidate.id}", class: "row-item",
                            div { class: "row-text",
                                div { class: "row-title", "{candidate.name}" }
                                div { class: "hint", "{candidate.detail}" }
                            }
                            if candidate.id.to_string() == of.current {
                                span { class: "badge badge-done", "Current match" }
                            }
                            button {
                                class: "header-btn",
                                disabled: work.is_busy(),
                                onclick: {
                                    let (choose, id) = (choose.clone(), candidate.id);
                                    move |_| choose(json!({"id": id}))
                                },
                                "Use this {kind}"
                            }
                        }
                    }
                }
                if found.is_empty() {
                    Empty { symbol: icons::SEARCH, title: "Nothing found in Sonarr" }
                }
                if found.len() > SHOWN_AT_MOST {
                    p { class: "hint", "{found.len() - SHOWN_AT_MOST} more. Type to find them." }
                }
            }
        }
    };
    rsx! {
        Frame { title: "Sonarr match: {of.name}", footer,
            p { class: "hint",
                if is_kept_out {
                    "You said that this {kind} is not in Sonarr. "
                }
                "Your choice stays when everything is matched again."
            }
            div { class: "search-field match-search",
                {icon(icons::SEARCH)}
                input {
                    r#type: "text",
                    placeholder: "Search Sonarr...",
                    "aria-label": "Search Sonarr",
                    value: "{text}",
                    oninput: move |event| text.set(event.value()),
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
    fn a_candidate_is_found_by_any_of_its_words() {
        let episode: SonarrEpisode = serde_json::from_value(json!({
            "id": 7, "title": "The Last Journey", "seasonNumber": 2, "episodeNumber": 5,
        }))
        .unwrap();
        assert_eq!(episode.name(), "S02E05 · The Last Journey");
        let candidate = Candidate {
            id: episode.id,
            name: episode.name(),
            detail: "File in Sonarr".into(),
        };
        assert!(has_text(&candidate, "") && has_text(&candidate, "journey s02"));
        assert!(!has_text(&candidate, "journey s03"));
        assert_eq!(words("The Last Journey, 2"), ["last", "journey"]);
    }
}
