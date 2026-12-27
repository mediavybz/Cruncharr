//! Marks the opening, the credits and the like, as Crunchyroll's skip button knows them.

use std::fmt::Write;

use serde::Deserialize;
use serde_json::{Map, Value};

use crate::http::{outside, send, Http};

#[derive(Debug, Clone, PartialEq)]
pub struct Chapter {
    pub start_ms: u64,
    pub title: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Event {
    #[serde(rename = "type")]
    kind: String,
    start: Option<f64>,
    end: Option<f64>,
}

/// The chapters of the first version that has any. Not every dub has its own, but the times of
/// another one may be a little off.
pub async fn load(http: &Http, version_ids: &[&str]) -> Vec<Chapter> {
    for id in version_ids {
        let address = format!("https://static.crunchyroll.com/skip-events/production/{id}.json");
        match send(http.get(&outside(&address))).await {
            Ok(reply) => match read(&reply.text) {
                chapters if chapters.is_empty() => tracing::info!("Nothing to skip in {id}"),
                chapters => return chapters,
            },
            Err(failure) => tracing::info!("No chapters for {id}: {failure}"),
        }
    }
    Vec::new()
}

fn read(text: &str) -> Vec<Chapter> {
    // Next to the events there are values such as the time of the last change.
    let answer: Map<String, Value> = serde_json::from_str(text).unwrap_or_default();
    let events = answer.into_iter().map(|(_, value)| value);
    let mut events: Vec<(f64, f64, String)> = events
        .filter_map(|value| {
            let event: Event = serde_json::from_value(value).ok()?;
            let kind = Some(event.kind).filter(|kind| !kind.is_empty())?;
            Some((event.start?.max(0.0), event.end?.max(0.0), kind))
        })
        .collect();
    events.sort_by(|a, b| a.0.total_cmp(&b.0));
    if events.is_empty() {
        return Vec::new();
    }

    let mut chapters = Vec::new();
    let mut add = |seconds: f64, title: String| {
        let start_ms = (seconds * 1000.0).round() as u64;
        chapters.push(Chapter { start_ms, title });
    };
    let begins = |kind: &str| events.iter().any(|event| event.2 == kind);
    if !begins("intro") && !begins("recap") {
        add(0.0, "Episode".into());
    }
    for (start, end, kind) in &events {
        if kind == "intro" {
            if *start > 0.0 {
                add(0.0, "Prologue".into());
            }
            add(*start, "Opening".into());
            add(*end, "Episode".into());
        } else {
            let mut letters = kind.chars();
            let first = letters.next().map(|letter| letter.to_ascii_uppercase());
            let name: String = first.into_iter().chain(letters).collect();
            add(*start, format!("{name} Start"));
            add(*end, format!("{name} End"));
        }
    }
    chapters.sort_by_key(|chapter| chapter.start_ms);
    chapters
}

/// The list in the form MKVToolNix reads.
pub fn for_mkvmerge(chapters: &[Chapter]) -> String {
    let mut text = String::new();
    for (number, chapter) in (1..).zip(chapters) {
        let ms = chapter.start_ms;
        let (hours, minutes, seconds) = (ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60);
        let title = &chapter.title;
        writeln!(
            text,
            "CHAPTER{number:02}={hours:02}:{minutes:02}:{seconds:02}.{:03}\n\
             CHAPTER{number:02}NAME={title}",
            ms % 1000
        )
        .expect("writing to a text never fails");
    }
    text
}

/// The list in the form FFmpeg reads. It wants to know where each chapter ends.
pub fn for_ffmpeg(chapters: &[Chapter]) -> String {
    const LAST_LASTS_MS: u64 = 10_000;
    let mut text = String::from(";FFMETADATA1\n");
    let ends = chapters.iter().skip(1).map(|next| Some(next.start_ms));
    for (chapter, end) in chapters.iter().zip(ends.chain([None])) {
        let start = chapter.start_ms;
        let end = end.unwrap_or(start + LAST_LASTS_MS);
        let title = &chapter.title;
        writeln!(
            text,
            "[CHAPTER]\nTIMEBASE=1/1000\nSTART={start}\nEND={end}\ntitle={title}"
        )
        .expect("writing to a text never fails");
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{Answer, StandIn};

    #[tokio::test]
    async fn a_dub_without_chapters_gets_those_of_another_version() {
        let service = StandIn::new(|request| {
            let start = match request.path.rsplit('/').next() {
                Some("ORIGINAL.json") => 60,
                Some("DUB.json") => 65,
                Some("EMPTY.json") => return Answer::ok(r#"{"mediaId": "EMPTY"}"#),
                _ => return Answer::missing(),
            };
            let intro = format!(r#"{{"intro":{{"type":"intro","start":{start},"end":150}}}}"#);
            Answer::ok(&intro)
        });
        let http = service.http();
        let opening = async |ids: &[&str]| load(&http, ids).await.get(1).map(|c| c.start_ms);
        assert_eq!(opening(&["DUB", "ORIGINAL"]).await, Some(65_000));
        assert_eq!(opening(&["NONE", "ORIGINAL"]).await, Some(60_000));
        assert_eq!(opening(&["EMPTY", "ORIGINAL"]).await, Some(60_000));
        assert_eq!(opening(&["NONE"]).await, None);
    }

    fn list(text: &str) -> Vec<(u64, String)> {
        let chapters = read(text).into_iter();
        chapters.map(|c| (c.start_ms, c.title)).collect()
    }

    fn named(chapters: &[(u64, &str)]) -> Vec<(u64, String)> {
        chapters
            .iter()
            .map(|(at, t)| (*at, t.to_string()))
            .collect()
    }

    #[test]
    fn the_opening_divides_the_episode() {
        let text = r#"{"lastUpdate": "2026-01-01T00:00:00Z", "mediaId": "G1",
            "credits": {"type": "credits", "start": 1300.5, "end": 1390},
            "preview": {"type": "preview", "start": null, "end": 1420},
            "intro": {"type": "intro", "start": 60, "end": 150.25}}"#;
        assert_eq!(
            list(text),
            named(&[
                (0, "Prologue"),
                (60_000, "Opening"),
                (150_250, "Episode"),
                (1_300_500, "Credits Start"),
                (1_390_000, "Credits End"),
            ])
        );
    }

    #[test]
    fn an_episode_without_an_opening_begins_at_once() {
        let text = r#"{"credits": {"type": "credits", "start": 10, "end": 20}}"#;
        assert_eq!(list(text)[0], (0, "Episode".to_owned()));
        assert_eq!(list(r#"{"mediaId": "G1"}"#), []);
        assert_eq!(list("<html>"), []);
    }

    #[test]
    fn both_programs_get_the_list_in_their_form() {
        let chapters = read(r#"{"intro": {"type": "intro", "start": 0, "end": 3725.5}}"#);
        assert_eq!(
            for_mkvmerge(&chapters),
            "CHAPTER01=00:00:00.000\nCHAPTER01NAME=Opening\n\
             CHAPTER02=01:02:05.500\nCHAPTER02NAME=Episode\n"
        );
        assert_eq!(
            for_ffmpeg(&chapters),
            ";FFMETADATA1\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=0\nEND=3725500\ntitle=Opening\n\
             [CHAPTER]\nTIMEBASE=1/1000\nSTART=3725500\nEND=3735500\ntitle=Episode\n"
        );
    }
}
