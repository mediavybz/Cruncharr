//! Tells apart a censored, uncut or otherwise different edition of the same season.
//!
//! See `docs/content-editions.md` for what counts as proof.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;
use serde::Serialize;

use super::answers::SeasonDetail;
use super::listing::ListedEpisode;
use super::numbering::without_dub_suffix;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Edition {
    pub label: &'static str,
    pub explanation: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_url: Option<&'static str>,
}

const UNKNOWN: &str = "Edition unknown";
const ANNOUNCEMENT: &str = "https://www.crunchyroll.com/news/latest/2019/4/5/crunchyroll-streams-midnight-occult-civil-servants-tv-anime-and-more";

/// Editions whose label is missing from the catalog, by series and season.
fn verified(series_id: &str, season_id: &str) -> Option<Edition> {
    let (label, explanation) = match (series_id, season_id) {
        ("GRVD1PE0R", "G63K98G46") => (
            "Uncensored",
            "Crunchyroll's original release listing identifies this as the uncensored edition. The \
             current catalog omits that label.",
        ),
        ("GRVD1PE0R", "GRVD1PG4R") => (
            "TV broadcast",
            "Crunchyroll's original release announcement identifies the other edition as the TV \
             broadcast version. The current catalog omits that label.",
        ),
        _ => return None,
    };
    Some(Edition {
        label,
        explanation,
        source_url: Some(ANNOUNCEMENT),
    })
}

pub fn add_editions(series_id: &str, seasons: &[SeasonDetail], episodes: &mut [ListedEpisode]) {
    let mut titles: HashMap<String, Vec<String>> = HashMap::new();
    for episode in episodes
        .iter()
        .filter(|episode| !episode.season_id.is_empty())
    {
        let of_season = titles.entry(episode.season_id.clone()).or_default();
        of_season.push(episode.season_title.trim().to_owned());
    }
    let mut seen = HashSet::new();
    let mut repeated = HashSet::new();
    for first in titles.values().map(|titles| titles[0].to_lowercase()) {
        if !first.is_empty() && !seen.insert(first.clone()) {
            repeated.insert(first);
        }
    }
    let editions: HashMap<_, _> = titles
        .into_iter()
        .filter_map(|(season_id, titles)| {
            let own_title = seasons.iter().find(|season| season.id == season_id);
            let own_title = own_title.map(|season| season.title.as_str());
            let all = titles.iter().map(String::as_str).chain(own_title);
            let labels: BTreeSet<_> = all.filter_map(label_in_title).collect();
            let is_repeated = repeated.contains(&titles[0].to_lowercase());
            let edition = edition(&labels, verified(series_id, &season_id), is_repeated)?;
            Some((season_id, edition))
        })
        .collect();
    for episode in episodes {
        episode.edition = editions.get(&episode.season_id).cloned();
    }
}

fn edition(
    labels: &BTreeSet<&'static str>,
    verified: Option<Edition>,
    is_repeated: bool,
) -> Option<Edition> {
    let (label, explanation) = match labels.len() {
        1 => (
            *labels.first()?,
            "Edition label supplied in Crunchyroll's season title. Broadcast and home-video labels \
             do not by themselves establish censorship status.",
        ),
        2.. => (UNKNOWN, "Crunchyroll supplies conflicting edition labels for this listing."),
        0 if verified.is_some() => return verified,
        0 if is_repeated => (
            UNKNOWN,
            "Crunchyroll uses this same title for multiple listings without specifying an edition. \
             Matching titles or season numbers do not establish whether either version is edited.",
        ),
        0 => return None,
    };
    Some(Edition {
        label,
        explanation,
        source_url: None,
    })
}

fn label_in_title(title: &str) -> Option<&'static str> {
    static SUFFIX: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?ix) (?: \( | \[ | \s[-–—:]\s ) \s*
              (uncensored | censored | uncut | edited | (?:tv\s+)?broadcast
               | director['’]s\s+cut | home\s+video)
              (?: \s+version )? \s* [)\]]? \s*$",
        )
        .unwrap()
    });
    let title = without_dub_suffix(title);
    let label = SUFFIX.captures(&title)?[1].to_lowercase();
    let first_word = label.split(|letter: char| !letter.is_alphabetic()).next()?;
    Some(match first_word {
        "uncensored" => "Uncensored",
        "censored" => "Censored",
        "uncut" => "Uncut",
        "edited" => "Edited",
        "director" => "Director's cut",
        "home" => "Home video",
        _ => "TV broadcast",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn episode(season_id: &str, season_title: &str) -> ListedEpisode {
        ListedEpisode {
            season_id: season_id.into(),
            season_title: season_title.into(),
            ..ListedEpisode::default()
        }
    }

    fn season(id: &str, title: &str) -> SeasonDetail {
        SeasonDetail {
            id: id.into(),
            title: title.into(),
            ..SeasonDetail::default()
        }
    }

    fn labels(
        series_id: &str,
        seasons: &[SeasonDetail],
        mut episodes: Vec<ListedEpisode>,
    ) -> Vec<Option<&'static str>> {
        add_editions(series_id, seasons, &mut episodes);
        episodes
            .into_iter()
            .map(|episode| Some(episode.edition?.label))
            .collect()
    }

    #[test]
    fn labels_come_from_the_end_of_a_season_title() {
        for (title, expected) in [
            ("Example (Uncensored)", Some("Uncensored")),
            ("Example (Uncensored Version)", Some("Uncensored")),
            ("Example [Censored]", Some("Censored")),
            ("Example - Uncut", Some("Uncut")),
            ("Example (Edited Version)", Some("Edited")),
            ("Example (TV Broadcast Version)", Some("TV broadcast")),
            ("Example (Director’s Cut)", Some("Director's cut")),
            ("Example (Home Video)", Some("Home video")),
            ("Example (UNCENSORED) (English Dub)", Some("Uncensored")),
            ("Uncensored Adventures", None),
            ("The Edited Life", None),
            ("Broadcast Club", None),
            ("Example (English Dub)", None),
            ("Example (TV-MA)", None),
        ] {
            let seasons = [season("S", title)];
            assert_eq!(
                labels("X", &seasons, vec![episode("S", "Example")]),
                [expected],
                "{title}"
            );
        }
    }

    #[test]
    fn known_editions_are_named_by_their_exact_ids() {
        let title = "Nobunaga teacher's young bride";
        let both = || vec![episode("GRVD1PG4R", title), episode("G63K98G46", title)];
        assert_eq!(
            labels("GRVD1PE0R", &[], both()),
            [Some("TV broadcast"), Some("Uncensored")]
        );
        assert_eq!(labels("OTHER", &[], both()), [Some(UNKNOWN), Some(UNKNOWN)]);
        let labelled = vec![episode("G63K98G46", "Example (Edited)")];
        assert_eq!(labels("GRVD1PE0R", &[], labelled), [Some("Edited")]);
    }

    #[test]
    fn what_is_not_known_is_not_guessed() {
        let episodes = vec![
            episode("A", "Example"),
            episode("B", "Example"),
            episode("C", "Other"),
        ];
        let seasons = [season("A", "Example (Uncut)")];
        assert_eq!(
            labels("X", &seasons, episodes),
            [Some("Uncut"), Some(UNKNOWN), None]
        );
        let seasons = [season("A", "Example (Uncensored)")];
        let conflicting = vec![episode("A", "Example (Censored)")];
        assert_eq!(labels("X", &seasons, conflicting), [Some(UNKNOWN)]);
    }
}
