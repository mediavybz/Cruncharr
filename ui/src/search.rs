//! The search in the top bar. It takes names, and links to Crunchyroll.

use dioxus::core::Task;
use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::json;

use crate::add_download::{open_show, Target};
use crate::app::{use_app, App};
use crate::browser::{self, run};
use crate::catalog::Series;
use crate::library::LibraryBadge;
use crate::requests;
use crate::widgets::Artwork;
use crate::{http, icons};

const PAUSE_IN_TYPING: u32 = 200;
const SHOWN_AT_MOST: usize = 50;

#[derive(Default)]
struct Results {
    series: Vec<Series>,
    /// Shown if there are none, or below them.
    note: &'static str,
}

/// What a link to Crunchyroll leads to.
#[derive(Debug, PartialEq)]
enum Link {
    Show(String),
    Episode(String),
}

/// `None` if the text is not a link at all.
fn link(text: &str) -> Option<Result<Link, &'static str>> {
    const OTHER: &str = "Use a Crunchyroll series or episode URL.";
    let lower = text.to_ascii_lowercase();
    let start = ["https://", "http://"]
        .iter()
        .find(|start| lower.starts_with(**start))?;
    let (host, path) = text[start.len()..].split_once('/').unwrap_or_default();
    let host = host.to_ascii_lowercase();
    if host != "crunchyroll.com" && host != "www.crunchyroll.com" {
        return Some(Err(OTHER));
    }
    let path = path.split(['?', '#']).next().unwrap_or_default();
    let parts: Vec<_> = path.split('/').collect();
    let after = |name: &str| {
        let id = parts.iter().skip_while(|part| **part != name).nth(1)?;
        let is_id = |letter: char| letter.is_ascii_alphanumeric() || letter == '-' || letter == '_';
        (!id.is_empty() && id.chars().all(is_id)).then(|| (*id).to_owned())
    };
    let found = after("series")
        .map(Link::Show)
        .or_else(|| after("watch").map(Link::Episode));
    Some(found.ok_or(OTHER))
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct LinkedEpisode {
    id: String,
    series_id: Option<String>,
    series_title: String,
    episode: Option<String>,
    thumbnail_url: Option<String>,
    audio_locale: Option<String>,
}

async fn follow(app: App, link: Link) {
    let id = match link {
        Link::Show(id) => return open_show(app, id, None).await,
        Link::Episode(id) => id,
    };
    let path = format!("/api/v1/series/resolve-episode/{}", http::part(&id));
    let episode: LinkedEpisode = match http::get(&path).await {
        Ok(episode) => episode,
        Err(failure) => return app.fail_because("Could not load this episode", failure),
    };
    let audio = episode.audio_locale.unwrap_or_default();
    let is_added_at_once = app
        .settings
        .peek()
        .is_on("addDownload.singleEpisodeInstantAdd");
    if is_added_at_once && app.account.peek().can_download() {
        let label = episode.episode.unwrap_or_default();
        let mut wanted = requests::number(&label);
        wanted["episodeId"] = json!(episode.id);
        wanted["seriesTitle"] = json!(episode.series_title);
        wanted["title"] = json!(format!("{} — E{label}", episode.series_title));
        wanted["thumbnailUrl"] = json!(episode.thumbnail_url);
        if !audio.is_empty() {
            wanted["selectedDubs"] = json!([audio]);
        }
        return requests::add_one(app, wanted).await;
    }
    let target = Target {
        episode: episode.id,
        audio,
    };
    open_show(app, episode.series_id.unwrap_or_default(), Some(target)).await;
}

/// The answers of the server, then what the catalog of the page knows besides.
fn merged(found: Vec<Series>, known: Vec<Series>) -> Vec<Series> {
    let mut all: Vec<Series> = Vec::new();
    for series in found.into_iter().chain(known) {
        if all.len() < SHOWN_AT_MOST && all.iter().all(|other| other.id != series.id) {
            all.push(series);
        }
    }
    all
}

#[component]
pub fn Search() -> Element {
    let app = use_app();
    let mut text = use_signal(String::new);
    let mut results = use_signal(|| None::<Results>);
    let mut running = use_signal(|| None::<Task>);

    let mut close = move || {
        if let Some(task) = running.take() {
            task.cancel();
        }
        results.set(None);
    };
    // A new search ends the one before, so an old answer cannot replace a newer one.
    let mut look = move |wait: u32| {
        close();
        let query = text.peek().trim().to_owned();
        if query.is_empty() {
            return;
        }
        let known = app.catalog.peek().find(&query);
        results.set(Some(Results {
            series: known.clone(),
            note: "Searching…",
        }));
        running.set(Some(spawn(async move {
            browser::pause(wait).await;
            if let Some(link) = link(&query) {
                results.set(None);
                match link {
                    Ok(link) => run(follow(app, link)),
                    Err(reason) => app.fail(reason),
                }
                return;
            }
            let path = format!("/api/v1/series/search?query={}", http::part(&query));
            results.set(Some(match http::get::<Vec<Series>>(&path).await {
                Ok(found) => {
                    let series = merged(found, app.catalog.peek().find(&query));
                    Results {
                        series,
                        note: "No results found",
                    }
                }
                Err(_) if known.is_empty() => Results {
                    series: known,
                    note: "Search unavailable. Please try again.",
                },
                Err(_) => {
                    let note = "Showing cached matches. Live search is unavailable.";
                    Results {
                        series: known,
                        note,
                    }
                }
            }));
        })));
    };
    browser::use_way_out(".global-search", move || {
        if results.peek().is_some() {
            close();
        }
    });

    let open = move |series: Series| {
        close();
        text.set(String::new());
        if series.is_episode() {
            let audio = series.audio_locales.first().cloned().unwrap_or_default();
            let target = Target {
                episode: series.id,
                audio,
            };
            run(open_show(app, series.series_id, Some(target)));
        } else {
            let settings = app.settings.peek();
            if settings.is_on("addDownload.searchAddToHistory") && settings.is_on("history.enabled")
            {
                run(add_to_history(app, series.id.clone()));
            }
            run(open_show(app, series.id, None));
        }
    };
    let shown = results.read();
    rsx! {
        div { class: "search-field global-search",
            {icons::icon(icons::SEARCH)}
            input {
                r#type: "text",
                id: "global-search",
                placeholder: "Search movies and series...",
                "aria-label": "Search movies and series",
                autocomplete: "off",
                value: "{text}",
                oninput: move |event| {
                    text.set(event.value());
                    look(PAUSE_IN_TYPING);
                },
                onkeydown: move |event| {
                    if event.key() == Key::Enter {
                        event.prevent_default();
                        look(0);
                    }
                },
            }
            if let Some(shown) = shown.as_ref() {
                div { class: "search-popup", id: "global-search-popup",
                    for series in shown.series.clone() {
                        Found {
                            key: "{series.id}",
                            series: series.clone(),
                            onopen: {
                                let mut open = open;
                                move |_| open(series.clone())
                            },
                        }
                    }
                    if shown.series.is_empty() || shown.note.starts_with("Showing") {
                        div { class: "popup-note", "{shown.note}" }
                    }
                }
            }
        }
    }
}

#[component]
fn Found(series: Series, onopen: EventHandler) -> Element {
    let kind = match (series.is_episode(), series.is_movie()) {
        (true, _) => format!("Episode · {}", series.series_title),
        (_, true) => "Movie ".into(),
        _ => "Series ".into(),
    };
    rsx! {
        div {
            class: "search-result-item",
            onclick: move |_| {
                if !browser::is_marking_text() {
                    onopen.call(());
                }
            },
            div { class: "search-result-poster", Artwork { address: series.picture() } }
            div { class: "search-result-info",
                div { class: "search-result-title", "{series.title}" }
                div { class: "search-result-type",
                    "{kind}"
                    if !series.is_episode() {
                        LibraryBadge { id: series.id.clone(), title: series.title.clone() }
                    }
                }
                div { class: "search-result-desc", "{series.description}" }
            }
        }
    }
}

async fn add_to_history(app: App, series: String) {
    let path = format!("/api/v1/history/update-series/{}", http::part(&series));
    if let Err(failure) = http::act(&path).await {
        app.fail_because("Could not add series to History", failure);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_to_shows_and_episodes_are_followed() {
        let show = link("https://www.crunchyroll.com/series/GG5H5XQX4/frieren");
        assert_eq!(show, Some(Ok(Link::Show("GG5H5XQX4".into()))));
        let episode = link("HTTPS://crunchyroll.com/de/watch/G4VUQ588P?x=/series/Y");
        assert_eq!(episode, Some(Ok(Link::Episode("G4VUQ588P".into()))));
        assert_eq!(link("frieren"), None);
        assert!(matches!(
            link("https://example.com/series/GG5H5XQX4"),
            Some(Err(_))
        ));
        assert!(matches!(
            link("https://www.crunchyroll.com/news"),
            Some(Err(_))
        ));
        assert!(matches!(link("https://"), Some(Err(_))));
    }

    #[test]
    fn a_show_is_listed_once_and_live_answers_come_first() {
        let series = |id: &str, title: &str| Series {
            id: id.into(),
            title: title.into(),
            ..Series::default()
        };
        let all = merged(
            vec![series("G1", "One, live"), series("G2", "Two")],
            vec![series("G1", "One, known"), series("G3", "Three")],
        );
        let titles: Vec<_> = all.iter().map(|series| series.title.as_str()).collect();
        assert_eq!(titles, ["One, live", "Two", "Three"]);
    }
}
