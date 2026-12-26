//! Turns a preset into FFmpeg arguments.

use std::sync::LazyLock;

use regex::Regex;

use super::Preset;

/// The highest quality number an encoder accepts.
fn max_quality(codec: &str) -> i32 {
    match codec {
        "libaom-av1" | "libsvtav1" | "librav1e" | "av1_nvenc" | "av1_qsv" | "av1_amf" => 63,
        _ => 51,
    }
}

pub fn validate(preset: &Preset) -> Result<(), String> {
    static CODEC: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[a-zA-Z0-9_-]+$").unwrap());
    static RESOLUTION: LazyLock<Regex> =
        LazyLock::new(|| Regex::new("^(?:-2|[1-9][0-9]*):(?:-2|[1-9][0-9]*)$").unwrap());
    static FRAME_RATE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new("^[1-9][0-9]*(?:[.][0-9]+|/[1-9][0-9]*)?$").unwrap());

    let fits = |text: &str, pattern: &Regex| text.is_empty() || pattern.is_match(text);
    let limit = max_quality(&preset.codec);
    let problem = if preset.preset_name.trim().is_empty() {
        "Preset name is required.".into()
    } else if !fits(&preset.codec, &CODEC) {
        "Invalid codec name.".into()
    } else if !(-1..=limit).contains(&preset.crf) {
        format!("Quality must be -1 (encoder default) or 0–{limit} for this codec.")
    } else if !fits(&preset.resolution, &RESOLUTION) {
        "Resolution must be width:height, with -2 allowed for automatic aspect ratio.".into()
    } else if preset.resolution == "-2:-2" {
        "Specify at least one resolution dimension.".into()
    } else if !fits(&preset.frame_rate, &FRAME_RATE) {
        "Frame rate must be a positive number or fraction (for example 24000/1001).".into()
    } else {
        let extra = extra_arguments(preset)?;
        let sets_codec =
            |argument: &String| matches!(argument.as_str(), "-c:v" | "-codec:v" | "-vcodec");
        if !preset.codec.is_empty() || extra.iter().any(sets_codec) {
            return Ok(());
        }
        "Specify a video codec or provide -c:v in Additional Parameters.".into()
    };
    Err(problem)
}

/// The FFmpeg arguments that encode `input` into `output`.
pub fn build(preset: &Preset, input: &str, output: &str) -> Result<Vec<String>, String> {
    validate(preset)?;
    let extra = extra_arguments(preset)?;
    let mut args: Vec<String> = Vec::new();
    let mut add = |more: &[&str]| args.extend(more.iter().map(|arg| arg.to_string()));

    add(&["-nostdin", "-hide_banner", "-y", "-i", input]);
    // Older presets map the streams themselves. Mapping them twice would double every track.
    if !extra.iter().any(|argument| argument == "-map") {
        add(&["-map", "0"]);
    }
    // Copy everything but the video. Left to itself, FFmpeg re-encodes the audio and can fail on
    // styled subtitles and fonts.
    add(&["-c", "copy"]);
    if !preset.codec.is_empty() {
        add(&["-c:v", &preset.codec]);
    }
    let quality = preset.crf.to_string();
    if preset.crf != -1 && !matches!(preset.codec.as_str(), "" | "copy") {
        add(&quality_arguments(&preset.codec, &quality));
    }
    let mut filters = Vec::new();
    if !preset.resolution.is_empty() {
        filters.push(format!("scale={}", preset.resolution));
    }
    if !preset.frame_rate.is_empty() {
        filters.push(format!("fps={}", preset.frame_rate));
    }
    if !filters.is_empty() {
        add(&["-vf", &filters.join(",")]);
    }
    args.extend(extra);
    args.extend(["-progress", "pipe:1", "-nostats", output].map(String::from));
    Ok(args)
}

fn quality_arguments<'a>(codec: &str, quality: &'a str) -> Vec<&'a str> {
    match codec {
        "h264_nvenc" | "hevc_nvenc" | "av1_nvenc" => vec!["-cq", quality, "-b:v", "0"],
        "h264_qsv" | "hevc_qsv" | "av1_qsv" => vec!["-global_quality", quality],
        "h264_amf" => vec![
            "-rc", "cqp", "-qp_i", quality, "-qp_p", quality, "-qp_b", quality,
        ],
        "hevc_amf" | "av1_amf" => vec!["-rc", "cqp", "-qp_i", quality, "-qp_p", quality],
        "h264_vaapi" | "hevc_vaapi" | "av1_vaapi" => vec!["-qp", quality],
        "libaom-av1" => vec!["-crf", quality, "-b:v", "0"],
        _ => vec!["-crf", quality],
    }
}

fn extra_arguments(preset: &Preset) -> Result<Vec<String>, String> {
    let mut args = Vec::new();
    for line in &preset.additional_parameters {
        args.extend(split_arguments(line)?);
    }
    Ok(args)
}

/// Splits a command line at spaces that are not inside quotes.
pub fn split_arguments(line: &str) -> Result<Vec<String>, String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut quote = None;
    for c in line.chars() {
        match quote {
            Some(open) if c == open => quote = None,
            None if c == '\'' || c == '"' => quote = Some(c),
            None if c.is_whitespace() => {
                if !current.is_empty() {
                    args.push(std::mem::take(&mut current));
                }
            }
            _ => current.push(c),
        }
    }
    if quote.is_some() {
        return Err("Unclosed quote in Additional Parameters.".into());
    }
    if !current.is_empty() {
        args.push(current);
    }
    Ok(args)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encoding::built_in;

    fn preset(codec: &str, crf: i32) -> Preset {
        Preset {
            preset_name: "Test".into(),
            codec: codec.into(),
            crf,
            ..Preset::default()
        }
    }

    fn after<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
        let position = args.iter().position(|arg| arg == flag)?;
        args.get(position + 1).map(String::as_str)
    }

    #[test]
    fn every_built_in_preset_is_valid_and_maps_the_streams_once() {
        for preset in built_in() {
            let args = build(&preset, "source.mkv", "output.mkv").unwrap();
            assert_eq!(args.iter().filter(|arg| *arg == "-map").count(), 1);
            assert_eq!(after(&args, "-c"), Some("copy"));
            assert!(!args.contains(&"-map 0".to_owned()));
        }
    }

    #[test]
    fn each_encoder_gets_its_own_quality_flag() {
        for (codec, flag, quality) in [
            ("av1_nvenc", "-cq", 60),
            ("av1_qsv", "-global_quality", 30),
            ("hevc_vaapi", "-qp", 24),
            ("libsvtav1", "-crf", 60),
        ] {
            let args = build(&preset(codec, quality), "in.mkv", "out.mkv").unwrap();
            assert_eq!(after(&args, flag), Some(quality.to_string().as_str()));
            assert_eq!(flag == "-crf", args.contains(&"-crf".to_owned()));
            assert!(
                !args.contains(&"-vf".to_owned()),
                "the source size and rate are kept"
            );
        }
        assert!(validate(&preset("libx264", 52)).is_err());
    }

    #[test]
    fn quotes_and_the_default_quality_are_respected() {
        let mut preset = preset("libx264", -1);
        preset.additional_parameters = vec![
            "-metadata title='Two words'".into(),
            "-metadata comment=\"Other words\"".into(),
        ];
        let args = build(&preset, "in.mkv", "out.mkv").unwrap();
        assert!(args.contains(&"title=Two words".to_owned()));
        assert!(args.contains(&"comment=Other words".to_owned()));
        assert!(!args.contains(&"-crf".to_owned()));
        assert!(split_arguments("-metadata title='broken").is_err());
    }
}
