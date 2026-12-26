//! Encodes a finished file again, to make it smaller.

use std::path::Path;
use std::time::{Duration, Instant};

use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};

use super::tools::{self, Priority};
use super::{memory_of_process, Report, Step, Workload};
use crate::encoding::{self, Preset};

/// Encoding is the last part of a download, so it moves the progress from here to 99 %.
const STARTS_AT: f64 = 95.0;
const SHARE: f64 = 0.04;

/// How far FFmpeg is, from the lines it writes for other programs.
#[derive(Debug, Default, PartialEq)]
struct Position {
    seconds: f64,
    /// How much faster than playing it.
    speed: f64,
}

impl Position {
    /// Returns true at the end of a report, which has several lines.
    fn read(&mut self, line: &str) -> bool {
        let (name, value) = line.split_once('=').unwrap_or_default();
        let value = value.trim();
        match name {
            "out_time_us" => {
                let microseconds: f64 = value.parse().unwrap_or_default();
                self.seconds = self.seconds.max(microseconds / 1e6);
            }
            "speed" => self.speed = value.trim_end_matches('x').parse().unwrap_or(self.speed),
            _ => {}
        }
        name == "progress"
    }

    fn step(&self, length: f64, label: &str) -> Step {
        if length <= 0.0 {
            let seconds = self.seconds as u64;
            let (hours, minutes) = (seconds / 3600, seconds / 60 % 60);
            let seconds = seconds % 60;
            return Step {
                percent: STARTS_AT,
                doing: format!("Encoding{label}... {hours:02}:{minutes:02}:{seconds:02}"),
                ..Step::default()
            };
        }
        let percent = (self.seconds / length * 100.0).clamp(0.0, 100.0);
        Step {
            percent: STARTS_AT + percent * SHARE,
            doing: format!("Encoding{label}... {percent:.0}%"),
            seconds_left: match self.speed > 0.0 {
                true => ((length - self.seconds) / self.speed).max(0.0),
                false => 0.0,
            },
            ..Step::default()
        }
    }
}

/// Replaces a file by the encoded one. If that fails, the file stays as it was.
pub async fn encode(
    file: &Path,
    preset: &Preset,
    label: &str,
    workload: &Workload,
    report: &Report,
) -> Result<(), String> {
    report.doing(94.0, format!("Waiting for transcode slot{label}..."));
    let _slot = workload.encoding.enter().await;
    report.doing(STARTS_AT, format!("Encoding{label}..."));

    let mut name = file.file_stem().unwrap_or_default().to_owned();
    name.push(".encoding.");
    name.push(file.extension().unwrap_or_default());
    let encoded = file.with_file_name(name);
    let args = encoding::build(preset, &tools::text(file), &tools::text(&encoded))?;
    let length = tools::probe(file).await.map_or(0.0, |probe| probe.seconds);

    tracing::debug!("Running ffmpeg {}", args.join(" "));
    let mut process = tools::command("ffmpeg", &args, Priority::Idle)
        .spawn()
        .map_err(|error| format!("ffmpeg could not be started: {error}"))?;
    let id = process.id();
    let (Some(output), Some(mut errors)) = (process.stdout.take(), process.stderr.take()) else {
        return Err("The output of ffmpeg cannot be read.".into());
    };
    // Both have to be read all the time. A full channel would stop FFmpeg.
    let errors = tokio::spawn(async move {
        let mut text = Vec::new();
        let _ = errors.read_to_end(&mut text).await;
        String::from_utf8_lossy(&text).into_owned()
    });
    let mut lines = BufReader::new(output).lines();
    let mut position = Position::default();
    let mut most_memory = 0;
    let mut told: Option<Instant> = None;
    while let Ok(Some(line)) = lines.next_line().await {
        if !position.read(&line) {
            continue;
        }
        let memory = id.and_then(memory_of_process).unwrap_or(0);
        most_memory = most_memory.max(memory);
        if told.is_none_or(|told| told.elapsed() >= Duration::from_secs(1)) {
            told = Some(Instant::now());
            report.step(position.step(length, label));
        }
    }
    let status = process.wait().await.map_err(|error| error.to_string())?;
    if most_memory > 0 {
        workload.memory.saw_encoder(most_memory);
    }
    if status.success() && encoded.is_file() {
        let replaced = tokio::fs::rename(&encoded, file).await;
        return replaced.map_err(|error| format!("The encoded file cannot be used: {error}"));
    }
    let _ = tokio::fs::remove_file(&encoded).await;
    let errors = errors.await.unwrap_or_default();
    let reason = errors.lines().rev().find(|line| !line.trim().is_empty());
    let reason = reason.unwrap_or("no reason given").trim();
    Err(format!(
        "Encoding failed ({status}) with {}: {reason}",
        preset.preset_name
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_progress_comes_from_the_lines_of_ffmpeg() {
        let mut position = Position::default();
        assert!(!position.read("out_time_us=N/A"));
        assert!(!position.read("out_time_us=360000000"));
        assert!(!position.read("speed=   2x"));
        assert!(position.read("progress=continue"));
        let step = position.step(1440.0, " en-US");
        assert_eq!(step.doing, "Encoding en-US... 25%");
        assert_eq!(step.percent, 96.0);
        assert_eq!(step.seconds_left, 540.0);
        assert_eq!(position.step(0.0, "").doing, "Encoding... 00:06:00");
    }
}
