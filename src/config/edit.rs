//! Reads and changes single settings by name, for the command line.

use std::path::Path;

use serde::Deserialize;
use serde_json::Value;

use super::text::Node;
use super::{api_view, completed, load, validate, Config};
use crate::files;

/// The value in use, which may come from the environment. A name such as
/// `download.output_dir` may be spelled as in the file or as in the API.
pub fn read_setting(path: &Path, name: &str) -> Result<String, String> {
    let config = completed(load(path)?, path);
    let mut settings = tree(&config)?;
    let value = find(&mut settings, name)?;
    let as_text = |value: &Value| match value {
        Value::String(text) => text.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    };
    Ok(match value {
        Value::Array(items) => items.iter().map(as_text).collect::<Vec<_>>().join(","),
        Value::Object(_) => super::text::to_yaml(value).trim_end().to_owned(),
        single => as_text(single),
    })
}

/// Changes the file only. What comes from the environment is not written into it.
pub fn change_setting(path: &Path, name: &str, value: &str) -> Result<(), String> {
    let mut settings = tree(&load(path)?)?;
    let setting = find(&mut settings, name)?;
    *setting = match setting {
        Value::Object(_) => {
            return Err(format!(
                "'{name}' is a group of settings. Set one of them, such as {name}.<name>."
            ))
        }
        Value::Array(_) => {
            let items = value.split(',').map(str::trim);
            items.filter(|item| !item.is_empty()).collect()
        }
        Value::Null if value.is_empty() => Value::Null,
        _ => value.into(),
    };
    let config = Config::deserialize(Node::from(&settings))
        .map_err(|error| format!("'{value}' cannot be used for '{name}': {error}"))?;
    validate(&config)?;
    files::write_private(path, config.to_yaml()?.as_bytes())
        .map_err(|error| format!("{} cannot be written: {error}", path.display()))
}

fn tree(config: &Config) -> Result<Value, String> {
    serde_json::to_value(config).map_err(|error| error.to_string())
}

fn find<'a>(settings: &'a mut Value, name: &str) -> Result<&'a mut Value, String> {
    let plain = |name: &str| name.trim().replace('_', "").to_lowercase();
    let mut found = settings;
    for part in name.split('.').map(plain) {
        let entries = found.as_object_mut().into_iter().flatten();
        let mut matching = entries.filter(|(file_name, _)| {
            plain(file_name) == part || plain(&api_view::page_name(file_name)) == part
        });
        let entry = matching.next();
        found = entry.ok_or_else(|| format!("Unknown setting '{name}'."))?.1;
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_are_changed_by_either_name() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cruncharr.yaml");
        for (name, value) in [
            ("LogMode", "true"),
            ("download.output_dir", "/media/anime"),
            ("Download.OutputDirectory", "/media/other"),
            ("queue.simultaneous_processing_jobs", "3"),
            ("Download.DubLanguages", "ja-JP,en-US"),
            ("sonarr.host", "tower"),
            ("crunchyroll.password", "0123"),
        ] {
            change_setting(&path, name, value).unwrap();
            assert_eq!(read_setting(&path, name).unwrap(), value);
        }
        let config = load(&path).unwrap();
        assert!(config.log_mode);
        assert_eq!(config.download.output_dir, "/media/other");
        assert_eq!(config.queue.simultaneous_processing_jobs, 3);
        assert_eq!(config.download.dub_languages, ["ja-JP", "en-US"]);
        change_setting(
            &path,
            "tracked_series_release_last_check_utc",
            "2026-10-01T12:00:00Z",
        )
        .unwrap();
        let checked = load(&path).unwrap().tracked_series_release_last_check_utc;
        assert_eq!(checked.unwrap().to_rfc3339(), "2026-10-01T12:00:00+00:00");
    }

    #[test]
    fn wrong_names_and_values_change_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cruncharr.yaml");
        std::fs::write(&path, "log_mode: false\n").unwrap();
        for (name, value, reason) in [
            ("NoSuchSetting", "1", "Unknown setting"),
            ("download.no_such_setting", "1", "Unknown setting"),
            ("LogMode.Extra", "1", "Unknown setting"),
            ("", "1", "Unknown setting"),
            ("LogMode", "maybe", "expected a boolean"),
            (
                "queue.simultaneous_processing_jobs",
                "three",
                "expected i32",
            ),
            (
                "queue.simultaneous_processing_jobs",
                "99",
                "must be between",
            ),
            ("download", "x", "group of settings"),
        ] {
            let error = change_setting(&path, name, value).unwrap_err();
            assert!(error.contains(reason), "{name}: {error}");
        }
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "log_mode: false\n");

        std::fs::write(&path, "download: [").unwrap();
        assert!(change_setting(&path, "LogMode", "true").is_err());
        assert!(read_setting(&path, "LogMode").is_err());
    }
}
