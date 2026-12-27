//! Finds series by name. A similar name only suggests a series. Whether it is the same show, and
//! not a remake or a spin-off, is decided by its episodes.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use indexmap::{IndexMap, IndexSet};
use rapidfuzz::distance::levenshtein;
use regex::Regex;
use unicode_normalization::char::is_combining_mark;
use unicode_normalization::UnicodeNormalization;

use super::{Episode, Series};

macro_rules! pattern {
    ($name:ident, $pattern:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($pattern).unwrap());
    };
}

pattern!(WORD, r"[\p{L}\p{N}]+");
pattern!(YEAR, r"\s*\((?:19|20)\d{2}\)\s*$");
pattern!(SUBTITLE, r"\s+[-–—]\s+|:\s+");
pattern!(
    COLLECTION,
    r"(?i)\s*[-:–—]?\s*(?:the\s+)?(?:movies?|films?|specials?|ovas?|oads?)\s*$"
);
// What Crunchyroll or TVDB add to the name of a show for one season or language.
pattern!(
    QUALIFIER,
    r"(?i)\s*(?:\((?:[a-z]+\s+)?(?:dub|dubbed|sub|subbed)\)|(?:season|part|cour)\s*\d+|\d+(?:st|nd|rd|th)\s+season|final\s+season)\s*$"
);
// Crunchyroll lists some films once more for a dub, or names the language although it has others.
pattern!(
    DUB,
    r"(?i)\s*\((?:[a-z]+\s+)?(?:dub|dubbed|sub|subbed)\)\s*$"
);
// TVDB puts the arc and its part in front of some episode titles.
pattern!(ARC, r"(?i)^.*?\b(?:arc|chapter)\s+[ivxlcdm\d]+:\s*");
pattern!(ONLY_NUMBERED, r"^(?:episode|ep|chapter|part)?\d+$");

const COMMON_WORDS: [&str; 24] = [
    "episode", "chapter", "part", "special", "this", "that", "with", "from", "your", "have",
    "will", "here", "there", "what", "when", "them", "they", "always", "first", "last", "final",
    "story", "season", "about",
];
const FILM_WORDS: [&str; 14] = [
    "the", "a", "an", "of", "and", "to", "in", "on", "at", "that", "movie", "movies", "film",
    "films",
];

/// Only the letters and digits of a title, so that spelling differences do not matter.
pub fn normalize(title: &str) -> String {
    // SPY×FAMILY is written with an x on Crunchyroll.
    title
        .replace('&', "and")
        .replace('×', "x")
        .nfkd()
        .filter(|c| !is_combining_mark(*c) && c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn without_year(title: &str) -> &str {
    YEAR.find(title)
        .map_or(title, |year| &title[..year.start()])
}

/// "King of Eden (English Dub)" is the same film as "King of Eden".
pub fn without_dub(title: &str) -> &str {
    DUB.find(title).map_or(title, |dub| &title[..dub.start()])
}

fn normalized_words(title: &str) -> impl Iterator<Item = String> {
    let title = title.to_lowercase();
    let words: Vec<_> = WORD
        .find_iter(&title)
        .map(|w| normalize(w.as_str()))
        .collect();
    words.into_iter()
}

fn title_words(title: &str) -> IndexSet<String> {
    normalized_words(title)
        .filter(|word| word.chars().count() >= 3 && !COMMON_WORDS.contains(&word.as_str()))
        .collect()
}

pub struct TitleIndex<'a> {
    series: &'a [Series],
    exact: HashMap<String, Vec<usize>>,
    /// By name without the year, to notice that there are several editions.
    editions: HashMap<String, Vec<usize>>,
    /// By name without year, season or subtitle.
    shortened: IndexMap<String, Vec<usize>>,
    /// By each word, together with all words of the title.
    words: IndexMap<String, Vec<(usize, usize)>>,
    titles: Vec<IndexSet<String>>,
}

impl<'a> TitleIndex<'a> {
    pub fn new(series: &'a [Series]) -> Self {
        let mut index = Self {
            series,
            exact: HashMap::new(),
            editions: HashMap::new(),
            shortened: IndexMap::new(),
            words: IndexMap::new(),
            titles: Vec::new(),
        };
        for (position, item) in series.iter().enumerate() {
            for title in item.titles() {
                index.add(position, title);
            }
        }
        index
    }

    fn add(&mut self, position: usize, title: &str) {
        let series = self.series;
        let insert = |found: &mut Vec<usize>| {
            let identity = series[position].identity();
            if found
                .iter()
                .all(|other| series[*other].identity() != identity)
            {
                found.push(position);
            }
        };
        let (name, edition) = (normalize(title), normalize(without_year(title)));
        if !name.is_empty() {
            insert(self.exact.entry(name).or_default());
        }
        if !edition.is_empty() {
            insert(self.editions.entry(edition).or_default());
        }
        for key in shortened(title) {
            insert(self.shortened.entry(key).or_default());
        }
        let words = title_words(title);
        for word in &words {
            let entries = self.words.entry(word.clone()).or_default();
            entries.push((position, self.titles.len()));
        }
        self.titles.push(words);
    }

    /// Every series with exactly this name.
    pub fn exact(&self, title: &str) -> Vec<&'a Series> {
        let found = self.exact.get(&normalize(title));
        let found = found.into_iter().flatten();
        found.map(|position| &self.series[*position]).collect()
    }

    /// The series with this name, if no other edition of it could be meant.
    pub fn find(&self, title: &str) -> Option<&'a Series> {
        let name = normalize(title);
        let [only] = self.exact.get(&name)?.as_slice() else {
            return None;
        };
        let editions = self.editions.get(&name).map_or(0, Vec::len);
        (editions <= 1).then(|| &self.series[*only])
    }

    /// The show a collection of films or specials belongs to.
    ///
    /// Crunchyroll lists "Puella Magi Madoka Magica Movies" as a show of its own, while TVDB has
    /// those films as specials of the show. Which special each one is still needs to be found.
    pub fn find_collection_parent(&self, title: &str) -> Option<&'a Series> {
        // The year alone names an edition: "Hunter x Hunter (2011)" is not "Hunter x Hunter".
        let edition = without_year(title).trim();
        let suffix = COLLECTION.find(edition)?;
        let show = &edition[..suffix.start()];
        (normalize(show).chars().count() >= 4).then(|| self.find(show))?
    }

    /// Series that may be meant by a title, or that its description mentions.
    pub fn candidates_with(&self, title: &str, description: &str) -> Vec<&'a Series> {
        let mut found = self.candidates(title);
        for series in self.named_in(description) {
            if found
                .iter()
                .all(|other| other.identity() != series.identity())
            {
                found.push(series);
            }
        }
        found
    }

    /// Series that a text mentions by one of their names.
    fn named_in(&self, text: &str) -> Vec<&'a Series> {
        const MOST_WORDS: usize = 12;
        let words: Vec<_> = normalized_words(text).collect();
        let mut found: IndexSet<usize> = IndexSet::new();
        for start in 0..words.len() {
            let mut name = String::new();
            for word in words[start..].iter().take(MOST_WORDS) {
                name += word;
                if name.chars().count() >= 4 {
                    found.extend(self.editions.get(&name).into_iter().flatten());
                }
            }
        }
        found.iter().map(|at| &self.series[*at]).collect()
    }

    /// Series that may be meant by a title.
    pub fn candidates(&self, title: &str) -> Vec<&'a Series> {
        let mut found: IndexSet<usize> = IndexSet::new();
        found.extend(self.exact.get(&normalize(title)).into_iter().flatten());
        for key in shortened(title) {
            found.extend(self.shortened.get(&key).into_iter().flatten());
        }

        let words = title_words(title);
        for (position, title) in words.iter().filter_map(|w| self.words.get(w)).flatten() {
            let other = &self.titles[*title];
            let shared = words.intersection(other).count();
            if shared >= 2 && 2.0 * shared as f64 / (words.len() + other.len()) as f64 >= 0.7 {
                found.insert(*position);
            }
        }

        // The parts of a franchise can be written as one word, such as Tsukimonogatari.
        let length = |text: &str| text.chars().count();
        for word in words.iter().filter(|word| length(word) >= 8) {
            for (other, entries) in self.words.iter().filter(|(other, _)| length(other) >= 8) {
                let (short, long) = (
                    length(word).min(length(other)),
                    length(word).max(length(other)),
                );
                let contained = word.ends_with(other.as_str()) || other.ends_with(word.as_str());
                if word != other && contained && short as f64 / long as f64 >= 0.65 {
                    found.extend(entries.iter().map(|(position, _)| position));
                }
            }
        }

        // "Clannad After Story" and "Symphogear GX" have no separator before the addition.
        let whole = normalize(without_year(title));
        if length(&whole) >= 6 {
            for (other, positions) in self.shortened.iter().filter(|(o, _)| length(o) >= 6) {
                let starts = whole.starts_with(other.as_str()) || other.starts_with(&whole);
                let ends = length(&whole).min(length(other)) >= 8
                    && (whole.ends_with(other.as_str()) || other.ends_with(&whole));
                if starts || ends {
                    found.extend(positions);
                }
            }
        }

        let mut known = HashSet::new();
        found
            .into_iter()
            .map(|position| &self.series[position])
            .filter(|series| known.insert(series.identity()))
            .collect()
    }
}

/// The names a show may go by if the year, the season or the subtitle is left out.
fn shortened(title: &str) -> Vec<String> {
    let title = without_year(title);
    let without_season = QUALIFIER.replace(title, "");
    let without_subtitle = SUBTITLE.split(&without_season).next().unwrap_or_default();
    let mut keys = vec![normalize(title)];
    for (shorter, longer) in [
        (&*without_season, title),
        (without_subtitle, &*without_season),
    ] {
        let key = normalize(shorter);
        if shorter != longer && key.chars().count() >= 3 {
            keys.push(key);
        }
    }
    keys.retain(|key| !key.is_empty());
    keys
}

/// True if a name of the series is this title with a year: "Witchblade (2006)".
pub fn is_edition_of(title: &str, series: &Series) -> bool {
    let title = normalize(title);
    let mut names = series.titles();
    names.any(|name| without_year(name) != name && normalize(without_year(name)) == title)
}

/// The special of a show that is this film.
///
/// Crunchyroll lists "Overlord: The Dark Hero" as a show of its own, while TVDB has it as the
/// special "Movie: The Dark Hero". The running time tells it from short clips named after the film.
/// Nothing is returned if two specials are equally close.
pub fn find_film<'a>(
    film: &str,
    minutes: i32,
    show: &str,
    episodes: &'a [Episode],
) -> Option<&'a Episode> {
    let film = without_dub(film);
    let show_words = film_words(show);
    let own_words = |title: &str| &film_words(title) - &show_words;
    let words = own_words(film);
    let closeness = |episode: &Episode| {
        if normalize(&episode.title) == normalize(film) {
            1.0
        } else {
            agreement(&words, &own_words(&episode.title))
        }
    };
    let mut close: Vec<_> = episodes
        .iter()
        .filter(|episode| episode.season_number == 0 && !episode.title.trim().is_empty())
        .filter(|episode| may_be_as_long(minutes, episode.runtime))
        .map(|episode| (closeness(episode), episode))
        .filter(|(closeness, _)| *closeness >= 0.6)
        .collect();
    close.sort_by(|a, b| b.0.total_cmp(&a.0));
    match close.as_slice() {
        [(best, episode), (next, _), ..] if best > next => Some(episode),
        [(_, episode)] => Some(episode),
        _ => None,
    }
}

/// Different cuts of a film stay within 40 % of each other. A clip about it is far shorter.
fn may_be_as_long(film: i32, special: i32) -> bool {
    let is_unknown = film <= 0 || special <= 0;
    is_unknown || f64::from(film.min(special)) / f64::from(film.max(special)) >= 0.6
}

fn film_words(title: &str) -> IndexSet<String> {
    normalized_words(title)
        .map(|word| stem(&word).to_owned())
        .filter(|word| !word.is_empty() && !FILM_WORDS.contains(&word.as_str()))
        .collect()
}

/// Lets "Life That Burns" agree with "Burning Life".
fn stem(word: &str) -> &str {
    let without = |ending: &str, shortest: usize| {
        let stem = word.strip_suffix(ending)?;
        (word.chars().count() >= shortest).then_some(stem)
    };
    without("ing", 6)
        .or_else(|| without("ed", 5))
        .or_else(|| without("es", 5))
        .or_else(|| without("s", 4).filter(|stem| !stem.ends_with('s')))
        .unwrap_or(word)
}

/// How much two sets of words have in common, from 0 to 1. Long words may be spelled a little
/// differently, such as Alabasta and Arabasta.
fn agreement(first: &IndexSet<String>, second: &IndexSet<String>) -> f64 {
    if first.is_empty() || second.is_empty() {
        return if first.len() == second.len() {
            1.0
        } else {
            0.0
        };
    }
    let is_long = |word: &str| word.chars().count() >= 5;
    let is_same = |a: &str, b: &str| {
        a == b
            || is_long(a)
                && is_long(b)
                && levenshtein::normalized_similarity(a.chars(), b.chars()) >= 0.8
    };
    let mut left: Vec<_> = second.iter().collect();
    for word in first {
        if let Some(partner) = left.iter().position(|other| is_same(word, other)) {
            left.remove(partner);
        }
    }
    let shared = second.len() - left.len();
    2.0 * shared as f64 / (first.len() + second.len()) as f64
}

/// Whether the episodes of two shows prove that they are the same show.
///
/// Two equal titles do, unless they only number the episode. Translations can keep little more
/// than the nouns, so one long equal title and two others that share words also count.
pub fn episodes_agree<'a>(
    provider: impl Iterator<Item = &'a str>,
    sonarr: impl Iterator<Item = &'a str>,
) -> bool {
    let (provider, sonarr) = (specific_titles(provider), specific_titles(sonarr));
    let is_equal = |name: &&String| sonarr.contains_key(*name);
    let equal: HashSet<_> = provider.keys().filter(is_equal).collect();
    if equal.len() >= 2 {
        return true;
    }
    if !equal.iter().any(|name| name.chars().count() >= 20) {
        return false;
    }
    let mut used = equal.clone();
    let mut supporting = 0;
    for (_, title) in provider.iter().filter(|(name, _)| !equal.contains(name)) {
        let words = evidence_words(title);
        let support = sonarr.iter().find(|(name, title)| {
            !used.contains(name) && words.intersection(&evidence_words(title)).count() >= 2
        });
        if let Some((name, _)) = support {
            used.insert(name);
            supporting += 1;
        }
    }
    supporting >= 2
}

/// Titles that say more than a number, by their normalized form without the arc.
fn specific_titles<'a>(titles: impl Iterator<Item = &'a str>) -> IndexMap<String, &'a str> {
    let mut found = IndexMap::new();
    for title in titles {
        let name = normalize(&ARC.replace(title, ""));
        if name.chars().count() >= 5 && !ONLY_NUMBERED.is_match(&name) {
            found.entry(name).or_insert(title);
        }
    }
    found
}

fn evidence_words(title: &str) -> HashSet<String> {
    normalized_words(title)
        .filter(|word| word.chars().count() >= 4 && !COMMON_WORDS.contains(&word.as_str()))
        .collect()
}

#[cfg(test)]
mod tests;
