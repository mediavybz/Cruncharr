//! Finds the fonts that styled subtitles ask for.

use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use indexmap::IndexSet;
use regex::Regex;

#[derive(Debug, Clone, PartialEq)]
pub struct Font {
    pub path: PathBuf,
    pub media_type: &'static str,
}

/// Files of common fonts whose name is not the name of the font.
const ABBREVIATED: [(&str, &str); 26] = [
    ("andale mono", "andalemo"),
    ("arial black", "ariblk"),
    ("arial bold", "arialbd"),
    ("arial bold italic", "arialbi"),
    ("arial italic", "ariali"),
    ("arial unicode ms", "arialuni"),
    ("comic sans ms", "comic"),
    ("comic sans ms bold", "comicbd"),
    ("courier new", "cour"),
    ("courier new bold", "courbd"),
    ("courier new bold italic", "courbi"),
    ("courier new italic", "couri"),
    ("georgia bold", "georgiab"),
    ("georgia bold italic", "georgiaz"),
    ("georgia italic", "georgiai"),
    ("times new roman", "times"),
    ("times new roman bold", "timesbd"),
    ("times new roman bold italic", "timesbi"),
    ("times new roman italic", "timesi"),
    ("trebuchet ms", "trebuc"),
    ("trebuchet ms bold", "trebucbd"),
    ("trebuchet ms bold italic", "trebucbi"),
    ("trebuchet ms italic", "trebucit"),
    ("verdana bold", "verdanab"),
    ("verdana bold italic", "verdanaz"),
    ("verdana italic", "verdanai"),
];

/// The fonts a subtitle names in its styles, and if wanted those it switches to in between.
pub fn names_in(subtitle: &str, with_typesetting: bool) -> IndexSet<String> {
    static SWITCH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\\fn([^\\}\r\n]+)").unwrap());
    let styles = subtitle.lines().filter_map(|line| {
        let style = line.strip_prefix("Style:")?;
        style.split(',').nth(1)
    });
    let mut names: IndexSet<_> = styles.map(plain).collect();
    if with_typesetting {
        let switches = SWITCH.captures_iter(subtitle);
        names.extend(switches.map(|found| plain(found.get(1).map_or("", |name| name.as_str()))));
    }
    names.retain(|name| !name.is_empty() && !name.chars().all(|c| c.is_ascii_digit()));
    names
}

/// `@TimesNewRomanPS_Bold` becomes `times new roman ps bold`.
fn plain(name: &str) -> String {
    let name = name.trim().trim_matches('"').trim_start_matches('@');
    let mut spaced = String::new();
    let mut was_small = false;
    for letter in name.chars() {
        if was_small && letter.is_ascii_uppercase() {
            spaced.push(' ');
        }
        was_small = letter.is_ascii_lowercase();
        spaced.push(if matches!(letter, '_' | '-') {
            ' '
        } else {
            letter
        });
    }
    let spaced = spaced.to_lowercase();
    // `ArialMT` is the name of Arial inside its file.
    let name = spaced.strip_suffix("mt").unwrap_or(&spaced);
    name.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The files of the fonts. What is not on this computer is left out.
pub fn find(names: &IndexSet<String>, folders: &[PathBuf]) -> Vec<Font> {
    let mut files = Vec::new();
    for folder in folders {
        list(folder, &mut files);
    }
    let mut fonts: Vec<Font> = Vec::new();
    let mut missing = Vec::new();
    for name in names {
        match best(name, &files) {
            Some(font) if fonts.iter().any(|known| known.path == font.path) => {}
            Some(font) => fonts.push(font.clone()),
            None => missing.push(name.as_str()),
        }
    }
    if !missing.is_empty() {
        tracing::warn!("Fonts that are not installed: {}", missing.join(", "));
    }
    fonts
}

fn best<'a>(name: &str, files: &'a [(String, Font)]) -> Option<&'a Font> {
    let known = ABBREVIATED.iter().find(|(font, _)| *font == name);
    let file = known.map(|(_, file)| files.iter().find(|(name, _)| name == file));
    if let Some(Some((_, font))) = file {
        return Some(font);
    }
    let name = name.replace(' ', "");
    // Of several styles the usual one is meant, which has the shortest name if it has none.
    let rank = |file: &str| {
        let style = file.strip_prefix(&name)?;
        Some(match style {
            "" => 0,
            "regular" => 1,
            other => 1 + other.len(),
        })
    };
    let ranked = files
        .iter()
        .filter_map(|(file, font)| Some((rank(file)?, font)));
    ranked.min_by_key(|(rank, _)| *rank).map(|(_, font)| font)
}

fn list(folder: &Path, files: &mut Vec<(String, Font)>) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    let mut paths: Vec<_> = entries.flatten().map(|entry| entry.path()).collect();
    paths.sort();
    for path in paths {
        if path.is_dir() {
            list(&path, files);
            continue;
        }
        let part = |part: Option<&std::ffi::OsStr>| {
            part.map_or_else(String::new, |p| p.to_string_lossy().to_lowercase())
        };
        let media_type = match part(path.extension()).as_str() {
            "otf" => "application/vnd.ms-opentype",
            "ttf" | "ttc" | "otc" => "application/x-truetype-font",
            "woff" => "font/woff",
            "woff2" => "font/woff2",
            _ => continue,
        };
        let name = part(path.file_stem()).replace([' ', '-', '_'], "");
        files.push((name, Font { path, media_type }));
    }
}

/// Where fonts may be: next to the program, where users can add their own, and in the system.
pub fn folders() -> Vec<PathBuf> {
    let program = std::env::current_exe().unwrap_or_default();
    let own = program.parent().map(|folder| folder.join("fonts"));
    let system = if cfg!(windows) {
        let windows = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
        vec![Path::new(&windows).join("Fonts")]
    } else if cfg!(target_os = "macos") {
        vec!["/System/Library/Fonts".into(), "/Library/Fonts".into()]
    } else {
        vec!["/usr/share/fonts".into(), "/usr/local/share/fonts".into()]
    };
    own.into_iter().chain(system).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SUBTITLE: &str = "[V4+ Styles]\r\n\
        Style: Default,Trebuchet MS,24,&H1\r\n\
        Style: Sign,@TimesNewRoman-Bold,24,&H1\r\n\
        [Events]\r\n\
        Dialogue: 0,0:00:01.00,0:00:02.00,Default,,0,0,0,,{\\fnRubik\\fs20}Hi {\\fn0}there";

    #[test]
    fn styles_and_typesetting_name_fonts() {
        let names = |typesetting| {
            names_in(SUBTITLE, typesetting)
                .into_iter()
                .collect::<Vec<_>>()
        };
        assert_eq!(names(false), ["trebuchet ms", "times new roman bold"]);
        assert_eq!(
            names(true),
            ["trebuchet ms", "times new roman bold", "rubik"]
        );
    }

    #[test]
    fn a_name_from_inside_the_font_file_is_understood() {
        assert_eq!(plain("ArialMT"), "arial");
        assert_eq!(plain("Gill Sans MT"), "gill sans");
    }

    #[test]
    fn the_usual_style_of_a_font_is_taken() {
        let folder = tempfile::tempdir().unwrap();
        let inner = folder.path().join("truetype");
        std::fs::create_dir(&inner).unwrap();
        for name in [
            "Rubik-Black.ttf",
            "Rubik-Regular.ttf",
            "trebucbd.ttf",
            "trebuc.ttf",
            "NotoSansThai-VF.otf",
            "readme.txt",
        ] {
            std::fs::write(inner.join(name), "").unwrap();
        }
        let wanted = ["rubik", "trebuchet ms", "noto sans thai", "readme", "Rubik"];
        let names = wanted.map(plain).into_iter().collect();
        let found = find(&names, &[folder.path().to_owned()]);
        let files: Vec<_> = found
            .iter()
            .map(|font| font.path.file_name().unwrap().to_str().unwrap())
            .collect();
        assert_eq!(
            files,
            ["Rubik-Regular.ttf", "trebuc.ttf", "NotoSansThai-VF.otf"]
        );
        assert_eq!(found[2].media_type, "application/vnd.ms-opentype");
    }
}
