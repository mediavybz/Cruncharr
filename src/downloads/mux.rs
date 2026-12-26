//! Puts all tracks of an episode into one file.

use std::path::{Path, PathBuf};

use serde::Deserialize;

use super::chapters::{self, Chapter};
use super::fonts::Font;
use super::subtitles::SubtitleFile;
use super::tools::{self, text};
use crate::config::Download;
use crate::encoding::split_arguments;
use crate::languages::{self, Language};

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct VideoFile {
    pub path: PathBuf,
    pub locale: String,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AudioFile {
    pub path: PathBuf,
    pub locale: String,
    /// Tells people who cannot see the picture what happens in it.
    pub is_description: bool,
    pub delay_ms: i64,
}

/// Everything that goes into one file.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Parts {
    pub videos: Vec<VideoFile>,
    pub audio: Vec<AudioFile>,
    pub subtitles: Vec<SubtitleFile>,
    pub chapters: Vec<Chapter>,
    pub fonts: Vec<Font>,
    pub cover: Option<PathBuf>,
    pub description: Option<String>,
}

pub struct Mux<'a> {
    pub parts: &'a Parts,
    /// The dub that players start with.
    pub first_dub: &'a str,
    pub settings: &'a Download,
    /// For lists that the programs read from a file.
    pub folder: &'a Path,
}

impl Parts {
    /// Tracks in the order of the settings, which is the order players show them in.
    pub fn sort(&mut self, settings: &Download) {
        let place = |list: &[String], locale: &str| {
            let position = list.iter().position(|l| l.eq_ignore_ascii_case(locale));
            position.unwrap_or(list.len())
        };
        self.audio.sort_by_key(|file| {
            let place = place(&settings.dub_languages, &file.locale);
            (place, file.is_description)
        });
        self.subtitles.sort_by_key(|file| {
            let place = place(&settings.soft_subs, &file.locale);
            (place, file.is_closed_caption, file.is_signs)
        });
    }
}

impl Mux<'_> {
    pub async fn write(&self, output: &Path) -> Result<(), String> {
        // MKVToolNix only writes MKV. FFmpeg can do both, but cannot add fonts.
        let is_mkv = output
            .extension()
            .is_some_and(|extension| extension == "mkv");
        if is_mkv {
            match self.with_mkvmerge(output).await {
                Ok(()) => return Ok(()),
                Err(reason) => tracing::warn!("Trying FFmpeg instead: {reason}"),
            }
        }
        let args = self.ffmpeg_arguments(output)?;
        tools::run("ffmpeg", &args).await?;
        Ok(())
    }

    async fn with_mkvmerge(&self, output: &Path) -> Result<(), String> {
        const WARNINGS: i32 = 1;
        let args = self.mkvmerge_arguments(output)?;
        let result = tools::finish("mkvmerge", &args).await?;
        match result.status.code() {
            Some(0) => Ok(()),
            Some(WARNINGS) if output.is_file() => {
                tracing::warn!("{}", tools::complaint("mkvmerge", &result));
                Ok(())
            }
            _ => Err(tools::complaint("mkvmerge", &result)),
        }
    }

    fn write_list(&self, name: &str, content: &str) -> Result<String, String> {
        let path = self.folder.join(name);
        std::fs::write(&path, content).map_err(|error| format!("{name}: {error}"))?;
        Ok(text(&path))
    }

    fn is_first_audio(&self, file: &AudioFile) -> bool {
        !file.is_description && file.locale.eq_ignore_ascii_case(self.first_dub)
    }

    /// The subtitle that players show without being asked.
    fn first_subtitle(&self) -> Option<&SubtitleFile> {
        let mut own = self.subtitles().iter().filter(|file| {
            let is_own = file.locale.eq_ignore_ascii_case(&self.settings.default_sub);
            is_own && !file.is_closed_caption
        });
        let whole = own.clone().find(|file| !file.is_signs);
        match self.settings.mux_default_sub_signs {
            true => own.find(|file| file.is_signs).or(whole),
            false => whole,
        }
    }

    fn subtitles(&self) -> &[SubtitleFile] {
        match self.settings.mux_skip_subs {
            true => &[],
            false => &self.parts.subtitles,
        }
    }

    fn subtitle_title(&self, file: &SubtitleFile) -> String {
        let language = languages::find(&file.locale);
        let mut title = match language.language {
            "" => language.name,
            own_name => own_name,
        }
        .to_owned();
        if file.is_closed_caption {
            title = format!("{title} {}", self.settings.cc_tag);
        }
        if file.is_signs {
            title += " Signs";
        }
        title
    }

    fn mkvmerge_arguments(&self, output: &Path) -> Result<Vec<String>, String> {
        let settings = self.settings;
        let mut args = vec!["-o".to_owned(), text(output)];
        args.extend(own_options(&settings.mux_mkvmerge)?);
        let mut add = |more: &[&str]| args.extend(more.iter().map(|arg| arg.to_string()));
        let track = |title: &str, language: &Language, is_first: bool| {
            [
                "--track-name".to_owned(),
                format!("0:{title}"),
                "--language".into(),
                format!("0:{}", language.code),
                "--default-track".into(),
                format!("0:{}", if is_first { "yes" } else { "no" }),
            ]
        };

        for file in &self.parts.videos {
            let language = languages::find(&file.locale);
            let is_first = file
                .locale
                .eq_ignore_ascii_case(&settings.mux_default_video);
            add(&["--video-tracks", "0", "--no-audio"]);
            add(&track(language.name, &language, is_first)
                .each_ref()
                .map(String::as_str));
            add(&[&text(&file.path)]);
        }
        for file in &self.parts.audio {
            let language = languages::find(&file.locale);
            let title = audio_title(file, &language);
            add(&["--audio-tracks", "0", "--no-video"]);
            let track = track(&title, &language, self.is_first_audio(file));
            add(&track.each_ref().map(String::as_str));
            if file.is_description {
                add(&["--visual-impaired-flag", "0:yes"]);
            }
            if file.delay_ms != 0 {
                add(&["--sync", &format!("0:{}", file.delay_ms)]);
            }
            add(&[&text(&file.path)]);
        }
        let first = self.first_subtitle();
        for file in self.subtitles() {
            let is_first = first == Some(file);
            let language = languages::find(&file.locale);
            let track = track(&self.subtitle_title(file), &language, is_first);
            add(&track.each_ref().map(String::as_str));
            if file.is_closed_caption && settings.cc_subs_muxing_flag {
                add(&["--hearing-impaired-flag", "0:yes"]);
            }
            if file.is_signs && settings.signs_subs_as_forced
                || is_first && settings.mux_default_sub_forced_display
            {
                add(&["--forced-display-flag", "0:yes"]);
            }
            add(&[&text(&file.path)]);
        }
        for font in &self.parts.fonts {
            add(&["--attachment-mime-type", font.media_type]);
            add(&["--attach-file", &text(&font.path)]);
        }
        if let Some(cover) = &self.parts.cover {
            add(&["--attachment-name", "cover.png"]);
            add(&["--attachment-mime-type", "image/png"]);
            add(&["--attach-file", &text(cover)]);
        }
        if !self.parts.chapters.is_empty() {
            let list = chapters::for_mkvmerge(&self.parts.chapters);
            add(&["--chapters", &self.write_list("chapters.txt", &list)?]);
        }
        if let Some(title) = self.title() {
            add(&["--title", title]);
        }
        if let Some(description) = &self.parts.description {
            let tags = description_tags(description);
            add(&["--global-tags", &self.write_list("description.xml", &tags)?]);
        }
        Ok(args)
    }

    fn title(&self) -> Option<&str> {
        let title = self.settings.video_title.as_deref();
        title.filter(|title| !title.is_empty())
    }

    fn ffmpeg_arguments(&self, output: &Path) -> Result<Vec<String>, String> {
        let settings = self.settings;
        let mut inputs: Vec<String> = Vec::new();
        let mut tracks: Vec<String> = Vec::new();
        let mut count = 0;
        let mut input = |options: &[&str], path: &str| {
            inputs.extend(options.iter().map(|option| option.to_string()));
            inputs.extend(["-i".to_owned(), path.to_owned()]);
            count += 1;
            count - 1
        };
        let mut track = |kind: &str, number: usize, source: usize, values: [&str; 3]| {
            let [title, language, disposition] = values;
            tracks.extend([
                "-map".to_owned(),
                format!("{source}:{kind}"),
                format!("-metadata:s:{kind}:{number}"),
                format!("title={title}"),
                format!("-metadata:s:{kind}:{number}"),
                format!("language={language}"),
                format!("-disposition:{kind}:{number}"),
                disposition.to_owned(),
            ]);
        };
        let first_or_not = |is_first: bool| if is_first { "default" } else { "0" };

        let is_mp3 = output
            .extension()
            .is_some_and(|extension| extension == "mp3");
        if is_mp3 {
            let audio = self.parts.audio.first().ok_or("There is no audio")?;
            input(&[], &text(&audio.path));
        } else {
            for (number, file) in self.parts.videos.iter().enumerate() {
                let language = languages::find(&file.locale);
                let is_first = file
                    .locale
                    .eq_ignore_ascii_case(&settings.mux_default_video);
                let source = input(&[], &text(&file.path));
                let values = [language.name, language.code, first_or_not(is_first)];
                track("v", number, source, values);
            }
            for (number, file) in self.parts.audio.iter().enumerate() {
                let language = languages::find(&file.locale);
                let delay = (file.delay_ms as f64 / 1000.0).to_string();
                let options: &[&str] = match file.delay_ms {
                    0 => &[],
                    _ => &["-itsoffset", &delay],
                };
                let source = input(options, &text(&file.path));
                let disposition = match file.is_description {
                    true => "visual_impaired+descriptions",
                    false => first_or_not(self.is_first_audio(file)),
                };
                let title = audio_title(file, &language);
                track("a", number, source, [&title, language.code, disposition]);
            }
            let first = self.first_subtitle();
            for (number, file) in self.subtitles().iter().enumerate() {
                let source = input(&[], &text(&file.path));
                let title = self.subtitle_title(file);
                let code = languages::find(&file.locale).code;
                let disposition = first_or_not(first == Some(file));
                track("s", number, source, [&title, code, disposition]);
            }
            if !self.parts.chapters.is_empty() {
                let list = chapters::for_ffmpeg(&self.parts.chapters);
                let source = input(&[], &self.write_list("chapters.ffmeta", &list)?);
                tracks.extend(["-map_metadata".to_owned(), source.to_string()]);
            }
        }

        let mut args: Vec<String> = ["-nostdin", "-y", "-loglevel", "warning"]
            .map(String::from)
            .to_vec();
        args.append(&mut inputs);
        args.append(&mut tracks);
        let mut add = |more: &[&str]| args.extend(more.iter().map(|arg| arg.to_string()));
        if is_mp3 {
            add(&["-c:a", "libmp3lame"]);
        } else {
            let is_mp4 = output
                .extension()
                .is_some_and(|extension| extension == "mp4");
            let subtitles = if is_mp4 { "mov_text" } else { "ass" };
            add(&["-c:v", "copy", "-c:a", "copy", "-c:s", subtitles]);
        }
        if let Some(title) = self.title() {
            add(&["-metadata", &format!("title={title}")]);
        }
        if let Some(description) = &self.parts.description {
            add(&["-metadata", &format!("comment={description}")]);
        }
        args.extend(own_options(&settings.mux_ffmpeg)?);
        args.push(text(output));
        Ok(args)
    }
}

fn audio_title(file: &AudioFile, language: &Language) -> String {
    let mark = if file.is_description { " [AD]" } else { "" };
    format!("{}{mark}", language.name)
}

/// The options the user added in the settings.
fn own_options(lines: &[String]) -> Result<Vec<String>, String> {
    let options: Result<Vec<_>, _> = lines.iter().map(|line| split_arguments(line)).collect();
    Ok(options?.concat())
}

fn description_tags(description: &str) -> String {
    let description = description
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<Tags><Tag><Targets><TargetTypeValue>50</TargetTypeValue></Targets><Simple><Name>DESCRIPTION</Name><String>{description}</String></Simple></Tag></Tags>
"#
    )
}

#[cfg(test)]
mod tests;
