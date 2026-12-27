//! Keeps the app's own files inside the folders it owns.

use std::path::{Component, Path, PathBuf};

use super::Config;

/// Moves the sign-in and queue files next to the settings when they would not survive an update:
/// unset, relative, or inside the container's home folder.
pub fn keep_state_beside_config(config: &mut Config, config_path: &Path) {
    let Some(dir) = config_path.parent() else {
        return;
    };
    let home = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")));
    let is_lost_on_update = |path: &str| {
        !is_rooted(path)
            || home
                .as_ref()
                .is_some_and(|home| Path::new(path).starts_with(home))
    };
    if is_lost_on_update(&config.token_file) {
        config.token_file = dir.join("token.json").to_string_lossy().into_owned();
    }
    if is_lost_on_update(&config.queue.queue_file_path) {
        config.queue.queue_file_path = dir.join("queue.json").to_string_lossy().into_owned();
    }
}

/// Paths typed into Settings must be written out in full, without `..` or `~`.
pub fn checked(path: &str, setting: &str) -> Result<String, String> {
    if path.contains("..") || path.contains('~') {
        return Err(format!("Path traversal not allowed in {setting}"));
    }
    Ok(path.to_owned())
}

/// A path the app reads or writes by itself must stay inside its own folders. A relative path is
/// taken from the settings folder, because the app folder is read-only.
pub fn confined(
    path: &str,
    setting: &str,
    dir: &Path,
    allowed: &[Option<&str>],
) -> Result<String, String> {
    let path = checked(path, setting)?;
    if path.trim().is_empty() {
        return Ok(path);
    }
    let full = if is_rooted(&path) {
        path
    } else {
        dir.join(&path).to_string_lossy().into_owned()
    };
    let dir = dir.to_string_lossy();
    let mut roots = allowed.iter().flatten().copied().chain([dir.as_ref()]);
    if roots.any(|root| is_inside(&full, root)) {
        Ok(full)
    } else {
        Err(format!(
            "{setting} must be inside the config, output or temp directory"
        ))
    }
}

/// `/config` counts as a full path on Windows too, where development builds run.
fn is_rooted(path: &str) -> bool {
    Path::new(path).has_root()
}

fn is_inside(path: &str, root: &str) -> bool {
    if root.trim().is_empty() {
        return false;
    }
    let (path, root) = (resolved(path), resolved(root));
    path != root && path.starts_with(&root)
}

/// The path without `.` and `..`, whether or not it exists.
fn resolved(path: &str) -> PathBuf {
    let mut clean = PathBuf::new();
    for part in Path::new(path).components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                clean.pop();
            }
            part => clean.push(part),
        }
    }
    clean
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn owned_folders_are_recognised() {
        let allowed = |path| {
            confined(
                path,
                "x",
                Path::new("/config"),
                &[Some("/downloads"), None, Some("")],
            )
            .is_ok()
        };
        for path in [
            "/config/background.png",
            "/config/sub/dir/token.json",
            "/downloads/art/bg.jpg",
            "relative/bg.png",
            "",
        ] {
            assert!(allowed(path), "{path}");
        }
        for path in [
            "/etc/passwd.png",
            "/configs/other.png",
            "/config/../etc/hostname.png",
            "/config",
        ] {
            assert!(!allowed(path), "{path}");
        }
        assert!(!is_inside("/config/../etc/hostname.png", "/config"));
    }

    #[test]
    fn state_files_move_beside_the_settings_unless_placed_on_purpose() {
        let mut config = Config {
            token_file: "Cruncharr/token.json".into(),
            ..Config::default()
        };
        config.queue.queue_file_path = "/state/queue.json".into();
        keep_state_beside_config(&mut config, Path::new("/config/cruncharr.yaml"));
        assert_eq!(
            Path::new(&config.token_file),
            Path::new("/config/token.json")
        );
        assert_eq!(config.queue.queue_file_path, "/state/queue.json");
    }
}
