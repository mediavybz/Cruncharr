//! Finds out which languages are in a file that nobody recorded, such as one that another program
//! wrote.

use std::path::Path;

use serde::Deserialize;

use super::choice::contains;
use super::tools::{self, text};
use crate::languages;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Contents {
    pub dubs: Vec<String>,
    /// Without tracks that only translate what is written in the picture.
    pub subs: Vec<String>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Answer {
    streams: Vec<Stream>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Stream {
    codec_type: String,
    tags: Tags,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Tags {
    language: String,
    title: String,
}

impl Contents {
    pub async fn of(path: &Path) -> Result<Self, String> {
        let args = [
            "-v",
            "error",
            "-show_entries",
            "stream=codec_type:stream_tags=language,title",
            "-of",
            "json",
            &text(path),
        ];
        let output = tools::run("ffprobe", &args.map(String::from)).await?;
        let answer: Answer = serde_json::from_slice(&output.stdout)
            .map_err(|error| format!("ffprobe gave an answer that cannot be read: {error}"))?;
        Ok(Self::in_streams(&answer.streams))
    }

    fn in_streams(streams: &[Stream]) -> Self {
        let mut contents = Self::default();
        for Stream { codec_type, tags } in streams {
            let locales = match codec_type.as_str() {
                "audio" => &mut contents.dubs,
                "subtitle" if !tags.title.to_lowercase().contains("signs") => &mut contents.subs,
                _ => continue,
            };
            let language = languages::of_track(&tags.language, &tags.title);
            if let Some(language) = language.filter(|l| !contains(locales, l.cr_locale)) {
                locales.push(language.cr_locale.into());
            }
        }
        contents
    }

    /// What is missing in words, or nothing if all of it is there.
    pub fn lacks(&self, dubs: &[String], subs: &[String]) -> Option<String> {
        in_words(&without(dubs, &self.dubs), &without(subs, &self.subs))
    }
}

/// The languages of the first list that are not in the second.
pub fn without(wanted: &[String], found: &[String]) -> Vec<String> {
    let missing = wanted.iter().filter(|locale| !contains(found, locale));
    missing.cloned().collect()
}

/// Such as `Japanese audio and German subtitles`, or nothing without any languages.
pub fn in_words(dubs: &[String], subs: &[String]) -> Option<String> {
    let kinds = [(dubs, "audio"), (subs, "subtitles")];
    let kinds = kinds.iter().filter(|(locales, _)| !locales.is_empty());
    let texts: Vec<_> = kinds
        .map(|(locales, kind)| {
            let names: Vec<_> = locales.iter().map(|l| languages::find(l).name).collect();
            format!("{} {kind}", names.join(" and "))
        })
        .collect();
    (!texts.is_empty()).then(|| texts.join(" and "))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contents(tracks: &[(&str, &str, &str)]) -> Contents {
        let stream = |&(kind, language, title): &(&str, &str, &str)| Stream {
            codec_type: kind.into(),
            tags: Tags {
                language: language.into(),
                title: title.into(),
            },
        };
        Contents::in_streams(&tracks.iter().map(stream).collect::<Vec<_>>())
    }

    fn list(locales: &[&str]) -> Vec<String> {
        locales.iter().map(|locale| locale.to_string()).collect()
    }

    #[test]
    fn a_file_of_another_program_tells_its_languages() {
        let file = contents(&[
            ("video", "", ""),
            ("audio", "eng", "English"),
            ("subtitle", "eng", "English (Full Subtitle)"),
            ("subtitle", "ger", "Signs & Songs"),
            ("attachment", "", ""),
        ]);
        assert_eq!(file.dubs, ["en-US"]);
        assert_eq!(file.subs, ["en-US"]);
        assert_eq!(file.lacks(&list(&["en-US"]), &list(&["en-US"])), None);
        assert_eq!(
            file.lacks(&list(&["en-US", "ja-JP"]), &list(&["de-DE", "fr-FR"])),
            Some("Japanese audio and German and French subtitles".into())
        );
    }
}
