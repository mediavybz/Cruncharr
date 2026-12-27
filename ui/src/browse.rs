//! Every show of Crunchyroll, with filters.

use std::collections::BTreeSet;

use dioxus::prelude::*;

use crate::add_download::open_show;
use crate::app::use_app;
use crate::browser::run;
use crate::catalog::{self, Series};
use crate::format;
use crate::icons::{self, icon};
use crate::languages::LANGUAGES;
use crate::library::{self, Library};
use crate::widgets::{loading, title, Empty, LoadFailure, Poster, Switch};

/// Cards that are added each time the end of the list comes into view.
const BATCH: usize = 96;

/// Ratings for television and films from the youngest to the oldest viewers. Others come last.
const RATINGS: [&str; 12] = [
    "TV-Y", "TV-Y7", "G", "TV-G", "PG", "TV-PG", "PG-13", "TV-14", "TV-MA", "R", "NC-17", "X",
];

#[derive(Debug, Clone, Default, PartialEq)]
struct Filter {
    dub: String,
    ratings: BTreeSet<String>,
    without_library: bool,
}

/// The filter is kept for as long as the page is open.
static FILTER: GlobalSignal<Filter> = Signal::global(Filter::default);

impl Filter {
    fn shows(&self, series: &Series, library: &Library) -> bool {
        let is_rated = |code: &String| self.ratings.contains(&code.to_uppercase());
        (self.dub.is_empty() || series.audio_locales.contains(&self.dub))
            && (self.ratings.is_empty() || series.maturity_ratings.iter().any(is_rated))
            && !(self.without_library
                && library.is_known()
                && !library.lacks(&series.id, &series.title))
    }
}

/// The ratings that shows have, so that no choice leads to an empty list.
fn ratings(series: &[Series]) -> Vec<String> {
    let codes = series.iter().flat_map(|series| &series.maturity_ratings);
    let known: BTreeSet<_> = codes
        .filter(|code| !code.is_empty())
        .map(|code| code.to_uppercase())
        .collect();
    let mut known: Vec<_> = known.into_iter().collect();
    let rank = |code: &String| {
        RATINGS
            .iter()
            .position(|known| known == code)
            .unwrap_or(RATINGS.len())
    };
    known.sort_by_key(rank);
    known
}

fn episodes(series: &Series) -> String {
    match series.episode_count {
        _ if series.is_movie() => "Movie".into(),
        None => "Episode count unavailable".into(),
        Some(0) => "No episodes currently listed".into(),
        Some(count) => format::count(count, "episode"),
    }
}

#[component]
pub fn Browse() -> Element {
    let app = use_app();
    use_hook(|| {
        run(catalog::load(app));
        run(library::load(app));
    });
    let mut shown = use_signal(|| BATCH);
    let list = use_memo(move || {
        let (catalog, library, filter) = (app.catalog.read(), app.library.read(), FILTER.read());
        let found = catalog
            .series
            .iter()
            .filter(|series| filter.shows(series, &library));
        found.cloned().collect::<Vec<_>>()
    });
    // Another filter starts at the top, a new state of Sonarr does not.
    use_effect(move || {
        FILTER.read();
        shown.set(BATCH);
    });
    let (catalog, library, filter) = (app.catalog.read(), app.library.read(), FILTER.read());
    let list = list.read();
    let content = if catalog.series.is_empty() {
        match catalog.problem {
            Some(_) => rsx! {
                LoadFailure {
                    title: "Failed to load series",
                    onretry: move |_| run(catalog::load_again(app)),
                }
            },
            None => loading("Loading series..."),
        }
    } else if list.is_empty() {
        rsx! {
            Empty { symbol: icons::SEARCH, title: "No series found" }
        }
    } else {
        rsx! {
            div { class: "history-poster-grid",
                for series in list.iter().take(shown()).cloned() {
                    Poster {
                        key: "{series.id}",
                        title: series.title.clone(),
                        picture: series.picture(),
                        is_movie: series.is_movie(),
                        library_id: series.id.clone(),
                        lines: vec![episodes(&series)],
                        onopen: move |_| run(open_show(app, series.id.clone(), None)),
                    }
                }
            }
            if shown() < list.len() {
                // A new element for each batch: it only tells when it comes into view.
                div {
                    key: "{shown}",
                    id: "browse-load-more",
                    onvisible: move |event| {
                        if event.data().is_intersecting().unwrap_or(true) {
                            shown += BATCH;
                        }
                    },
                    button { class: "header-btn", onclick: move |_| shown += BATCH,
                        "Load more ({list.len() - shown()} remaining)"
                    }
                }
            }
        }
    };
    rsx! {
        {title(
            "Browse All Series",
            "Crunchyroll’s catalog for your region, including titles with no episodes currently listed",
        )}
        div { class: "browse-filter-bar",
            label { class: "browse-filter-label",
                "Dub language "
                select {
                    class: "form-select",
                    id: "browse-dub-filter",
                    onchange: move |event| FILTER.write().dub = event.value(),
                    option { value: "", "All languages" }
                    for (code, name) in LANGUAGES {
                        option { value: code, selected: filter.dub == code, "{name}" }
                    }
                }
            }
            div { class: "season-tabs", role: "group", "aria-label": "Maturity rating",
                for code in ratings(&catalog.series) {
                    RatingButton { key: "{code}", is_on: filter.ratings.contains(&code), code }
                }
                if !filter.ratings.is_empty() {
                    button {
                        class: "season-tab",
                        onclick: move |_| FILTER.write().ratings.clear(),
                        {icon(icons::X)}
                        " Clear"
                    }
                }
            }
            Switch {
                label: "Hide series in Sonarr",
                is_on: filter.without_library,
                disabled: !library.is_known(),
                onchange: move |is_on| FILTER.write().without_library = is_on,
            }
        }
        div { class: "result-line",
            span {
                if !catalog.series.is_empty() {
                    "{list.len()} of {catalog.series.len()} series"
                }
            }
            span { role: "status", {library.note(filter.without_library)} }
        }
        div { id: "browse-content", {content} }
    }
}

#[component]
fn RatingButton(code: String, is_on: bool) -> Element {
    rsx! {
        button {
            class: if is_on { "season-tab active" } else { "season-tab" },
            "aria-pressed": "{is_on}",
            onclick: move |_| {
                let mut filter = FILTER.write();
                if !filter.ratings.remove(&code) {
                    filter.ratings.insert(code.clone());
                }
            },
            "{code}"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rated(codes: &[&str]) -> Series {
        Series {
            maturity_ratings: codes.iter().map(|code| (*code).into()).collect(),
            ..Series::default()
        }
    }

    #[test]
    fn ratings_go_from_young_to_old() {
        let series = [
            rated(&["TV-MA", "odd"]),
            rated(&["tv-14", "PG"]),
            rated(&["TV-14", ""]),
        ];
        assert_eq!(ratings(&series), ["PG", "TV-14", "TV-MA", "ODD"]);
    }

    #[test]
    fn a_show_needs_one_of_the_ratings_and_the_dub() {
        let library = Library::default();
        let ratings = BTreeSet::from(["TV-14".to_owned()]);
        let mut filter = Filter {
            ratings,
            ..Filter::default()
        };
        let mut series = rated(&["PG", "tv-14"]);
        assert!(filter.shows(&series, &library));
        assert!(!filter.shows(&rated(&["PG"]), &library));
        filter.dub = "de-DE".into();
        assert!(!filter.shows(&series, &library));
        series.audio_locales = vec!["ja-JP".into(), "de-DE".into()];
        assert!(filter.shows(&series, &library));
        // Without a list from Sonarr nothing can be hidden.
        filter.without_library = true;
        assert!(filter.shows(&series, &library));
    }

    #[test]
    fn shows_without_episodes_stay_and_say_so() {
        let mut series = Series {
            episode_count: Some(0),
            ..Series::default()
        };
        assert_eq!(episodes(&series), "No episodes currently listed");
        series.episode_count = Some(1);
        assert_eq!(episodes(&series), "1 episode");
    }
}
