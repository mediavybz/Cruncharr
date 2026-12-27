//! Chooses subtitles, tidies them up and turns closed captions into styled subtitles.

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::fmt::Write;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::Duration;

use regex::Regex;
use reqwest::StatusCode;
use serde::Deserialize;

use super::choice::distinct;
use crate::config::Download;
use crate::http::{outside, send, Http};
use crate::languages;

const SCRIPT_INFO: &str = "[Script Info]";
const ATTEMPTS: u32 = 3;
const BETWEEN_ATTEMPTS: Duration = Duration::from_secs(if cfg!(test) { 0 } else { 2 });

/// A subtitle track that can be downloaded.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Subtitle {
    #[serde(deserialize_with = "languages::code")]
    pub locale: String,
    pub address: String,
    /// `ass` or `vtt`.
    pub format: String,
    pub is_closed_caption: bool,
    /// The language spoken in the version of the episode this track belongs to.
    pub audio_locale: Option<String>,
}

impl Subtitle {
    /// A dub has a track in its own language that only translates what is written in the picture.
    /// The whole dialogue in that language belongs to the version in the original language.
    pub fn is_signs(&self) -> bool {
        let audio = self.audio_locale.as_deref().unwrap_or_default();
        !self.is_closed_caption && !audio.is_empty() && audio.eq_ignore_ascii_case(&self.locale)
    }

    fn is_wanted(&self, languages: &[String], settings: &Download) -> bool {
        let plain = |locale: &str| locale.replace('-', "").to_lowercase();
        let locale = plain(&self.locale);
        let is_wanted = |wanted: &String| wanted == "all" || plain(wanted) == locale;
        languages.iter().any(is_wanted)
            && !self.address.is_empty()
            && (settings.include_signs_subs || !self.is_signs())
            && (settings.include_cc_subs || !self.is_closed_caption)
    }
}

/// A subtitle track on this computer.
#[derive(Debug, Clone, PartialEq)]
pub struct SubtitleFile {
    pub path: PathBuf,
    pub locale: String,
    pub is_closed_caption: bool,
    pub is_signs: bool,
}

/// The wanted tracks, as far as Crunchyroll has them.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Loaded {
    pub files: Vec<SubtitleFile>,
    /// The languages of tracks that Crunchyroll lists but does not have.
    pub missing: Vec<String>,
}

/// Why a track could not be loaded.
struct Problem {
    reason: String,
    /// Crunchyroll does not have the track, so asking again later does not help.
    is_gone: bool,
}

/// Downloads the wanted tracks into a folder. It is a failure if a language is missing that may
/// be there later, or if nothing could be loaded.
pub async fn load(
    http: &Http,
    available: &[Subtitle],
    languages: &[String],
    settings: &Download,
    folder: &Path,
) -> Result<Loaded, String> {
    let mut files: Vec<SubtitleFile> = Vec::new();
    let mut problems = Vec::new();
    let mut known = HashSet::new();
    for subtitle in available {
        let kind = (
            subtitle.locale.to_lowercase(),
            subtitle.is_closed_caption,
            subtitle.is_signs(),
        );
        let is_repeated = known.contains(&kind);
        if !subtitle.is_wanted(languages, settings)
            || is_repeated && !settings.subs_download_duplicate
        {
            continue;
        }
        let text = match text_of(http, subtitle).await {
            Ok(text) => text,
            Err(problem) => {
                let (locale, reason) = (&subtitle.locale, &problem.reason);
                tracing::warn!("Subtitle {locale} could not be loaded: {reason}");
                problems.push((subtitle, problem));
                continue;
            }
        };
        let (text, extension) = match subtitle.format.as_str() {
            "ass" => (tidy(&text, &subtitle.locale, settings), "ass"),
            _ if settings.convert_vtt_to_ass => (styled(&text, &subtitle.locale, settings), "ass"),
            _ => (text, "vtt"),
        };
        let mut name = format!("sub_{}", super::naming::safe(&subtitle.locale));
        if subtitle.is_closed_caption {
            name += "_cc";
        }
        if subtitle.is_signs() {
            name += "_signs";
        }
        if is_repeated {
            write!(name, "_{}", files.len()).expect("writing to a text never fails");
        }
        let path = folder.join(format!("{name}.{extension}"));
        let written = tokio::fs::write(&path, text).await;
        written.map_err(|error| format!("{} cannot be written: {error}", path.display()))?;
        known.insert(kind);
        files.push(SubtitleFile {
            path,
            locale: subtitle.locale.clone(),
            is_closed_caption: subtitle.is_closed_caption,
            is_signs: subtitle.is_signs(),
        });
    }
    // Another track of the language may do as well, but signs do not replace the dialogue.
    let has_other = |failed: &Subtitle| {
        files.iter().any(|file| {
            file.locale.eq_ignore_ascii_case(&failed.locale)
                && (failed.is_signs() || !file.is_signs)
        })
    };
    problems.retain(|(subtitle, _)| !has_other(subtitle));
    let is_failure = |problem: &Problem| files.is_empty() || !problem.is_gone;
    if let Some((subtitle, problem)) = problems.iter().find(|(_, problem)| is_failure(problem)) {
        let (language, reason) = (languages::find(&subtitle.locale).name, &problem.reason);
        return Err(format!(
            "The {language} subtitles could not be downloaded: {reason}"
        ));
    }
    let missing = distinct(problems.iter().map(|(subtitle, _)| &subtitle.locale));
    Ok(Loaded { files, missing })
}

async fn text_of(http: &Http, subtitle: &Subtitle) -> Result<String, Problem> {
    let mut attempt = 1;
    loop {
        let problem = match send(http.get(&outside(&subtitle.address))).await {
            Ok(reply) if !reply.text.trim().is_empty() => return Ok(reply.text),
            Ok(_) => Problem {
                reason: "the file is empty".into(),
                is_gone: true,
            },
            Err(failure) => Problem {
                is_gone: matches!(
                    failure.status,
                    Some(StatusCode::NOT_FOUND | StatusCode::GONE)
                ),
                reason: failure.into(),
            },
        };
        if attempt == ATTEMPTS {
            return Err(problem);
        }
        tokio::time::sleep(BETWEEN_ATTEMPTS * attempt).await;
        attempt += 1;
    }
}

/// The line that says whether borders grow with the picture, unless the player decides.
fn border_line(settings: &Download) -> Option<&'static str> {
    let choice = settings.subs_add_scaled_border.to_lowercase();
    if choice.ends_with("yes") {
        Some("ScaledBorderAndShadow: yes")
    } else if choice.ends_with("no") {
        Some("ScaledBorderAndShadow: no")
    } else {
        None
    }
}

/// Removes what editors leave behind, and repairs captions that were converted automatically.
fn tidy(text: &str, locale: &str, settings: &Download) -> String {
    let is_converted = text
        .to_lowercase()
        .contains("www.closedcaptionconverter.com");
    let repairs = is_converted && settings.fix_ccc_subtitles;
    let mut lines: Vec<String> = Vec::new();
    let mut is_garbage = false;
    // Where the values of the header are, by name.
    let mut header = HashMap::new();
    let mut is_header = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') || trimmed.is_empty() {
            is_garbage = trimmed.eq_ignore_ascii_case("[Aegisub Project Garbage]");
        }
        if trimmed.starts_with('[') {
            is_header = trimmed.eq_ignore_ascii_case(SCRIPT_INFO);
        }
        let name = trimmed.split(':').next().unwrap_or_default();
        let is_useless = trimmed.starts_with(';')
            || name.eq_ignore_ascii_case("YCbCr Matrix")
            || repairs && name.eq_ignore_ascii_case("PlayDepth");
        let is_repeated_gap = trimmed.is_empty() && lines.last().is_none_or(String::is_empty);
        if is_garbage || is_useless || is_repeated_gap {
            continue;
        }
        if is_header && trimmed.contains(':') {
            match header.entry(name.to_lowercase()) {
                // Players go by the last value.
                Entry::Occupied(known) => {
                    lines[*known.get()] = line.to_owned();
                    continue;
                }
                Entry::Vacant(new) => _ = new.insert(lines.len()),
            }
        }
        lines.push(match repairs {
            true => repair(line, locale),
            false => line.to_owned(),
        });
    }
    let mut required = Vec::new();
    if is_converted {
        required = vec![
            "PlayResX: 640",
            "PlayResY: 360",
            "Timer: 0.0000",
            "WrapStyle: 0",
        ];
    }
    required.extend(border_line(settings));
    set_script_info(&mut lines, &required);
    lines.join("\r\n")
}

/// Gives converted captions the look Crunchyroll uses for a language, and drops their margins.
fn repair(line: &str, locale: &str) -> String {
    let Some(style) = line.strip_prefix("Style:") else {
        return line.replace(",,,,25.00,,", ",,0,0,0,,");
    };
    const ALIGNMENT: usize = 18;
    let values: Vec<_> = style.split(',').map(str::trim).collect();
    match values.get(ALIGNMENT) {
        Some(alignment) if values.len() > ALIGNMENT + 1 => {
            let (look, margins) = usual_style(locale);
            format!("Style: {},{look},{alignment},{margins}", values[0])
        }
        _ => line.to_owned(),
    }
}

/// The values of a style before and after its alignment.
fn usual_style(locale: &str) -> (&'static str, &'static str) {
    match locale {
        "ja-JP" => (
            "Arial Unicode MS,23,&H00FFFFFF,&H000000FF,&H00000000,&H00000000,0,0,0,0,100,100,0,0,1,2,1",
            "0010,0010,0018,0",
        ),
        "de-DE" => (
            "Arial,23,&H00FFFFFF,&H000000FF,&H00000000,&H00000000,0,0,0,0,100,100,0,0,1,2,0",
            "0000,0000,0020,1",
        ),
        "ar-SA" => (
            "Adobe Arabic,26,&H00FFFFFF,&H000000FF,&H00000000,&H00000000,-1,0,0,0,100,100,0,0,1,1,0",
            "0010,0010,0018,0",
        ),
        "es-419" | "es-ES" => (
            "Trebuchet MS,24,&H00FFFFFF,&H000000FF,&H00000000,&H00000000,0,0,0,0,100,100,0,0,1,2,1",
            "0010,0010,0018,1",
        ),
        "fr-FR" => (
            "Trebuchet MS,22,&H00FFFFFF,&H000000FF,&H00000000,&H00000000,-1,0,0,0,100,100,0,0,1,1,1",
            "0002,0002,0025,1",
        ),
        "it-IT" => (
            "Trebuchet MS,22,&H00FFFFFF,&H000000FF,&H00000000,&H00000000,0,0,0,0,100,100,0,0,1,2,0",
            "0010,0010,0015,1",
        ),
        "pt-BR" => (
            "Trebuchet MS,22,&H00FFFFFF,&H000000FF,&H00000000,&H00000000,-1,0,0,0,100,100,0,0,1,2,1",
            "0040,0040,0015,0",
        ),
        "pt-PT" | "pl-PL" | "ca-ES" | "tr-TR" => (
            "Trebuchet MS,22,&H00FFFFFF,&H000000FF,&H00000000,&H00000000,0,0,0,0,100,100,0,0,1,2,1",
            "0010,0010,0018,0",
        ),
        "ru-RU" => (
            "Tahoma,22,&H00FFFFFF,&H000000FF,&H00000000,&H96000000,0,0,0,0,100,100,0,0,1,2,1",
            "0010,0010,0025,204",
        ),
        "id-ID" | "ms-MY" => (
            "Arial,20,&H00FFFFFF,&H0000FFFF,&H00000000,&H7F404040,-1,0,0,0,100,100,0,0,1,2,1",
            "0020,0020,0022,0",
        ),
        "vi-VN" | "zh-CN" | "zh-HK" | "zh-TW" => (
            "Arial Unicode MS,20,&H00FFFFFF,&H0000FFFF,&H00000000,&H7F404040,-1,0,0,0,100,100,0,0,1,2,1",
            "0020,0020,0022,0",
        ),
        "th-TH" => (
            "Noto Sans Thai,30,&H00FFFFFF,&H0000FFFF,&H00000000,&H7F404040,-1,0,0,0,100,100,0,0,1,2,1",
            "0020,0020,0022,0",
        ),
        "hi-IN" => (
            "Noto Sans Devanagari,26,&H00FFFFFF,&H000000FF,&H00000000,&H00000000,0,0,0,0,100,100,0,0,1,2,1",
            "0010,0010,0018,0",
        ),
        "ta-IN" => (
            "Noto Sans Tamil,26,&H00FFFFFF,&H000000FF,&H00000000,&H00000000,0,0,0,0,100,100,0,0,1,2,1",
            "0010,0010,0018,0",
        ),
        "te-IN" => (
            "Noto Sans Telugu,26,&H00FFFFFF,&H000000FF,&H00000000,&H00000000,0,0,0,0,100,100,0,0,1,2,1",
            "0010,0010,0018,0",
        ),
        "ko-KR" => (
            "Malgun Gothic,22,&H00FFFFFF,&H000000FF,&H00000000,&H00000000,0,0,0,0,100,100,0,0,1,2,1",
            "0010,0010,0018,0",
        ),
        _ => (
            "Trebuchet MS,24,&H00FFFFFF,&H000000FF,&H00000000,&H00000000,0,0,0,0,100,100,0,0,1,2,1",
            "0010,0010,0018,0",
        ),
    }
}

/// Sets lines such as `PlayResX: 640` in the first section of the file.
fn set_script_info(lines: &mut Vec<String>, required: &[&str]) {
    if required.is_empty() {
        return;
    }
    let is_start = |line: &String| line.trim().eq_ignore_ascii_case(SCRIPT_INFO);
    let start = lines.iter().position(is_start).unwrap_or_else(|| {
        lines.insert(0, SCRIPT_INFO.into());
        0
    });
    let name = |line: &str| {
        line.split(':')
            .next()
            .map(|name| name.trim().to_lowercase())
    };
    for line in required {
        let section = lines[start + 1..].iter();
        let is_end = |line: &String| line.trim().is_empty() || line.starts_with('[');
        let end = start + 1 + section.take_while(|line| !is_end(line)).count();
        let known = (start + 1..end).find(|at| name(&lines[*at]) == name(line));
        match known {
            Some(at) => lines[at] = (*line).into(),
            None => lines.insert(end, (*line).into()),
        }
    }
}

/// Turns WebVTT captions into subtitles that look like the others.
fn styled(text: &str, locale: &str, settings: &Download) -> String {
    let font = match settings.cc_subs_font.trim() {
        "" => "Trebuchet MS",
        font => font,
    };
    let mut lines = vec![
        "[Script Info]".to_owned(),
        format!("Title: {}", languages::find(locale).name),
        "ScriptType: v4.00+".into(),
        "WrapStyle: 0".into(),
        "PlayResX: 640".into(),
        "PlayResY: 360".into(),
    ];
    lines.extend(border_line(settings).map(String::from));
    lines.extend([
        String::new(),
        "[V4+ Styles]".into(),
        "Format: Name,Fontname,Fontsize,PrimaryColour,SecondaryColour,OutlineColour,BackColour,\
         Bold,Italic,Underline,Strikeout,ScaleX,ScaleY,Spacing,Angle,BorderStyle,Outline,Shadow,\
         Alignment,MarginL,MarginR,MarginV,Encoding"
            .into(),
        format!(
            "Style: Default,{font},24,&H00FFFFFF,&H000000FF,&H00000000,&H00000000,\
             0,0,0,0,100,100,0,0,1,2,1,2,0010,0010,0018,1"
        ),
        String::new(),
        "[Events]".into(),
        "Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text".into(),
    ]);
    let mut source = text.lines().map(str::trim).peekable();
    while let Some(line) = source.next() {
        let Some((start, end)) = times_of(line) else {
            continue;
        };
        let mut spoken = Vec::new();
        while let Some(line) = source.next_if(|line| !line.is_empty() && times_of(line).is_none()) {
            spoken.push(with_ass_marks(line));
        }
        if !spoken.is_empty() {
            let spoken = spoken.join("\\N");
            lines.push(format!(
                "Dialogue: 0,{start},{end},Default,,0,0,0,,{spoken}"
            ));
        }
    }
    lines.push(String::new());
    lines.join("\r\n")
}

/// Reads `00:01:02.345 --> 00:01:04.000`, in the form styled subtitles use: `0:01:02.34`.
fn times_of(line: &str) -> Option<(String, String)> {
    static TIMES: LazyLock<Regex> = LazyLock::new(|| {
        let time = r"(?:(\d+):)?(\d{2}):(\d{2})\.(\d{2})\d";
        Regex::new(&format!(r"^{time}\s*-->\s*{time}")).unwrap()
    });
    let found = TIMES.captures(line)?;
    let time = |first: usize| {
        let part = |at: usize| found.get(first + at).map_or("0", |part| part.as_str());
        let hours: u32 = part(0).parse().unwrap_or_default();
        format!("{hours}:{}:{}.{}", part(1), part(2), part(3))
    };
    Some((time(1), time(5)))
}

fn with_ass_marks(line: &str) -> String {
    static TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"</?([^<>\s.]*)[^<>]*>").unwrap());
    let marked = TAG.replace_all(line, |tag: &regex::Captures| {
        let on = u8::from(!tag[0].starts_with("</"));
        match &tag[1] {
            style @ ("b" | "i" | "u") => format!("{{\\{style}{on}}}"),
            _ => String::new(),
        }
    });
    marked
        .replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::test_support::{Answer, StandIn};

    fn settings() -> Download {
        Download::default()
    }

    fn subtitle(locale: &str, audio: Option<&str>, is_closed_caption: bool) -> Subtitle {
        Subtitle {
            locale: locale.into(),
            address: format!("https://www.crunchyroll.com/{locale}"),
            format: "ass".into(),
            is_closed_caption,
            audio_locale: audio.map(String::from),
        }
    }

    #[test]
    fn only_the_own_track_of_a_dub_is_signs() {
        assert!(subtitle("en-US", Some("en-US"), false).is_signs());
        // The whole dialogue, which comes from the version in the original language.
        assert!(!subtitle("en-US", Some("ja-JP"), false).is_signs());
        assert!(!subtitle("en-US", Some("en-US"), true).is_signs());
        assert!(!subtitle("en-US", None, false).is_signs());
    }

    #[tokio::test]
    async fn wanted_tracks_are_loaded_once() {
        let service = StandIn::new(|_| Answer::ok("[Script Info]\nTitle: x\n"));
        let available = [
            subtitle("en-US", Some("ja-JP"), false),
            subtitle("en-US", Some("en-US"), false),
            subtitle("en-US", Some("ja-JP"), true),
            subtitle("en-US", Some("de-DE"), false),
            subtitle("fr-FR", Some("ja-JP"), false),
        ];
        let wanted = ["en-US".to_owned(), "de-DE".to_owned()];
        let http = service.http();
        let names = async |settings: &Download, wanted: &[String]| {
            let folder = service.dir.path();
            let files = load(&http, &available, wanted, settings, folder).await;
            let files = files.unwrap().files;
            let names = files.iter().map(|file| {
                assert!(file.path.is_file());
                file.path
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            });
            names.collect::<Vec<_>>()
        };

        assert_eq!(names(&settings(), &wanted).await, ["sub_en-US.ass"]);
        let everything = Download {
            include_signs_subs: true,
            include_cc_subs: true,
            subs_download_duplicate: true,
            ..settings()
        };
        assert_eq!(
            names(&everything, &["all".to_owned()]).await,
            [
                "sub_en-US.ass",
                "sub_en-US_signs.ass",
                "sub_en-US_cc.ass",
                "sub_en-US_3.ass",
                "sub_fr-FR.ass",
            ]
        );
    }

    /// What becomes of French subtitles, their signs and German ones if Crunchyroll answers like
    /// this to the French.
    async fn with_french(
        dialogue: fn() -> Answer,
        signs: fn() -> Answer,
    ) -> Result<Loaded, String> {
        let service = StandIn::new(move |request| match request.path.as_str() {
            "/fr-FR" => dialogue(),
            "/signs" => signs(),
            _ => Answer::ok("Text"),
        });
        let available = [
            subtitle("fr-FR", Some("ja-JP"), false),
            Subtitle {
                address: "https://www.crunchyroll.com/signs".into(),
                ..subtitle("fr-FR", Some("fr-FR"), false)
            },
            subtitle("de-DE", Some("ja-JP"), false),
        ];
        let settings = Download {
            include_signs_subs: true,
            ..settings()
        };
        let wanted = ["all".to_owned()];
        let folder = service.dir.path();
        load(&service.http(), &available, &wanted, &settings, folder).await
    }

    #[tokio::test]
    async fn a_language_that_crunchyroll_does_not_have_is_named() {
        let there = || Answer::ok("Text");
        for gone in [Answer::missing, || Answer::new(410, ""), || Answer::ok("")] {
            let loaded = with_french(gone, there).await.unwrap();
            assert_eq!(loaded.missing, ["fr-FR"], "signs are not the dialogue");
            assert_eq!(loaded.files.len(), 2);
        }
        let loaded = with_french(there, Answer::missing).await.unwrap();
        assert_eq!(loaded.missing, [""; 0], "the dialogue is there");
    }

    #[tokio::test]
    async fn a_language_that_may_come_later_fails_the_download() {
        let answers = [
            || Answer::new(403, ""),
            || Answer::new(429, ""),
            || Answer::new(503, ""),
        ];
        for answer in answers {
            let reason = with_french(answer, answer).await.unwrap_err();
            assert!(reason.starts_with("The French subtitles"), "{reason}");
        }
    }

    #[tokio::test]
    async fn a_download_without_any_of_its_subtitles_fails() {
        let answers = Arc::new(Mutex::new(vec![Answer::ok("Late"), Answer::ok(" \n")]));
        let service = StandIn::new(move |request| match request.path.as_str() {
            "/en-US" => answers
                .lock()
                .unwrap()
                .pop()
                .unwrap_or_else(Answer::missing),
            _ => Answer::missing(),
        });
        let http = service.http();
        let folder = service.dir.path();
        let available = [
            subtitle("en-US", Some("ja-JP"), false),
            subtitle("de-DE", Some("ja-JP"), false),
        ];
        let load = async |wanted: &str| {
            load(&http, &available, &[wanted.to_owned()], &settings(), folder).await
        };
        assert_eq!(
            load("en-US").await.unwrap().files.len(),
            1,
            "after an empty answer"
        );
        let reason = load("de-DE").await.unwrap_err();
        assert!(reason.starts_with("The German subtitles could not be downloaded"));
        assert_eq!(load("fr-FR").await, Ok(Loaded::default()), "there are none");
    }

    #[test]
    fn a_header_has_every_value_once() {
        let text = "[Script Info]\nPlayResX: 1\nTitle: x\nplayresx: 640\n\n\
                    [Events]\nDialogue: 1\nDialogue: 2";
        assert_eq!(
            tidy(text, "en-US", &settings()),
            "[Script Info]\r\nplayresx: 640\r\nTitle: x\r\n\r\n\
             [Events]\r\nDialogue: 1\r\nDialogue: 2"
        );
    }

    #[test]
    fn leftovers_of_editors_are_removed() {
        let text = "[Script Info]\r\n; Made by hand\r\nTitle: x\r\nYCbCr Matrix: TV.709\r\n\r\n\
                    [Aegisub Project Garbage]\r\nLast Style Storage: Default\r\n\r\n\r\n\r\n\
                    [Events]\r\nDialogue: 0,0:00:01.00,0:00:02.00,Default,,0,0,0,,; Hello";
        assert_eq!(
            tidy(text, "en-US", &settings()),
            "[Script Info]\r\nTitle: x\r\n\r\n\
             [Events]\r\nDialogue: 0,0:00:01.00,0:00:02.00,Default,,0,0,0,,; Hello"
        );
    }

    #[test]
    fn the_border_follows_the_setting() {
        let with = |choice: &str| {
            let settings = Download {
                subs_add_scaled_border: choice.into(),
                ..settings()
            };
            tidy("[Script Info]\nTitle: x\n\n[Events]\n", "en-US", &settings)
        };
        assert!(!with("DontAdd").contains("ScaledBorderAndShadow"));
        assert!(with("ScaledBorderAndShadowNo").contains("\r\nScaledBorderAndShadow: no\r\n"));
        assert_eq!(
            with("ScaledBorderAndShadowYes"),
            "[Script Info]\r\nTitle: x\r\nScaledBorderAndShadow: yes\r\n\r\n[Events]"
        );
    }

    #[test]
    fn converted_captions_are_repaired() {
        let text = "[Script Info]\n; Script generated by Closed Caption Converter | \
                    www.closedcaptionconverter.com\nPlayDepth: 0\nPlayResX: 384\n\n\
                    [V4+ Styles]\n\
                    Style: Top,Arial,18,&H1,&H2,&H3,&H4,0,0,0,0,100,100,0,0,1,1,0,8,10,10,10,1\n\n\
                    [Events]\nDialogue: 0,0:00:01.00,0:00:02.00,Top,,,,25.00,,Hello\n";
        let repaired = tidy(text, "de-DE", &settings());
        assert!(!repaired.contains("closedcaptionconverter"));
        assert!(!repaired.contains("PlayDepth"));
        assert!(repaired.contains("PlayResX: 640\r\nPlayResY: 360\r\n"));
        assert!(repaired.contains("Style: Top,Arial,23,"));
        assert!(repaired.contains(",1,2,0,8,0000,0000,0020,1"));
        assert!(repaired.contains("Top,,0,0,0,,Hello"));

        let settings = Download {
            fix_ccc_subtitles: false,
            ..settings()
        };
        let kept = tidy(text, "de-DE", &settings);
        assert!(kept.contains("Style: Top,Arial,18,") && kept.contains("PlayDepth: 0"));
    }

    #[test]
    fn captions_become_styled_subtitles() {
        let text = "WEBVTT\n\nNOTE a comment\n\n1\n00:00:01.500 --> 00:00:03.250 align:middle\n\
                    <i>Hello</i> &amp; <c.white>goodbye</c>\nthere\n\n\
                    01:02.345 --> 01:04.000\nLater\n\n10:00:00.000 --> 10:00:01.000\n\n";
        let styled = styled(text, "en-US", &settings());
        let events: Vec<_> = styled
            .lines()
            .filter(|line| line.starts_with("Dialogue"))
            .collect();
        assert_eq!(
            events,
            [
                r"Dialogue: 0,0:00:01.50,0:00:03.25,Default,,0,0,0,,{\i1}Hello{\i0} & goodbye\Nthere",
                "Dialogue: 0,0:01:02.34,0:01:04.00,Default,,0,0,0,,Later",
            ]
        );
        assert!(styled.contains("Style: Default,Trebuchet MS,24,"));
    }
}
