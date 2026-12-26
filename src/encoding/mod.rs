//! Encoding presets: the built-in ones, and those the user adds.

mod command;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub use command::{build, split_arguments, validate};

use crate::{files, json};

const SOURCE_AV1: &str = "[CrunchArr] AV1 Main10 Source (SVT preset 5)";

/// Settings store presets by name, so every earlier name of a built-in must keep working.
const EARLIER_NAMES: [&str; 2] = [
    "[CrunchArr] AV1 Main10 Source (SVT preset 8)",
    "[CrunchArr] AV1 Main10 Source (SVT preset 6)",
];

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Preset {
    pub preset_name: String,
    pub codec: String,
    /// `width:height`. Empty keeps the size of the source.
    pub resolution: String,
    /// Empty keeps the frame rate of the source.
    pub frame_rate: String,
    /// -1 leaves the quality to the encoder.
    pub crf: i32,
    pub additional_parameters: Vec<String>,
}

/// The built-in presets. Those in brackets re-encode only the video, in 10 bit, and copy the
/// audio, subtitles and fonts.
pub fn built_in() -> Vec<Preset> {
    const COPY_THE_REST: [&str; 3] = ["-c:a copy", "-c:s copy", "-c:t copy"];
    let ten_bit =
        |name: &str, codec: &str, size: &str, rate: &str, crf, settings: &[&str]| Preset {
            preset_name: name.into(),
            codec: codec.into(),
            resolution: size.into(),
            frame_rate: rate.into(),
            crf,
            additional_parameters: ["-map 0", "-pix_fmt yuv420p10le"]
                .iter()
                .chain(settings)
                .chain(&COPY_THE_REST)
                .map(|line| line.to_string())
                .collect(),
        };

    let mut source_av1 = ten_bit(
        SOURCE_AV1,
        "libsvtav1",
        "",
        "",
        24,
        &[
            "-preset 5",
            "-svtav1-params tune=0:aq-mode=2:enable-overlays=0",
        ],
    );
    source_av1.additional_parameters.extend(
        [
            "-metadata encoder=CrunchArr",
            "-metadata encoded_by=CrunchArr",
            "-metadata encoding_tool=\"FFmpeg Nightly + SVT-AV1\"",
            "-metadata comment=\"CrunchArr AV1 Main10 Source\"",
        ]
        .map(String::from),
    );

    let mut presets = vec![
        source_av1,
        ten_bit(
            "[EMBER] Anime HEVC 10-bit (unofficial)",
            "libx265",
            "-2:1080",
            "24000/1001",
            21,
            &[
                "-preset slow",
                "-x265-params limit-sao=1:bframes=8:psy-rd=1.5:psy-rdoq=2.0:aq-mode=3:deblock=-1,-1",
            ],
        ),
        ten_bit(
            "[neoHEVC] Anime HEVC 10-bit (unofficial)",
            "libx265",
            "-2:1080",
            "24000/1001",
            19,
            &[
                "-preset veryslow",
                "-x265-params me=star:subme=7:psy-rd=2.0:psy-rdoq=1.0:aq-mode=3:aq-strength=0.8:deblock=-1,-1:bframes=8:ref=6",
            ],
        ),
        // The published recipe uses options that only the SVT-AV1-PSY fork has, and the bundled
        // encoder refuses to start with them. Film grain 8 stands in for its photon noise.
        ten_bit(
            "[Trix] Anime AV1 10-bit (unofficial)",
            "libsvtav1",
            "",
            "",
            25,
            &[
                "-preset 2",
                "-svtav1-params film-grain=8:film-grain-denoise=0:keyint=193:scm=0:enable-tf=2:luminance-qp-bias=33:fast-decode=1:enable-dlf=2",
            ],
        ),
    ];
    let sizes = [
        ("1080", "1920"),
        ("720", "1280"),
        ("480", "854"),
        ("360", "640"),
        ("240", "426"),
    ];
    for (label, codec, crf) in [
        ("AV1", "libaom-av1", 30),
        ("H.265", "libx265", 28),
        ("H.264", "libx264", 23),
    ] {
        presets.extend(sizes.map(|(height, width)| Preset {
            preset_name: format!("{label} {height}p24"),
            codec: codec.into(),
            resolution: format!("{width}:{height}"),
            frame_rate: "24000/1001".into(),
            crf,
            additional_parameters: vec!["-map 0".into()],
        }));
    }
    presets
}

pub struct Presets {
    dir: PathBuf,
    built_in: Vec<Preset>,
    custom: Mutex<Vec<Custom>>,
}

struct Custom {
    preset: Preset,
    file: PathBuf,
}

fn current_name(name: &str) -> &str {
    if EARLIER_NAMES.contains(&name) {
        SOURCE_AV1
    } else {
        name
    }
}

impl Presets {
    pub fn open(dir: PathBuf) -> Self {
        let built_in = built_in();
        let mut custom = BTreeMap::new();
        for file in std::fs::read_dir(&dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
        {
            if file.extension().is_none_or(|extension| extension != "json") {
                continue;
            }
            match read(&file) {
                Ok(preset)
                    if built_in
                        .iter()
                        .all(|other| other.preset_name != preset.preset_name) =>
                {
                    custom
                        .entry(preset.preset_name.clone())
                        .or_insert(Custom { preset, file });
                }
                Ok(_) => {}
                Err(error) => {
                    tracing::warn!("Skipping the preset file {}: {error}", file.display())
                }
            }
        }
        Self {
            dir,
            built_in,
            custom: Mutex::new(custom.into_values().collect()),
        }
    }

    pub fn all(&self) -> Vec<Preset> {
        let custom = self.custom.lock().unwrap();
        self.built_in
            .iter()
            .chain(custom.iter().map(|custom| &custom.preset))
            .cloned()
            .collect()
    }

    pub fn get(&self, name: &str) -> Option<Preset> {
        let name = current_name(name);
        self.all()
            .into_iter()
            .find(|preset| preset.preset_name == name)
    }

    pub fn is_built_in(&self, name: &str) -> bool {
        let name = current_name(name);
        self.built_in
            .iter()
            .any(|preset| preset.preset_name == name)
    }

    /// Adds a preset or replaces the user's own one of the same name.
    pub fn save(&self, preset: Preset) -> Result<(), String> {
        validate(&preset)?;
        if self.is_built_in(&preset.preset_name) {
            return Err("Cannot overwrite a built-in preset".into());
        }
        let mut custom = self.custom.lock().unwrap();
        let existing = custom
            .iter()
            .position(|other| other.preset.preset_name == preset.preset_name);
        // The file name is a hash, so names such as `a/b` and `a_b` cannot collide.
        let file = existing.map_or_else(
            || {
                self.dir
                    .join(format!("{:X}.json", Sha256::digest(&preset.preset_name)))
            },
            |position| custom[position].file.clone(),
        );
        let content = serde_json::to_vec_pretty(&preset).map_err(|e| e.to_string())?;
        files::write(&file, &content).map_err(|error| {
            tracing::error!("Failed to save the preset {}: {error}", preset.preset_name);
            "Failed to save preset".to_owned()
        })?;
        match existing {
            Some(position) => custom[position].preset = preset,
            None => custom.push(Custom { preset, file }),
        }
        Ok(())
    }

    /// Removes one of the user's own presets. False if there is none of that name.
    pub fn remove(&self, name: &str) -> std::io::Result<bool> {
        let mut custom = self.custom.lock().unwrap();
        let Some(position) = custom
            .iter()
            .position(|other| other.preset.preset_name == name)
        else {
            return Ok(false);
        };
        match std::fs::remove_file(&custom[position].file) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        custom.remove(position);
        Ok(true)
    }
}

fn read(file: &Path) -> Result<Preset, String> {
    let content = std::fs::read(file).map_err(|e| e.to_string())?;
    let preset = json::from_slice(&content).map_err(|e| e.to_string())?;
    validate(&preset)?;
    Ok(preset)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn preset(name: &str, crf: i32) -> Preset {
        Preset {
            preset_name: name.into(),
            codec: "libx264".into(),
            crf,
            ..Preset::default()
        }
    }

    #[test]
    fn earlier_names_of_a_built_in_still_work() {
        let dir = tempfile::tempdir().unwrap();
        let presets = Presets::open(dir.path().join("missing"));
        for name in EARLIER_NAMES {
            assert_eq!(presets.get(name).unwrap().preset_name, SOURCE_AV1);
            assert!(presets.is_built_in(name));
            assert!(presets.save(preset(name, 20)).is_err());
        }
        assert_eq!(presets.all().len(), 19);
    }

    #[test]
    fn similar_names_stay_separate_across_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let presets = Presets::open(dir.path().into());
        presets.save(preset("a/b", 20)).unwrap();
        presets.save(preset("a/b", 21)).unwrap();
        presets.save(preset("a_b", 23)).unwrap();

        let presets = Presets::open(dir.path().into());
        assert_eq!(presets.get("a/b").unwrap().crf, 21);
        assert_eq!(presets.get("a_b").unwrap().crf, 23);
        assert!(presets.remove("a/b").unwrap());
        assert!(!presets.remove("a/b").unwrap());
        assert_eq!(Presets::open(dir.path().into()).get("a_b").unwrap().crf, 23);
    }

    #[test]
    fn files_from_the_earlier_app_load_and_broken_ones_are_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let saved = r#"{"PresetName":"Mine","Codec":"libx265","Resolution":null,"FrameRate":"","Crf":22,"AdditionalParameters":["-map 0"]}"#;
        std::fs::write(dir.path().join("mine.json"), saved).unwrap();
        std::fs::write(dir.path().join("broken.json"), "{").unwrap();
        let mine = Presets::open(dir.path().into()).get("Mine").unwrap();
        assert_eq!((mine.crf, mine.resolution.as_str()), (22, ""));
        assert_eq!(mine.additional_parameters, ["-map 0"]);
    }

    #[test]
    fn a_preset_that_cannot_be_saved_is_not_offered() {
        let dir = tempfile::tempdir().unwrap();
        let blocked = dir.path().join("file");
        std::fs::write(&blocked, "").unwrap();
        let presets = Presets::open(blocked.join("presets"));
        assert!(presets.save(preset("Mine", 20)).is_err());
        assert!(presets.get("Mine").is_none());
    }
}
