//! How likely it is that two episodes are the same, judged by what is written about them.

use std::collections::HashMap;
use std::sync::LazyLock;

use rapidfuzz::distance::levenshtein::BatchComparator;
use regex::Regex;

macro_rules! pattern {
    ($name:ident, $pattern:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($pattern).unwrap());
    };
}

pattern!(WORD, r"[\p{L}\p{N}]+");
pattern!(GENERIC, r"(?i)^episode\s+\d+(?:\.\d+)?$");
pattern!(SUBTITLE, r"^\s*[-–—:]\s*\S");

const FILLER: [&str; 30] = [
    "a", "an", "the", "and", "or", "to", "of", "in", "on", "for", "with", "from", "is", "are",
    "was", "were", "be", "by", "as", "at", "it", "this", "that", "they", "them", "his", "her",
    "he", "she", "him",
];

/// "Episode 5" says nothing about the episode.
pub fn is_generic(title: &str) -> bool {
    GENERIC.is_match(title.trim())
}

/// Title and description of an episode, prepared for comparing it with a thousand others.
pub struct Text {
    /// Empty if the title says nothing.
    title: Vec<char>,
    spelling: BatchComparator<char>,
    lower_title: String,
    title_words: Vec<u32>,
    title_counts: Counts,
    overview: Counts,
}

/// Gives every word a number, so that comparing words is cheap.
#[derive(Default)]
pub struct Words {
    numbers: HashMap<String, u32>,
}

/// How often each word occurs, ordered by word.
struct Counts {
    counts: Vec<(u32, u32)>,
    length: f64,
}

impl Words {
    pub fn text(&mut self, title: &str, overview: &str) -> Text {
        let lower_title = title.trim().to_lowercase();
        // "Like Flights..." is the same title as "Like Flights".
        let compared = lower_title.trim_end_matches(['.', '…', ' ']);
        let says_something = !is_generic(title);
        let compared: Vec<_> = compared.chars().filter(|_| says_something).collect();
        Text {
            spelling: BatchComparator::new(compared.iter().copied()),
            title: compared,
            title_words: WORD
                .find_iter(&lower_title)
                .map(|word| self.number(word.as_str()))
                .collect(),
            title_counts: self.counts(&lower_title),
            overview: self.counts(&overview.to_lowercase()),
            lower_title,
        }
    }

    fn number(&mut self, word: &str) -> u32 {
        if let Some(number) = self.numbers.get(word) {
            return *number;
        }
        let next = self.numbers.len() as u32;
        self.numbers.insert(word.to_owned(), next);
        next
    }

    fn counts(&mut self, text: &str) -> Counts {
        let mut numbers: Vec<_> = WORD
            .find_iter(text)
            .map(|word| word.as_str())
            .filter(|word| !FILLER.contains(word))
            .map(|word| self.number(word))
            .collect();
        numbers.sort_unstable();
        let counts: Vec<_> = numbers
            .chunk_by(|a, b| a == b)
            .map(|same| (same[0], same.len() as u32))
            .collect();
        let squares: u32 = counts.iter().map(|(_, count)| count * count).sum();
        Counts {
            counts,
            length: f64::from(squares).sqrt(),
        }
    }
}

impl Counts {
    /// The cosine of the angle between two texts: 1 for the same words, 0 for none in common.
    fn similarity(&self, other: &Counts) -> f64 {
        let (mut a, mut b) = (self.counts.as_slice(), other.counts.as_slice());
        let mut product = 0;
        while let ([(left, times), rest @ ..], [(right, others), more @ ..]) = (a, b) {
            if left == right {
                product += times * others;
            }
            if left <= right {
                a = rest;
            }
            if right <= left {
                b = more;
            }
        }
        if product == 0 {
            return 0.0;
        }
        f64::from(product) / (self.length * other.length)
    }
}

impl Text {
    /// From 0 to 1. From 0.8 on, the episodes are taken to be the same.
    pub fn similarity(&self, other: &Text) -> f64 {
        let spelling = self.title_similarity(other);
        let title = match spelling {
            0.0 => 0.0,
            _ => spelling.max(self.title_counts.similarity(&other.title_counts)),
        };
        let overview = self.overview.similarity(&other.overview);
        // A good title is enough. The overview decides between titles that are used more than
        // once, such as "Part 1".
        let score = if title > 0.0 && overview > 0.0 {
            overview.max(title * 0.85 + overview * 0.15)
        } else {
            title.max(overview)
        };
        // TVDB often puts the name of the film or arc in front of the title of a special.
        if spelling > 0.0 && self.names_the_same(other) {
            score.max(0.85)
        } else {
            score
        }
    }

    fn title_similarity(&self, other: &Text) -> f64 {
        if self.title.is_empty() || other.title.is_empty() {
            return 0.0;
        }
        self.spelling
            .normalized_similarity(other.title.iter().copied())
    }

    /// True if one title is a part of the other. Fewer than three words are too common for that,
    /// but "HLB" and "HLB - Hero League of Baseball" are the same.
    pub fn names_the_same(&self, other: &Text) -> bool {
        let (short, long) = if self.title_words.len() <= other.title_words.len() {
            (self, other)
        } else {
            (other, self)
        };
        let count = short.title_words.len();
        if count == 0 || count == long.title_words.len() {
            return false;
        }
        if count < 3 {
            let rest = long.lower_title.strip_prefix(&short.lower_title);
            return rest.is_some_and(|rest| SUBTITLE.is_match(rest));
        }
        long.title_words
            .windows(count)
            .any(|words| words == short.title_words)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn similarity(a: (&str, &str), b: (&str, &str)) -> f64 {
        let mut words = Words::default();
        let (a, b) = (words.text(a.0, a.1), words.text(b.0, b.1));
        a.similarity(&b)
    }

    #[test]
    fn a_title_counts_unless_it_only_numbers_the_episode() {
        assert_eq!(
            similarity(("Like Flights...", ""), ("like flights", "")),
            1.0
        );
        assert_eq!(similarity(("Episode 5", ""), ("Episode 5", "")), 0.0);
        assert_eq!(similarity(("", ""), ("", "")), 0.0);
        let same_story = "A knight defends the village from a dragon";
        assert!(similarity(("Episode 5", same_story), ("Dawn", same_story)) > 0.99);
    }

    #[test]
    fn a_title_inside_a_longer_one_is_the_same_episode() {
        let same = |a, b| {
            let mut words = Words::default();
            let (a, b) = (words.text(a, ""), words.text(b, ""));
            a.names_the_same(&b) && b.names_the_same(&a)
        };
        assert!(same(
            "Crime and Punishment",
            "Psycho-Pass: Sinners of the System - Case.1 Crime and Punishment"
        ));
        assert!(same("HLB", "HLB - Hero League of Baseball"));
        assert!(!same("Part 1", "The Battle Part 1"));
        assert!(!same("Crime and Punishment", "Crime and Punishment"));
        assert!(!same("HLB", "HLBs - Hero League"));
        assert!(!same("", "Anything"));
    }
}
