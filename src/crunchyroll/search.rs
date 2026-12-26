//! Finds series, films and episodes by name, or by a link to a series.

use std::cmp::Reverse;
use std::collections::HashSet;
use std::sync::LazyLock;

use regex::Regex;
use reqwest::StatusCode;
use url::Url;

use super::answers::{CatalogEntry, SearchGroup};
use super::catalog::Catalog;
use crate::catalog::Series;
use crate::http::Failure;

const PAGE: usize = 100;
/// Crunchyroll sometimes ranks an exact title after the first pages of a broad search, so these
/// are always read, and then more until the exact title turns up.
const USUAL_PAGES: usize = 3;
const MOST_PAGES: usize = 10;
const MOST_SHOWS: usize = 200;
const MOST_EPISODES: usize = 25;

impl Catalog {
    pub async fn search(&self, query: &str) -> Result<Vec<Series>, Failure> {
        if let Some(id) = series_id(query) {
            return match self.series(&id, None).await {
                Err(failure) if failure.status == Some(StatusCode::NOT_FOUND) => Ok(Vec::new()),
                result => result.map(|series| vec![series]),
            };
        }
        let mut groups: Vec<SearchGroup> = Vec::new();
        for page in 0..MOST_PAGES {
            let start = page * PAGE;
            let parameters = [
                ("q", query),
                ("n", &PAGE.to_string()),
                ("start", &start.to_string()),
                ("type", "top_results,series,movie_listing,episode,music"),
            ];
            let found = match self.load("/content/v2/discover/search", &parameters).await {
                Ok(found) => found,
                Err(failure) if page == 0 => return Err(failure),
                Err(failure) => {
                    tracing::warn!("Page {} of the search is missing: {failure}", page + 1);
                    break;
                }
            };
            let has_more = has_next_page(&found.items, start);
            groups.extend(found.items);
            if !has_more || page + 1 >= USUAL_PAGES && has_exact_title(&groups, query) {
                break;
            }
        }
        Ok(ranked(groups, query))
    }
}

fn is_show(group: &SearchGroup) -> bool {
    matches!(group.kind.as_str(), "series" | "movie_listing")
}

fn has_next_page(groups: &[SearchGroup], start: usize) -> bool {
    groups
        .iter()
        .any(|group| is_show(group) && group.count > start + group.items.len())
}

fn has_exact_title(groups: &[SearchGroup], query: &str) -> bool {
    let query = query.trim().to_lowercase();
    let mut shows = groups
        .iter()
        .filter(|group| is_show(group))
        .flat_map(|group| &group.items);
    shows.any(|show| show.title.to_lowercase() == query)
}

/// The shows, best match first, and then single episodes. An OVA is often known by its own name
/// and not by that of its show.
fn ranked(groups: Vec<SearchGroup>, query: &str) -> Vec<Series> {
    let mut shows: Vec<(String, CatalogEntry)> = Vec::new();
    let mut episodes: Vec<CatalogEntry> = Vec::new();
    for group in groups {
        let is_show = is_show(&group);
        let items = group
            .items
            .into_iter()
            .filter(|item| !item.id.trim().is_empty());
        if is_show {
            shows.extend(items.map(|item| (group.kind.clone(), item)));
        } else if group.kind == "episode" {
            episodes.extend(items.filter(|item| !item.episode_metadata.series_id.is_empty()));
        }
    }
    let query = query.trim().to_lowercase();
    let mut known = HashSet::new();
    shows.sort_by_key(|(_, show)| Reverse(relevance(&show.title, &query)));
    shows.retain(|(_, show)| known.insert(show.id.clone()));

    // Each dub of an episode is a result of its own.
    let mut known = HashSet::new();
    episodes.retain(|episode| {
        known.insert((
            episode.episode_metadata.series_id.clone(),
            episode.title.clone(),
        ))
    });
    episodes.sort_by_key(|episode| Reverse(relevance(&episode.title, &query)));

    let shows = shows
        .into_iter()
        .take(MOST_SHOWS)
        .map(|(kind, show)| show.into_series(&kind));
    shows
        .chain(episodes.into_iter().take(MOST_EPISODES).map(into_episode))
        .collect()
}

fn into_episode(entry: CatalogEntry) -> Series {
    let show = entry.episode_metadata.clone();
    let thumbnail_url = entry.images.best("thumbnail");
    Series {
        series_id: Some(show.series_id),
        series_title: Some(show.series_title),
        audio_locales: Some(show.audio_locale)
            .filter(|code| !code.is_empty())
            .into_iter()
            .collect(),
        thumbnail_url,
        cover_art_url: None,
        ..entry.into_series("episode")
    }
}

/// How well a title matches a search in lower case.
fn relevance(title: &str, query: &str) -> u8 {
    let title = title.to_lowercase();
    if query.is_empty() {
        0
    } else if title == query {
        4
    } else if title.starts_with(query) {
        3
    } else if title.contains(query) {
        2
    } else {
        query
            .split_whitespace()
            .all(|word| title.contains(word))
            .into()
    }
}

/// The id in the address of a series, or the text itself if it is an id.
fn series_id(query: &str) -> Option<String> {
    let query = query.trim();
    if is_id(query) {
        return Some(query.to_owned());
    }
    let address = Url::parse(query).ok()?;
    let mut parts = address.path_segments()?;
    parts.find(|part| part.eq_ignore_ascii_case("series"))?;
    parts.next().filter(|id| is_id(id)).map(String::from)
}

/// The id in the address of a series or an episode, or the text itself if it is no address.
pub fn id_from_link(text: &str) -> String {
    let text = text.trim();
    let Ok(address) = Url::parse(text) else {
        return text.to_owned();
    };
    let parts: Vec<_> = address
        .path()
        .split('/')
        .filter(|part| !part.is_empty())
        .collect();
    let after_kind = parts.windows(2).find(|pair| {
        pair[0].eq_ignore_ascii_case("series") || pair[0].eq_ignore_ascii_case("watch")
    });
    let id = after_kind.map(|pair| pair[1]);
    let id = id.or_else(|| parts.iter().copied().find(|part| is_id(part)));
    id.or(parts.last().copied()).unwrap_or(text).to_owned()
}

fn is_id(text: &str) -> bool {
    static ID: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[A-Z0-9]{8,16}$").unwrap());
    ID.is_match(text) && text.contains(|letter: char| letter.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crunchyroll::answers::read_page;

    fn groups(text: &str) -> Vec<SearchGroup> {
        read_page(&format!(r#"{{"data":[{text}]}}"#)).unwrap().items
    }

    fn ids(found: &[Series]) -> Vec<&str> {
        found.iter().map(|item| item.id.as_str()).collect()
    }

    #[test]
    fn the_best_match_comes_first_and_everything_once() {
        let found = ranked(
            groups(
                r#"{"type":"series","items":[{"id":"FUZZY","title":"A Fuzzy Family Show"},
                                             {"id":"BOTH","title":"Duplicate"},
                                             {"id":"WORDS","title":"White Code, Family SPY x"}]},
                   {"type":"movie_listing","items":[{"id":"EXACT","title":"SPY x FAMILY CODE: White"},
                                                    {"id":"BOTH","title":"Duplicate"}]},
                   {"type":"music","items":[{"id":"SONG","images":{"thumbnail":[{"width":480,"source":"x"}]}}]}"#,
            ),
            "spy x family code: white",
        );
        assert_eq!(ids(&found), ["EXACT", "FUZZY", "BOTH", "WORDS"]);
        assert_eq!(found[0].content_type, "movie_listing");
    }

    #[test]
    fn an_episode_is_listed_once_after_the_shows() {
        let found = ranked(
            groups(
                r#"{"type":"episode","count":3,"items":[
                    {"id":"G50UZ7VZ2","title":"Japanese Hospitality (The Attendant Is a Dragon)",
                     "images":{"thumbnail":[[{"width":320,"source":"ova.jpg"}]]},
                     "episode_metadata":{"series_id":"G6497Z43Y","series_title":"Dragon Maid","audio_locale":"en-US"}},
                    {"id":"GQJUGE901","title":"Japanese Hospitality (The Attendant Is a Dragon)",
                     "episode_metadata":{"series_id":"G6497Z43Y","audio_locale":"ja-JP"}},
                    {"id":"NOSHOW","title":"Japanese Hospitality trailer"}]},
                   {"type":"series","count":1,"items":[{"id":"G6NQV80X6","title":"Japanese Classics"}]}"#,
            ),
            "Japanese Hospitality",
        );
        assert_eq!(ids(&found), ["G6NQV80X6", "G50UZ7VZ2"]);
        let episode = &found[1];
        assert_eq!(episode.series_id.as_deref(), Some("G6497Z43Y"));
        assert_eq!(episode.series_title.as_deref(), Some("Dragon Maid"));
        assert_eq!(episode.audio_locales, ["en-US"]);
        assert_eq!(episode.thumbnail_url.as_deref(), Some("ova.jpg"));
    }

    #[test]
    fn only_shows_decide_whether_to_read_on() {
        let first = groups(
            r#"{"type":"series","count":3,"items":[{"id":"A","title":"MISSING SHOW"},{"id":"B"}]},
               {"type":"episode","count":5000,"items":[{"id":"C","title":"Other Show"}]}"#,
        );
        assert!(has_next_page(&first, 0));
        assert!(!has_next_page(&first, 1));
        assert!(has_exact_title(&first, " Missing Show"));
        assert!(!has_exact_title(&first, "Other Show"));
    }

    #[test]
    fn links_lead_to_what_they_name() {
        let series = "https://www.crunchyroll.com/de/series/GYZJ43JMR/that-time-i-got";
        let episode = "https://www.crunchyroll.com/watch/G14U411V1/demons-and-strategies";
        assert_eq!(series_id(series).as_deref(), Some("GYZJ43JMR"));
        assert_eq!(series_id("GYZJ43JMR").as_deref(), Some("GYZJ43JMR"));
        assert_eq!(series_id(episode), None);
        assert_eq!(series_id("NARUTOSHIPPUDEN"), None);
        assert_eq!(id_from_link(series), "GYZJ43JMR");
        assert_eq!(id_from_link(episode), "G14U411V1");
        assert_eq!(id_from_link(" GYZJ43JMR "), "GYZJ43JMR");
    }
}
