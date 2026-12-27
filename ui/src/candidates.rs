//! Series or episodes in Sonarr, one of which the user chooses.

use dioxus::prelude::*;
use serde::Deserialize;

use crate::http;
use crate::icons::{self, icon};
use crate::widgets::Empty;

/// One series or episode in Sonarr that can be chosen.
#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    pub id: i32,
    pub name: String,
    pub detail: String,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SonarrSeries {
    /// Its number in this Sonarr, or 0 if it is not there yet.
    pub id: i32,
    title: String,
    year: Option<i32>,
    pub tvdb_id: i32,
}

impl SonarrSeries {
    pub fn as_candidate(&self, id: i32) -> Candidate {
        let year = match self.year {
            Some(year @ 1..) => format!(" ({year})"),
            _ => String::new(),
        };
        // Some titles have the year already.
        let title = self.title.trim_end_matches(&year);
        Candidate {
            id,
            name: format!("{title}{year}"),
            detail: format!("TVDB {}", self.tvdb_id),
        }
    }
}

pub async fn load_series() -> Result<Vec<SonarrSeries>, http::Failure> {
    http::get("/api/v1/sonarr/series").await
}

/// Puts those first that share words with `name`. The rest stays in the order of Sonarr.
pub fn sort_by_likeness(candidates: &mut [Candidate], name: &str) {
    let wanted = words(name);
    let shared = |candidate: &Candidate| {
        let words = words(&candidate.name);
        words.iter().filter(|word| wanted.contains(word)).count()
    };
    candidates.sort_by_cached_key(|candidate| std::cmp::Reverse(shared(candidate)));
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

/// A list that can be searched. `kind` is what is in it, such as "series".
#[component]
pub fn CandidateList(
    candidates: Vec<Candidate>,
    kind: &'static str,
    #[props(default)] current: Option<i32>,
    #[props(default)] is_busy: bool,
    onchoose: EventHandler<i32>,
) -> Element {
    const SHOWN_AT_MOST: usize = 50;
    let mut text = use_signal(String::new);
    let found = candidates.iter().filter(|one| has_text(one, &text.read()));
    let found: Vec<_> = found.collect();
    rsx! {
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
        div { class: "row-list",
            for candidate in found.iter().take(SHOWN_AT_MOST).copied() {
                div { key: "{candidate.id}", class: "row-item",
                    div { class: "row-text",
                        div { class: "row-title", "{candidate.name}" }
                        div { class: "hint", "{candidate.detail}" }
                    }
                    if current == Some(candidate.id) {
                        span { class: "badge badge-done", "Current match" }
                    }
                    button {
                        class: "header-btn",
                        disabled: is_busy,
                        onclick: {
                            let id = candidate.id;
                            move |_| onchoose.call(id)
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

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(name: &str) -> Candidate {
        Candidate {
            id: 7,
            name: name.into(),
            detail: "File in Sonarr".into(),
        }
    }

    #[test]
    fn a_candidate_is_found_by_any_of_its_words() {
        let candidate = candidate("S02E05 · The Last Journey");
        assert!(has_text(&candidate, "") && has_text(&candidate, "journey s02"));
        assert!(!has_text(&candidate, "journey s03"));
        assert_eq!(words("The Last Journey, 2"), ["last", "journey"]);
    }

    #[test]
    fn a_series_is_named_with_its_year_once() {
        let name = |title: &str, year: i32| {
            let series = SonarrSeries {
                title: title.into(),
                year: Some(year),
                ..SonarrSeries::default()
            };
            series.as_candidate(1).name
        };
        assert_eq!(name("Shaman King", 2001), "Shaman King (2001)");
        assert_eq!(name("Shaman King (2021)", 2021), "Shaman King (2021)");
        assert_eq!(name("Announced", 0), "Announced");
    }

    #[test]
    fn likely_ones_come_first() {
        let mut candidates = ["Aria", "Black Lagoon", "Black Butler"].map(candidate);
        sort_by_likeness(&mut candidates, "Black Butler: Book of the Atlantic");
        let names = candidates.map(|candidate| candidate.name);
        assert_eq!(names, ["Black Butler", "Black Lagoon", "Aria"]);
    }
}
