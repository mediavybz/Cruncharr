//! Every show of Crunchyroll, kept so that Browse and the search answer at once.

use std::rc::Rc;

use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

use crate::app::App;
use crate::browser::{self, pause};
use crate::dates::now;
use crate::{http, library};

const KEPT_AS: &str = "cruncharrBrowseCatalogV3";
const FRESH_FOR: f64 = 15.0 * 60_000.0;
const LONGEST_LOAD: u32 = 50_000;
const FOUND_AT_MOST: usize = 30;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Series {
    pub id: String,
    pub title: String,
    pub description: String,
    /// `series`, `movie_listing`, or `episode` for an episode that a search found.
    pub content_type: String,
    pub cover_art_url: String,
    pub thumbnail_url: String,
    pub episode_count: Option<usize>,
    pub audio_locales: Vec<String>,
    pub maturity_ratings: Vec<String>,
    /// The show of an episode.
    #[serde(skip_serializing)]
    pub series_id: String,
    #[serde(skip_serializing)]
    pub series_title: String,
    #[serde(skip_serializing)]
    pub on_crunchyroll: bool,
    /// As `2026-10-04`.
    #[serde(skip_serializing)]
    pub start_date: Option<String>,
}

impl Series {
    pub fn is_movie(&self) -> bool {
        self.content_type == "movie_listing"
    }

    pub fn is_episode(&self) -> bool {
        self.content_type == "episode"
    }

    pub fn picture(&self) -> String {
        let address = if self.cover_art_url.is_empty() {
            &self.thumbnail_url
        } else {
            &self.cover_art_url
        };
        address.clone()
    }
}

#[derive(Debug, Clone, Default)]
pub struct Catalog {
    pub series: Rc<Vec<Series>>,
    loaded_at: f64,
    is_loading: bool,
    pub problem: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Kept {
    cached_at: f64,
    series: Rc<Vec<Series>>,
}

impl Catalog {
    fn is_fresh(&self) -> bool {
        !self.series.is_empty() && now() - self.loaded_at < FRESH_FOR
    }

    /// Shows whose title has all the words, the closest first.
    pub fn find(&self, text: &str) -> Vec<Series> {
        find(&self.series, text)
    }
}

fn find(series: &[Series], text: &str) -> Vec<Series> {
    let text = text.trim().to_lowercase();
    let words: Vec<_> = text.split_whitespace().collect();
    if words.is_empty() {
        return Vec::new();
    }
    let mut found: Vec<_> = series
        .iter()
        .map(|series| (series.title.to_lowercase(), series))
        .filter(|(title, _)| words.iter().all(|word| title.contains(word)))
        .map(|(title, series)| {
            let rank = match title.find(&text) {
                Some(0) if title == text => 0,
                Some(0) => 1,
                Some(_) => 2,
                None => 3,
            };
            ((rank, title), series)
        })
        .collect();
    found.sort_by(|(one, _), (other, _)| one.cmp(other));
    found
        .into_iter()
        .take(FOUND_AT_MOST)
        .map(|(_, series)| series.clone())
        .collect()
}

/// What this tab still knows from before it was reloaded.
fn restore() -> Option<Kept> {
    let kept: Kept = serde_json::from_str(&browser::kept(KEPT_AS)?).ok()?;
    let is_fresh = now() - kept.cached_at < FRESH_FOR && !kept.series.is_empty();
    if !is_fresh {
        browser::keep(KEPT_AS, None);
    }
    is_fresh.then_some(kept)
}

/// Loads the catalog unless a fresh one is there. Asking twice at the same time loads it once.
pub async fn load(mut app: App) {
    if app.catalog.peek().is_loading || app.catalog.peek().is_fresh() {
        return;
    }
    if let Some(kept) = restore() {
        app.catalog.set(Catalog {
            series: kept.series,
            loaded_at: kept.cached_at,
            ..Catalog::default()
        });
        return;
    }
    app.catalog.write().is_loading = true;
    let answer = http::get_within::<Vec<Series>>("/api/v1/series/all", LONGEST_LOAD).await;
    let mut catalog = app.catalog.write();
    catalog.is_loading = false;
    let series = match answer {
        Ok(series) if !series.is_empty() => Rc::new(series),
        Ok(_) => {
            catalog.problem = Some("The catalog is empty".into());
            return;
        }
        Err(failure) => {
            catalog.problem = Some(failure.to_string());
            return;
        }
    };
    let kept = Kept {
        cached_at: now(),
        series,
    };
    if let Ok(text) = serde_json::to_string(&kept) {
        browser::keep(KEPT_AS, Some(&text));
    }
    *catalog = Catalog {
        series: kept.series,
        loaded_at: kept.cached_at,
        ..Catalog::default()
    };
}

pub async fn load_again(mut app: App) {
    app.catalog.write().problem = None;
    load(app).await;
}

/// Gets ready for Browse and the search once the page itself is there.
pub async fn prepare(app: App) {
    pause(1_000).await;
    load(app).await;
    library::load(app).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn titles(text: &str) -> Vec<String> {
        let named = |title: &str| Series {
            title: title.into(),
            ..Series::default()
        };
        let series = [
            named("My Hero Academia: Vigilantes"),
            named("The Hero"),
            named("Hero"),
            named("Heroines"),
            named("Naruto"),
        ];
        find(&series, text)
            .into_iter()
            .map(|series| series.title)
            .collect()
    }

    #[test]
    fn the_closest_titles_come_first() {
        let expected = [
            "Hero",
            "Heroines",
            "My Hero Academia: Vigilantes",
            "The Hero",
        ];
        assert_eq!(titles(" hero "), expected);
    }

    #[test]
    fn every_word_must_be_in_the_title_in_any_order() {
        assert_eq!(titles("vigilantes hero"), ["My Hero Academia: Vigilantes"]);
        assert!(titles("hero naruto").is_empty());
        assert!(titles("  ").is_empty());
    }
}
