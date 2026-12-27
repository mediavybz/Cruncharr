//! The shows of a season as AniList lists them.

use dioxus::prelude::*;
use serde::Deserialize;

use crate::add_download::open_show;
use crate::app::use_app;
use crate::browser::run;
use crate::widgets::{loading, title, Empty, LoadFailure, Poster};
use crate::{dates, format, http, icons};

/// Quarters of the year, as the catalog has them.
const SEASONS: [(&str, &str); 4] = [
    ("winter", "Winter"),
    ("spring", "Spring"),
    ("summer", "Summer"),
    ("fall", "Fall"),
];
const LONGEST_LOAD: u32 = 40_000;

fn season_of(month: u32) -> &'static str {
    SEASONS[month as usize / 3].0
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Series {
    /// Empty if Crunchyroll does not have the show.
    id: String,
    title: String,
    cover_art_url: String,
    thumbnail_url: String,
    episode_count: Option<usize>,
    start_date: String,
    next_air_utc: Option<String>,
    next_episode_number: Option<u32>,
}

impl Series {
    fn episodes(&self) -> String {
        match self.episode_count.filter(|count| *count > 0) {
            Some(count) => format::count(count, "episode"),
            None if self.id.is_empty() => "No Crunchyroll page".into(),
            None => "On Crunchyroll".into(),
        }
    }

    fn next(&self) -> String {
        let time = self
            .next_air_utc
            .as_deref()
            .map(dates::air_time)
            .unwrap_or_default();
        match self.next_episode_number {
            Some(number) if time.is_empty() => format!("Next: Ep {number}"),
            Some(number) => format!("Ep {number} · {time}"),
            None => time,
        }
    }
}

/// The choice is kept for as long as the page is open.
static CHOSEN: GlobalSignal<(&'static str, u32)> =
    Signal::global(|| (season_of(dates::month()), dates::year()));

#[component]
pub fn Seasonal() -> Element {
    let app = use_app();
    // Another choice ends the request before, so an old answer cannot replace a newer one.
    let mut lineup = use_resource(move || async move {
        let (season, year) = CHOSEN();
        let path = format!("/api/v1/series/seasonal?season={season}&year={year}");
        http::get_within::<Vec<Series>>(&path, LONGEST_LOAD).await
    });
    let (season, year) = CHOSEN();
    let is_loading = !lineup.finished();
    let shown = match &*lineup.read() {
        _ if is_loading => loading("Loading seasonal anime..."),
        None => loading("Loading seasonal anime..."),
        Some(Err(_)) => rsx! {
            LoadFailure {
                title: "Failed to load seasonal anime",
                onretry: move |_| lineup.restart(),
            }
        },
        Some(Ok(series)) if series.is_empty() => rsx! {
            Empty {
                symbol: icons::SEARCH,
                title: "No seasonal anime found",
                detail: "Try another season or year",
            }
        },
        Some(Ok(series)) => rsx! {
            div { class: "result-line", {format::count(series.len(), "title")} }
            div { class: "history-poster-grid",
                for show in series.iter().cloned() {
                    Poster {
                        key: "{show.id}{show.title}",
                        title: show.title.clone(),
                        picture: if show.cover_art_url.is_empty() {
                            show.thumbnail_url.clone()
                        } else {
                            show.cover_art_url.clone()
                        },
                        tooltip: if show.id.is_empty() { "Crunchyroll page not found" } else { "" },
                        library_id: show.id.clone(),
                        lines: vec![show.episodes(), dates::start(&show.start_date)],
                        next_air: show.next(),
                        onopen: (!show.id.is_empty()).then(|| {
                            EventHandler::new(move |()| run(open_show(app, show.id.clone(), None)))
                        }),
                    }
                }
            }
        },
    };
    let next_year = dates::year() + 1;
    rsx! {
        {title("Seasonal Anime", "The season's lineup from AniList, matched to Crunchyroll")}
        div { class: "season-tabs", id: "season-tabs",
            for (id, name) in SEASONS {
                button {
                    class: if id == season { "season-tab active" } else { "season-tab" },
                    "aria-pressed": "{id == season}",
                    onclick: move |_| CHOSEN.write().0 = id,
                    "{name}"
                }
            }
            select {
                class: "form-select season-year-select",
                "aria-label": "Year",
                onchange: move |event| {
                    if let Ok(year) = event.value().parse() {
                        CHOSEN.write().1 = year;
                    }
                },
                for choice in (next_year - 5..=next_year).rev() {
                    option { value: "{choice}", selected: choice == year, "{choice}" }
                }
            }
        }
        div { id: "seasonal-content", {shown} }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seasons_follow_the_quarters_of_the_year() {
        let months = [0, 2, 3, 8, 9, 11].map(season_of);
        assert_eq!(
            months,
            ["winter", "winter", "spring", "summer", "fall", "fall"]
        );
    }

    #[test]
    fn a_show_without_a_page_says_so() {
        let mut show = Series::default();
        assert_eq!(show.episodes(), "No Crunchyroll page");
        show.id = "G1".into();
        assert_eq!(show.episodes(), "On Crunchyroll");
        show.episode_count = Some(12);
        assert_eq!(show.episodes(), "12 episodes");
        show.next_episode_number = Some(3);
        assert_eq!(show.next(), "Next: Ep 3");
    }
}
