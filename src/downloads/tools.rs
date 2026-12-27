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

/// Stops a program together with everything it started. Without this, FFmpeg would go on after
/// the program that waits for it is gone.
#[cfg(unix)]
pub struct Group(Option<i32>);

#[cfg(unix)]
impl Group {
    /// For a program that was started with [`Command::process_group`]. Has to be dropped before
    /// the program is waited for, because its number may be given to another one afterwards.
    pub fn of(process: &tokio::process::Child) -> Self {
        Self(process.id().and_then(|id| i32::try_from(id).ok()))
    }
}

#[cfg(unix)]
impl Drop for Group {
    fn drop(&mut self) {
        if let Some(group) = self.0 {
            // SAFETY: this only sends a signal.
            unsafe { libc::killpg(group, libc::SIGKILL) };
        }
    }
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
#[derive(Debug, Clone, Copy, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Probe {
    pub width: u32,
    pub height: u32,
    pub seconds: f64,
}

impl Probe {
    /// The number in names such as `1080p`. Black bars are often cut off, so a film with
    /// 1920x816 is `1080p` too.
    pub fn quality(&self) -> u32 {
        self.height.max(self.width * 9 / 16)
    }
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
        width: u32,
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
        "stream=width,height:format=duration",
        "-of",
        "json",
        &text(path),
    ];
    let output = run("ffprobe", &args.map(String::from)).await?;
    let answer: Answer = serde_json::from_slice(&output.stdout)
        .map_err(|error| format!("ffprobe gave an answer that cannot be read: {error}"))?;
    let size = |of: fn(&Stream) -> u32| answer.streams.first().map_or(0, of);
    Ok(Probe {
        width: size(|stream| stream.width),
        height: size(|stream| stream.height),
        seconds: answer.format.duration.parse().unwrap_or_default(),
    })
}

/// Whether the beginning of a track can be decoded. A track that is damaged or still encrypted
/// gives complaints instead of pictures or sound. Fails only if there is no way to find out.
pub async fn is_playable(track: &Path) -> Result<bool, String> {
    /// Good files give no complaints at all.
    const FRAMES_PER_COMPLAINT: usize = 20;
    #[derive(Default, Deserialize)]
    #[serde(default)]
    struct Answer {
        streams: Vec<Stream>,
    }
    #[derive(Default, Deserialize)]
    #[serde(default)]
    struct Stream {
        nb_read_frames: String,
    }

    let args = [
        "-v",
        "error",
        "-read_intervals",
        "%+10",
        "-count_frames",
        "-show_entries",
        "stream=nb_read_frames",
        "-of",
        "json",
        &text(track),
    ];
    let output = finish("ffprobe", &args.map(String::from)).await?;
    let answer: Answer = serde_json::from_slice(&output.stdout).unwrap_or_default();
    let counts = answer.streams.iter();
    let frames: usize = counts
        .filter_map(|s| s.nb_read_frames.parse::<usize>().ok())
        .sum();
    let complaints = String::from_utf8_lossy(&output.stderr).lines().count();
    if complaints > 0 {
        let first = complaint("ffprobe", &output);
        tracing::warn!(
            "{}: {complaints} complaints, such as: {first}",
            track.display()
        );
    }
    Ok(frames > 0 && complaints * FRAMES_PER_COMPLAINT <= frames)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The size of the buffer is written into the file, which FFprobe lists as an additional
    /// property of the video.
    #[tokio::test]
    async fn a_track_with_additional_properties_is_playable() {
        if run("ffmpeg", &["-version".to_owned()]).await.is_err() {
            eprintln!("FFmpeg is not installed, so this is not checked");
            return;
        }
        let folder = tempfile::tempdir().unwrap();
        let track = folder.path().join("video.mp4");
        let mut args = "-v error -f lavfi -i testsrc=size=160x90:rate=10 -t 1 \
                        -c:v mpeg2video -maxrate 500k -bufsize 1000k"
            .split_whitespace()
            .map(String::from)
            .collect::<Vec<_>>();
        args.push(text(&track));
        run("ffmpeg", &args).await.unwrap();
        assert!(is_playable(&track).await.unwrap());

        std::fs::write(&track, "no video at all").unwrap();
        assert!(!is_playable(&track).await.unwrap());
    }
}
