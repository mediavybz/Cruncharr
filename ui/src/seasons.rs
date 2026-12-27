//! Episodes that Crunchyroll announced for the next days.

use dioxus::prelude::*;
use serde::Deserialize;

use crate::add_download::open_show;
use crate::app::use_app;
use crate::browser::run;
use crate::dialogs::{Dialog, Frame};
use crate::icons::{self, icon};
use crate::requests::add_one;
use crate::widgets::{loading, title, Empty, LoadFailure, Poster};
use crate::{dates, format, http, library};

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Announced {
    id: String,
    series_id: Option<String>,
    series_title: String,
    thumbnail_url: String,
    air_date: String,
    is_premiere: bool,
}

#[derive(Debug, Clone, PartialEq)]
struct Show {
    id: String,
    next: Announced,
    episodes: usize,
    has_premiere: bool,
}

fn by_show(episodes: Vec<Announced>) -> Vec<Show> {
    let mut shows: Vec<Show> = Vec::new();
    for episode in episodes {
        let id = episode.series_id.as_ref().unwrap_or(&episode.id).clone();
        match shows.iter_mut().find(|show| show.id == id) {
            Some(show) => {
                show.episodes += 1;
                show.has_premiere |= episode.is_premiere;
            }
            None => shows.push(Show {
                id,
                has_premiere: episode.is_premiere,
                next: episode,
                episodes: 1,
            }),
        }
    }
    shows
}

/// Crunchyroll does not say in advance which dubs an episode gets, so that is no choice here.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Filter {
    All,
    Premieres,
    InSonarr,
}

static FILTER: GlobalSignal<Filter> = Signal::global(|| Filter::All);

#[component]
fn FilterTabs() -> Element {
    let app = use_app();
    let tab = |filter: Filter, name: &'static str| {
        let is_on = FILTER() == filter;
        rsx! {
            button {
                class: if is_on { "season-tab active" } else { "season-tab" },
                "aria-pressed": "{is_on}",
                onclick: move |_| *FILTER.write() = filter,
                "{name}"
            }
        }
    };
    rsx! {
        div { class: "season-tabs", role: "group", "aria-label": "Filter",
            {tab(Filter::All, "All")}
            {tab(Filter::Premieres, "Premieres")}
            if app.library.read().is_known() {
                {tab(Filter::InSonarr, "In Sonarr")}
            }
        }
    }
}

#[component]
pub fn Seasons() -> Element {
    let mut app = use_app();
    use_hook(|| run(library::load(app)));
    let language = use_memo(move || {
        let settings = app.settings.read();
        let language = settings.text("calendar.language");
        if language.is_empty() {
            "en-us".to_owned()
        } else {
            language.to_lowercase()
        }
    });
    let mut episodes = use_resource(move || async move {
        let path = format!(
            "/api/v1/calendar/upcoming?language={}",
            http::part(&language())
        );
        http::get::<Vec<Announced>>(&path).await
    });
    let shown = match &*episodes.read() {
        None => loading("Loading upcoming episodes..."),
        Some(Err(_)) => rsx! {
            LoadFailure {
                title: "Failed to load upcoming episodes",
                onretry: move |_| episodes.restart(),
            }
        },
        Some(Ok(episodes)) if episodes.is_empty() => rsx! {
            Empty { symbol: icons::SEARCH, title: "No upcoming episodes found" }
        },
        Some(Ok(episodes)) => {
            let mut shows = by_show(episodes.clone());
            let library = app.library.read();
            shows.retain(|show| match FILTER() {
                Filter::All => true,
                Filter::Premieres => show.has_premiere,
                Filter::InSonarr => !library.lacks(&show.id, &show.next.series_title),
            });
            rsx! {
                FilterTabs {}
                if shows.is_empty() {
                    Empty { symbol: icons::SEARCH, title: "No matches found" }
                }
                div { class: "history-poster-grid",
                    for show in shows {
                        Poster {
                            key: "{show.id}",
                            title: show.next.series_title.clone(),
                            picture: show.next.thumbnail_url.clone(),
                            flag: if show.has_premiere { "Premiere" } else { "" },
                            library_id: show.id.clone(),
                            lines: vec![format::count(show.episodes, "upcoming episode")],
                            next_air: match dates::air_time(&show.next.air_date) {
                                time if time.is_empty() => "Air date unknown".to_owned(),
                                time => time,
                            },
                            onopen: move |_| app.dialog.set(Some(Dialog::Show {
                                id: show.id.clone(),
                                title: show.next.series_title.clone(),
                            })),
                        }
                    }
                }
            }
        }
    };
    rsx! {
        {title("Upcoming Seasons", "Upcoming anime episodes and premieres")}
        div { id: "seasons-content", {shown} }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Released {
    id: String,
    title: String,
    episode: Option<String>,
    episode_number: i32,
}

/// The first episodes of a show, to add one without opening the show.
#[component]
pub fn ShowDialog(id: String, title: String) -> Element {
    const SHOWN_AT_MOST: usize = 10;
    let app = use_app();
    let path = format!("/api/v1/series/{}/episodes", http::part(&id));
    let episodes = use_resource(move || {
        let path = path.clone();
        async move { http::get::<Vec<Released>>(&path).await }
    });
    let footer = rsx! {
        button { class: "header-btn", onclick: move |_| app.close_dialog(), "Close" }
        button {
            class: "header-btn primary",
            onclick: move |_| {
                app.close_dialog();
                run(open_show(app, id.clone(), None));
            },
            "Open series"
        }
    };
    let shown = match &*episodes.read() {
        None => loading("Loading episodes..."),
        Some(Err(_)) => rsx! {
            Empty { symbol: icons::ERROR, title: "Failed to load episodes" }
        },
        Some(Ok(episodes)) => rsx! {
            div { class: "row-list",
                for episode in episodes.iter().take(SHOWN_AT_MOST).cloned() {
                    div { key: "{episode.id}", class: "row-item",
                        div { class: "row-text",
                            div { class: "row-title",
                                {format::episode(&episode.episode.clone().unwrap_or(episode.episode_number.to_string()))}
                            }
                            div { class: "hint", "{episode.title}" }
                        }
                        button {
                            class: "header-btn",
                            onclick: {
                                let show = title.clone();
                                move |_| {
                                    let wanted = serde_json::json!({
                                        "episodeId": episode.id,
                                        "title": episode.title,
                                        "seriesTitle": show,
                                    });
                                    run(add_one(app, wanted));
                                }
                            },
                            {icon(icons::PLUS)}
                            " Add"
                        }
                    }
                }
            }
        },
    };
    rsx! {
        Frame { title: title.clone(), footer, {shown} }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn episodes_of_a_show_share_one_card() {
        let episode = |id: &str, series: Option<&str>, is_premiere| Announced {
            id: id.into(),
            series_id: series.map(Into::into),
            is_premiere,
            ..Announced::default()
        };
        let shows = by_show(vec![
            episode("E1", Some("S1"), false),
            episode("E2", None, false),
            episode("E3", Some("S1"), true),
        ]);
        let found: Vec<_> = shows
            .iter()
            .map(|show| (show.id.as_str(), show.episodes, show.has_premiere))
            .collect();
        assert_eq!(found, [("S1", 2, true), ("E2", 1, false)]);
        assert_eq!(shows[0].next.id, "E1");
    }
}
