//! Which shows Sonarr has, for the badges on posters.

use std::collections::{HashMap, HashSet};

use dioxus::prelude::*;
use serde::Deserialize;
use unicode_normalization::char::is_combining_mark;
use unicode_normalization::UnicodeNormalization;

use crate::app::{use_app, App};
use crate::browser::{pause, run};
use crate::dates::now;
use crate::{format, http};

const FRESH_FOR: f64 = 60_000.0;
const NEXT_LOOK: u32 = 2_000;

#[derive(Debug, Clone, Default)]
pub struct Library {
    /// `None` without Sonarr.
    index: Option<Index>,
    /// Shows whose match in Sonarr is not certain yet.
    pending: HashSet<String>,
    is_matching: bool,
    has_failed: bool,
    checked_at: f64,
    is_loading: bool,
}

#[derive(Debug, Clone, Default)]
struct Index {
    series: Vec<Series>,
    by_id: HashMap<String, Match>,
    by_title: HashMap<String, Match>,
    /// Shows of which the user said that Sonarr does not have them.
    left_out: HashSet<String>,
}

/// The place in the list. `None` if several series claim the name.
type Match = Option<usize>;

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Series {
    sonarr_series_id: i64,
    title: String,
    titles: Vec<String>,
    crunchyroll_series_ids: Vec<String>,
    episode_file_count: Option<usize>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Answer {
    enabled: bool,
    series: Vec<Series>,
    pending_series_ids: HashSet<String>,
    left_out_series_ids: HashSet<String>,
    matching_in_progress: bool,
    matching_unavailable: bool,
}

impl Index {
    fn new(series: Vec<Series>, left_out: HashSet<String>) -> Self {
        let (mut by_id, mut by_title) = (HashMap::new(), HashMap::new());
        let mut editions = HashMap::new();
        let add = |names: &mut HashMap<String, Match>, name: String, place: usize| {
            if name.is_empty() {
                return;
            }
            let known = names.entry(name).or_insert(Some(place));
            let is_same =
                |known: usize| series[known].sonarr_series_id == series[place].sonarr_series_id;
            if !known.is_some_and(is_same) {
                *known = None;
            }
        };
        for (place, item) in series.iter().enumerate() {
            for id in &item.crunchyroll_series_ids {
                add(&mut by_id, id.clone(), place);
            }
            for title in std::iter::once(&item.title).chain(&item.titles) {
                add(&mut by_title, plain(title), place);
                add(&mut editions, plain(without_year(title)), place);
            }
        }
        // "Trigun" is no proof if Sonarr also has "Trigun (2023)".
        for (title, _) in editions.into_iter().filter(|(_, found)| found.is_none()) {
            by_title.insert(title, None);
        }
        Self {
            series,
            by_id,
            by_title,
            left_out,
        }
    }

    fn find(&self, id: &str, title: &str) -> Option<&Series> {
        if self.left_out.contains(id) {
            return None;
        }
        let found = self
            .by_id
            .get(id)
            .or_else(|| self.by_title.get(&plain(title)));
        Some(&self.series[(*found?)?])
    }
}

/// Only letters and digits, so that case, accents and punctuation do not matter.
fn plain(title: &str) -> String {
    let title = title.replace('&', "and").replace('×', "x");
    let letters = title.nfkd().filter(|letter| !is_combining_mark(*letter));
    letters
        .flat_map(char::to_lowercase)
        .filter(|letter| letter.is_alphanumeric())
        .collect()
}

/// "Trigun (2023)" as "Trigun".
fn without_year(title: &str) -> &str {
    let year = title
        .trim_end()
        .strip_suffix(')')
        .and_then(|title| title.rsplit_once('('));
    match year {
        Some((name, year))
            if year.len() == 4
                && (year.starts_with("19") || year.starts_with("20"))
                && year.bytes().all(|digit| digit.is_ascii_digit()) =>
        {
            name.trim_end()
        }
        _ => title,
    }
}

impl Library {
    pub fn is_known(&self) -> bool {
        self.index.is_some()
    }

    /// Whether the show is certainly not in Sonarr.
    pub fn lacks(&self, id: &str, title: &str) -> bool {
        let found = self.index.as_ref().and_then(|index| index.find(id, title));
        found.is_none() && !self.pending.contains(id)
    }

    /// What to say below the filter for shows that are not in Sonarr.
    pub fn note(&self, is_filtering: bool) -> String {
        let state = if self.is_loading && self.index.is_none() {
            "Checking Sonarr library…"
        } else if self.is_matching {
            "Checking alternate Sonarr titles…"
        } else if self.has_failed && self.index.is_some() {
            "Some Sonarr titles could not be verified; keeping known matches"
        } else if self.has_failed {
            "Sonarr library status unavailable"
        } else {
            ""
        };
        if is_filtering && !self.pending.is_empty() {
            let excluded = self.pending.len();
            return format!(
                "{state} {excluded} unverified series excluded while this filter is on."
            );
        }
        state.to_owned()
    }
}

/// The one label for Sonarr on posters, search results and episodes.
#[derive(Debug, Clone, PartialEq)]
pub struct Badge {
    pub text: &'static str,
    pub detail: String,
    /// The dot is green only then.
    pub has_files: bool,
}

fn badge(library: &Library, id: &str, title: &str) -> Option<Badge> {
    let new = |text, detail: &str, has_files| Badge {
        text,
        detail: detail.to_owned(),
        has_files,
    };
    let found = library
        .index
        .as_ref()
        .and_then(|index| index.find(id, title));
    let Some(series) = found else {
        let text = if library.is_matching {
            "Checking Sonarr…"
        } else {
            "Sonarr match unverified"
        };
        return library.pending.contains(id).then(|| new(text, "", false));
    };
    Some(match series.episode_file_count {
        None => new(
            "In Sonarr",
            "Series is tracked in Sonarr. Open to check episodes.",
            false,
        ),
        Some(0) => new(
            "Tracked in Sonarr",
            "Tracked in Sonarr; no episode files yet.",
            false,
        ),
        Some(files) => {
            let detail = format!(
                "{} in Sonarr. Open the series to check for missing episodes and languages.",
                format::count(files, "episode file")
            );
            new("In Sonarr", &detail, true)
        }
    })
}

/// Loads the list if the known one is older than a minute.
pub async fn load(mut app: App) {
    {
        let library = app.library.peek();
        let is_fresh = library.checked_at > 0.0 && now() - library.checked_at < FRESH_FOR;
        if is_fresh || library.is_loading {
            return;
        }
    }
    app.library.write().is_loading = true;
    let answer = http::get::<Answer>("/api/v1/library/sonarr?background=true").await;
    let mut library = app.library.write();
    match answer {
        Ok(answer) => {
            library.index = answer
                .enabled
                .then(|| Index::new(answer.series, answer.left_out_series_ids));
            library.pending = answer.pending_series_ids;
            library.is_matching = answer.matching_in_progress;
            library.has_failed = answer.matching_unavailable;
        }
        // What was known stays.
        Err(_) => library.has_failed = true,
    }
    library.checked_at = now();
    library.is_loading = false;
    let is_matching = library.is_matching;
    drop(library);
    if is_matching {
        run(async move {
            pause(NEXT_LOOK).await;
            expire(app);
        });
    }
}

/// Loads the list again, after a change or while the server still matches titles.
pub fn expire(mut app: App) {
    app.library.write().checked_at = 0.0;
    run(load(app));
}

#[component]
pub fn SonarrBadge(badge: Badge) -> Element {
    let Badge {
        text,
        detail,
        has_files,
    } = badge;
    rsx! {
        span { class: "library-badge", title: (!detail.is_empty()).then_some(detail),
            span { class: if has_files { "status-dot ok" } else { "status-dot" } }
            "{text}"
        }
    }
}

#[component]
pub fn LibraryBadge(id: String, title: String) -> Element {
    let app = use_app();
    // Drawn again only if this badge changes, not whenever the list was loaded.
    let shown = use_memo(use_reactive!(|(id, title)| badge(
        &app.library.read(),
        &id,
        &title
    )));
    let shown = shown.read().clone();
    rsx! {
        span { class: "library-indicator",
            if let Some(badge) = shown {
                SonarrBadge { badge }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn series(id: i64, title: &str, titles: &[&str], ids: &[&str]) -> Series {
        Series {
            sonarr_series_id: id,
            title: title.into(),
            titles: titles.iter().map(|title| (*title).into()).collect(),
            crunchyroll_series_ids: ids.iter().map(|id| (*id).into()).collect(),
            episode_file_count: Some(1),
        }
    }

    fn index(series: Vec<Series>) -> Index {
        Index::new(series, HashSet::new())
    }

    #[test]
    fn a_show_that_the_user_left_out_of_sonarr_has_no_badge() {
        let left_out = HashSet::from(["G1".to_owned()]);
        let index = Index::new(vec![series(1, "Bokurano", &[], &[])], left_out);
        assert!(index.find("G1", "Bokurano").is_none());
        assert!(index.find("G2", "Bokurano").is_some());
    }

    fn found(index: &Index, id: &str, title: &str) -> Option<i64> {
        index.find(id, title).map(|series| series.sonarr_series_id)
    }

    #[test]
    fn a_title_with_several_editions_needs_a_known_id() {
        let old = series(1, "Trigun", &[], &["GOLD"]);
        let new = series(2, "Trigun (2023)", &[], &["GNEW"]);
        let index = index(vec![old, new]);
        assert_eq!(found(&index, "GNEW", "Trigun"), Some(2));
        assert_eq!(found(&index, "GOTHER", "Trigun"), None);
        assert_eq!(found(&index, "GOTHER", "Trigun (2023)"), Some(2));
    }

    #[test]
    fn titles_and_aliases_match_without_an_id() {
        let index = index(vec![series(
            1,
            "Attack on Titan",
            &["Shingeki no Kyojin"],
            &[],
        )]);
        assert_eq!(found(&index, "G1", "Shingeki no Kyojin"), Some(1));
        assert_eq!(found(&index, "G1", "Attack on Tomorrow"), None);
    }

    #[test]
    fn punctuation_accents_and_the_multiplication_sign_do_not_matter() {
        let index = index(vec![
            series(1, "Pokémon: Black & White", &[], &[]),
            series(2, "SPY×FAMILY", &[], &[]),
            series(3, "Fate!", &[], &[]),
            series(4, "Fate?", &[], &[]),
        ]);
        assert_eq!(found(&index, "", "Pokemon Black and White"), Some(1));
        assert_eq!(found(&index, "", "SPY x FAMILY"), Some(2));
        assert_eq!(found(&index, "", "Fate"), None, "two series have this name");
    }

    #[test]
    fn a_show_whose_match_is_not_certain_is_neither_there_nor_missing() {
        let mut library = Library {
            index: Some(Index::default()),
            ..Library::default()
        };
        library.pending.insert("GPENDING".into());
        assert!(!library.lacks("GPENDING", "One"));
        assert!(library.lacks("GOTHER", "Two"));
        assert_eq!(
            badge(&library, "GPENDING", "One").unwrap().text,
            "Sonarr match unverified"
        );
        library.is_matching = true;
        assert_eq!(
            badge(&library, "GPENDING", "One").unwrap().text,
            "Checking Sonarr…"
        );
    }
}
