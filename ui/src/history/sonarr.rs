//! What Sonarr knows about a show: episodes to come, and matches that the user corrects.

use std::rc::Rc;

use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::{json, Value};

use super::load_show;
use super::shows::{Episode, Show};
use crate::app::{use_app, App};
use crate::browser::use_work;
use crate::candidates::{load_series, sort_by_likeness, Candidate, CandidateList};
use crate::dates::{self, Form};
use crate::dialogs::{Dialog, Frame};
use crate::icons::{self, icon};
use crate::widgets::{loading, Empty};
use crate::{format, http, library};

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
            let series = load_series().await?;
            let series = series.iter().map(|series| series.as_candidate(series.id));
            series.collect()
        }
    };
    sort_by_likeness(&mut candidates, &of.name);
    Ok(candidates)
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
    let mut app = use_app();
    let work = use_work();
    let of = use_hook(|| Rc::new(of));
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
        Some(Ok(candidates)) => rsx! {
            CandidateList {
                candidates: candidates.clone(),
                kind,
                current: of.current.parse::<i32>().ok(),
                is_busy: work.is_busy(),
                onchoose: move |id| choose(json!({"id": id})),
            }
        },
    };
    rsx! {
        Frame { title: "Sonarr match: {of.name}", footer,
            p { class: "hint",
                if is_kept_out {
                    "You said that this {kind} is not in Sonarr. "
                }
                "Your choice stays when everything is matched again."
            }
            {list}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_episode_is_named_by_its_number_and_title() {
        let episode: SonarrEpisode = serde_json::from_value(json!({
            "id": 7, "title": "The Last Journey", "seasonNumber": 2, "episodeNumber": 5,
        }))
        .unwrap();
        assert_eq!(episode.name(), "S02E05 · The Last Journey");
    }
}
