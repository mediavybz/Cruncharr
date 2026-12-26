//! Runs FFmpeg and MKVToolNix, at a low priority so that the page and other programs on the
//! computer stay quick.

use std::path::Path;
use std::process::{Output, Stdio};

use serde::Deserialize;
use tokio::process::Command;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Priority {
    Low,
    /// Only runs when nothing else needs the processor.
    Idle,
}

/// The program is stopped if nobody waits for it any more.
pub fn command(program: &str, args: &[String], priority: Priority) -> Command {
    let mut command = with_priority(program, priority);
    command
        .args(args)
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

#[cfg(unix)]
fn with_priority(program: &str, priority: Priority) -> Command {
    let mut command = Command::new("nice");
    let level = match priority {
        Priority::Low => "10",
        Priority::Idle => "19",
    };
    command.args(["-n", level, program]);
    command
}

#[cfg(windows)]
fn with_priority(program: &str, priority: Priority) -> Command {
    const NO_WINDOW: u32 = 0x0800_0000;
    const BELOW_NORMAL: u32 = 0x4000;
    const IDLE: u32 = 0x40;
    let mut command = Command::new(program);
    command.creation_flags(match priority {
        Priority::Low => NO_WINDOW | BELOW_NORMAL,
        Priority::Idle => NO_WINDOW | IDLE,
    });
    command
}

/// A path as an argument.
pub fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// What the program wrote, or the reason why it failed.
pub async fn run(program: &str, args: &[String]) -> Result<Output, String> {
    let output = finish(program, args).await?;
    match output.status.success() {
        true => Ok(output),
        false => Err(complaint(program, &output)),
    }
}

/// Like [`run`], for programs whose exit code says more than whether they worked.
pub async fn finish(program: &str, args: &[String]) -> Result<Output, String> {
    tracing::debug!("Running {program} {}", args.join(" "));
    let output = command(program, args, Priority::Low).output().await;
    output.map_err(|error| format!("{program} could not be started: {error}"))
}

/// The last thing a program said before it failed. MKVToolNix does not use the error channel.
pub fn complaint(program: &str, output: &Output) -> String {
    let said = |channel: &[u8]| {
        let text = String::from_utf8_lossy(channel);
        let mut lines = text.lines().rev().map(str::trim);
        lines.find(|line| !line.is_empty()).map(str::to_owned)
    };
    let reason = said(&output.stderr).or_else(|| said(&output.stdout));
    let reason = reason.unwrap_or_else(|| "it gave no reason".into());
    format!("{program} failed ({}): {reason}", output.status)
}

/// What is known about a video file. Zero stands for unknown.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Probe {
    pub height: u32,
    pub seconds: f64,
}

pub async fn probe(path: &Path) -> Result<Probe, String> {
    #[derive(Default, Deserialize)]
    #[serde(default)]
    struct Answer {
        streams: Vec<Stream>,
        format: Format,
    }
    #[derive(Default, Deserialize)]
    #[serde(default)]
    struct Stream {
        height: u32,
    }
    #[derive(Default, Deserialize)]
    #[serde(default)]
    struct Format {
        duration: String,
    }

    let args = [
        "-v",
        "error",
        "-select_streams",
        "v:0",
        "-show_entries",
        "stream=height:format=duration",
        "-of",
        "json",
        &text(path),
    ];
    let output = run("ffprobe", &args.map(String::from)).await?;
    let answer: Answer = serde_json::from_slice(&output.stdout)
        .map_err(|error| format!("ffprobe gave an answer that cannot be read: {error}"))?;
    Ok(Probe {
        height: answer.streams.first().map_or(0, |stream| stream.height),
        seconds: answer.format.duration.parse().unwrap_or_default(),
    })
}
