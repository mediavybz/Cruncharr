//! Learns which audio and subtitle language is picked again and again, and suggests making it
//! the default. Off until the user turns it on.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::{files, json};

/// Picks needed before a language is worth suggesting.
const MIN_PICKS: u32 = 5;
/// How far a language must lead the current default, or its own count when it was put off.
const MARGIN: u32 = 5;
/// When a count gets here, all are halved, so recent habits outweigh old ones.
const DECAY_AT: u32 = 40;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Track {
    Audio,
    Sub,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Learned {
    pub enabled: bool,
    pub audio_counts: BTreeMap<String, u32>,
    pub sub_counts: BTreeMap<String, u32>,
    audio_declined: Vec<String>,
    sub_declined: Vec<String>,
    /// The count at the moment the user chose "Not now".
    audio_snooze: BTreeMap<String, u32>,
    sub_snooze: BTreeMap<String, u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Suggestion {
    pub category: Track,
    pub locale: String,
    pub count: u32,
    pub current_default_count: u32,
}

pub struct LanguagePrefs {
    path: PathBuf,
    learned: Mutex<Learned>,
}

impl Learned {
    fn suggestion(&self, track: Track, current: &str) -> Option<Suggestion> {
        let (counts, declined, snooze) = match track {
            Track::Audio => (&self.audio_counts, &self.audio_declined, &self.audio_snooze),
            Track::Sub => (&self.sub_counts, &self.sub_declined, &self.sub_snooze),
        };
        // On a tie the first language wins, so the answer does not change between requests.
        let (locale, &count) = counts.iter().rev().max_by_key(|(_, count)| **count)?;
        let same = |other: &str| other.eq_ignore_ascii_case(locale);
        if count < MIN_PICKS || same(current) || declined.iter().any(|other| same(other)) {
            return None;
        }
        let current_count = counts.get(current).copied().unwrap_or(0);
        let snoozed_at = snooze.get(locale).copied();
        let leads = |by: u32| count.saturating_sub(by) >= MARGIN;
        (leads(current_count) && snoozed_at.is_none_or(leads)).then(|| Suggestion {
            category: track,
            locale: locale.clone(),
            count,
            current_default_count: current_count,
        })
    }
}

impl LanguagePrefs {
    pub fn open(path: PathBuf) -> Self {
        let learned = match std::fs::read(&path) {
            Ok(content) => json::from_slice(&content).unwrap_or_else(|error| {
                tracing::warn!("Failed to load language preferences; starting fresh: {error}");
                Learned::default()
            }),
            Err(_) => Learned::default(),
        };
        Self {
            path,
            learned: Mutex::new(learned),
        }
    }

    pub fn learned(&self) -> Learned {
        self.learned.lock().unwrap().clone()
    }

    /// One suggestion at a time, audio first.
    pub fn suggestion(&self, audio_default: &str, sub_default: &str) -> Option<Suggestion> {
        let learned = self.learned.lock().unwrap();
        if !learned.enabled {
            return None;
        }
        learned
            .suggestion(Track::Audio, audio_default)
            .or_else(|| learned.suggestion(Track::Sub, sub_default))
    }

    pub fn set_enabled(&self, enabled: bool) {
        self.change(|learned| learned.enabled = enabled);
    }

    pub fn record_pick(&self, track: Track, locale: &str) {
        if locale.trim().is_empty() || !self.learned.lock().unwrap().enabled {
            return;
        }
        self.change(|learned| {
            let counts = match track {
                Track::Audio => &mut learned.audio_counts,
                Track::Sub => &mut learned.sub_counts,
            };
            *counts.entry(locale.to_owned()).or_default() += 1;
            if counts.values().any(|count| *count >= DECAY_AT) {
                counts.values_mut().for_each(|count| *count /= 2);
                counts.retain(|_, count| *count > 0);
            }
        });
    }

    /// Never suggest this language again.
    pub fn decline(&self, track: Track, locale: &str) {
        self.change(|learned| {
            let declined = match track {
                Track::Audio => &mut learned.audio_declined,
                Track::Sub => &mut learned.sub_declined,
            };
            if !declined
                .iter()
                .any(|other| other.eq_ignore_ascii_case(locale))
            {
                declined.push(locale.to_owned());
            }
        });
    }

    /// Ask again once the language has been picked a good deal more often.
    pub fn dismiss(&self, track: Track, locale: &str) {
        self.change(|learned| {
            let (counts, snooze) = match track {
                Track::Audio => (&learned.audio_counts, &mut learned.audio_snooze),
                Track::Sub => (&learned.sub_counts, &mut learned.sub_snooze),
            };
            snooze.insert(locale.to_owned(), counts.get(locale).copied().unwrap_or(0));
        });
    }

    /// Forgets everything learned but stays on or off as it was.
    pub fn reset(&self) {
        self.change(|learned| {
            *learned = Learned {
                enabled: learned.enabled,
                ..Learned::default()
            };
        });
    }

    fn change(&self, change: impl FnOnce(&mut Learned)) {
        let mut learned = self.learned.lock().unwrap();
        change(&mut learned);
        let saved = serde_json::to_vec_pretty(&*learned)
            .map_err(std::io::Error::from)
            .and_then(|content| files::write(&self.path, &content));
        if let Err(error) = saved {
            tracing::warn!("Failed to save language preferences: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prefs(content: &str) -> (tempfile::TempDir, LanguagePrefs) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("language_prefs.json");
        std::fs::write(&path, content).unwrap();
        (dir, LanguagePrefs::open(path))
    }

    fn pick(prefs: &LanguagePrefs, track: Track, locale: &str, times: u32) {
        (0..times).for_each(|_| prefs.record_pick(track, locale));
    }

    #[test]
    fn nothing_is_learned_until_it_is_turned_on() {
        let (_dir, prefs) = prefs("{}");
        pick(&prefs, Track::Audio, "en-US", 9);
        assert_eq!(prefs.learned(), Learned::default());
        assert_eq!(prefs.suggestion("ja-JP", "en-US"), None);
    }

    #[test]
    fn a_clear_leader_is_suggested_until_declined() {
        let (_dir, prefs) = prefs(r#"{"Enabled":true,"AudioCounts":{"ja-JP":2}}"#);
        pick(&prefs, Track::Audio, "en-US", 6);
        assert_eq!(prefs.suggestion("ja-JP", "en-US"), None);
        pick(&prefs, Track::Audio, "en-US", 1);
        let suggestion = prefs.suggestion("ja-JP", "en-US").unwrap();
        assert_eq!((suggestion.locale.as_str(), suggestion.count), ("en-US", 7));
        assert_eq!(suggestion.current_default_count, 2);
        assert_eq!(prefs.suggestion("EN-us", "en-US"), None);

        prefs.decline(Track::Audio, "en-US");
        pick(&prefs, Track::Audio, "en-US", 20);
        assert_eq!(prefs.suggestion("ja-JP", "en-US"), None);
    }

    #[test]
    fn not_now_waits_for_more_picks_and_subtitles_count_separately() {
        let (dir, prefs) = prefs(r#"{"enabled":true}"#);
        pick(&prefs, Track::Sub, "de-DE", 5);
        assert_eq!(
            prefs.suggestion("ja-JP", "en-US").unwrap().category,
            Track::Sub
        );
        prefs.dismiss(Track::Sub, "de-DE");
        pick(&prefs, Track::Sub, "de-DE", 4);
        assert_eq!(prefs.suggestion("ja-JP", "en-US"), None);
        pick(&prefs, Track::Sub, "de-DE", 1);
        assert!(prefs.suggestion("ja-JP", "en-US").is_some());

        let reopened = LanguagePrefs::open(dir.path().join("language_prefs.json"));
        assert_eq!(reopened.learned(), prefs.learned());
        prefs.reset();
        assert_eq!(
            prefs.learned(),
            Learned {
                enabled: true,
                ..Learned::default()
            }
        );
    }

    #[test]
    fn old_habits_fade() {
        let (_dir, prefs) = prefs(r#"{"enabled":true,"audioCounts":{"fr-FR":1,"ja-JP":39}}"#);
        prefs.record_pick(Track::Audio, "ja-JP");
        assert_eq!(
            prefs.learned().audio_counts,
            BTreeMap::from([("ja-JP".into(), 20)])
        );
    }
}
