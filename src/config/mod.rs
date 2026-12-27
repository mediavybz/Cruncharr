//! Loads, checks and saves `cruncharr.yaml`.

mod api_view;
mod edit;
mod paths;
mod sections;
mod text;

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use serde::Deserialize;
use tokio::sync::watch;

pub use api_view::{describe, CONFIGURED_SECRET};
pub use edit::{change_setting, read_setting};
pub use sections::*;
pub(crate) use text::Node;

use crate::files;

/// Where the settings live: `CRUNCHYROLL_CONFIG_PATH`, or `cruncharr.yaml` in the folder
/// `CRUNCHYROLL_CONFIG_DIR`, which is `/config` if it is not set.
pub fn default_path() -> PathBuf {
    path_from(|name| std::env::var_os(name))
}

fn path_from(variable: impl Fn(&str) -> Option<OsString>) -> PathBuf {
    let given = |name: &str| variable(name).filter(|path| !path.is_empty());
    if let Some(path) = given("CRUNCHYROLL_CONFIG_PATH") {
        return path.into();
    }
    let folder = PathBuf::from(given("CRUNCHYROLL_CONFIG_DIR").unwrap_or("/config".into()));
    // The C# app also took these names.
    let others = ["cruncharr.yml", "cruncharr.json"].map(|name| folder.join(name));
    let usual = folder.join("cruncharr.yaml");
    match others.into_iter().find(|other| other.is_file()) {
        Some(other) if !usual.is_file() => other,
        _ => usual,
    }
}

/// The settings in use and the file behind them. Readers take a snapshot, so a save never
/// changes settings halfway through an operation.
pub struct ConfigStore {
    path: PathBuf,
    current: watch::Sender<Arc<Config>>,
    saving: Mutex<()>,
    /// False once the settings hold something that must not get into the file.
    saves: AtomicBool,
    load_error: Option<String>,
}

#[derive(Debug, PartialEq)]
pub enum UpdateError {
    /// The request holds a value that cannot be used.
    Invalid(String),
    /// The settings file could not be written.
    NotSaved(String),
}

impl ConfigStore {
    /// Opens the settings file. If an existing file cannot be read, the app still starts with
    /// defaults but refuses to save, so the user's real settings are never replaced.
    pub fn open(path: impl Into<PathBuf>) -> Self {
        let path = std::path::absolute(path.into()).unwrap_or_default();
        let (config, load_error) = match open(&path) {
            Ok(config) => (config, None),
            Err(error) => (completed(Config::default(), &path), Some(error)),
        };
        Self {
            path,
            current: watch::Sender::new(Arc::new(config)),
            saving: Mutex::new(()),
            saves: true.into(),
            load_error,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The folder that also holds the history, queue and sign-in files.
    pub fn dir(&self) -> &Path {
        self.path.parent().unwrap_or(Path::new("."))
    }

    pub fn get(&self) -> Arc<Config> {
        self.current.borrow().clone()
    }

    /// Wakes the receiver after every saved change.
    pub fn subscribe(&self) -> watch::Receiver<Arc<Config>> {
        self.current.subscribe()
    }

    pub fn load_error(&self) -> Option<&str> {
        self.load_error.as_deref()
    }

    /// Changes the settings and saves them. The running settings stay as they were if any part
    /// of the change is refused or the file cannot be written.
    pub fn update(
        &self,
        change: impl FnOnce(&mut Config) -> Result<(), String>,
    ) -> Result<Arc<Config>, UpdateError> {
        let _saving = self.saving.lock().unwrap();
        let mut candidate = (*self.get()).clone();
        change(&mut candidate).map_err(UpdateError::Invalid)?;
        self.save(&candidate).map_err(UpdateError::NotSaved)?;
        let saved = Arc::new(candidate);
        self.current.send_replace(saved.clone());
        Ok(saved)
    }

    /// Changes the settings until the program ends. Later changes are not saved either, because
    /// this one would get into the file with them.
    pub fn change_for_now(&self, change: impl FnOnce(&mut Config)) {
        self.saves.store(false, Ordering::Relaxed);
        self.current
            .send_modify(|config| change(Arc::make_mut(config)));
    }

    /// Applies a settings request from the API.
    pub fn update_from_request(
        &self,
        request: &serde_json::Value,
        is_preset: impl Fn(&str) -> bool,
    ) -> Result<Arc<Config>, UpdateError> {
        self.update(|config| {
            api_view::apply(config, request, self.dir())?;
            paths::keep_state_beside_config(config, &self.path);
            let preset = config
                .download
                .encoding_preset
                .as_deref()
                .unwrap_or_default();
            if config.download.encode_enabled && !is_preset(preset) {
                return Err("Choose an existing encoding preset before enabling encoding.".into());
            }
            validate(config)
        })
    }

    /// Restores the defaults but keeps the sign-in, the stream endpoints and the folders.
    pub fn reset(&self) -> Result<Arc<Config>, UpdateError> {
        self.update(|config| {
            let old = std::mem::take(config);
            config.crunchyroll.email = old.crunchyroll.email;
            config.crunchyroll.password = old.crunchyroll.password;
            config.crunchyroll.stream_endpoint = old.crunchyroll.stream_endpoint;
            config.crunchyroll.stream_endpoint_secondary =
                old.crunchyroll.stream_endpoint_secondary;
            config.token_file = old.token_file;
            config.queue.queue_file_path = old.queue.queue_file_path;
            config.download.output_dir = old.download.output_dir;
            config.download.temp_dir = old.download.temp_dir;
            Ok(())
        })
    }

    fn save(&self, config: &Config) -> Result<(), String> {
        if let Some(error) = &self.load_error {
            return Err(error.clone());
        }
        if !self.saves.load(Ordering::Relaxed) {
            return Ok(());
        }
        files::write_private(&self.path, config.to_yaml()?.as_bytes()).map_err(|e| {
            format!(
                "Failed to save configuration to {}: {e}",
                self.path.display()
            )
        })
    }
}

impl Config {
    /// In the form of the settings file.
    pub fn to_yaml(&self) -> Result<String, String> {
        let tree = serde_json::to_value(self).map_err(|error| error.to_string())?;
        Ok(text::to_yaml(&tree))
    }
}

fn open(path: &Path) -> Result<Config, String> {
    load(path).map(|config| completed(config, path))
}

/// Adds what the container was started with and settles where the app's own files go.
fn completed(mut config: Config, path: &Path) -> Config {
    apply_environment(&mut config, |name| std::env::var(name).ok());
    paths::keep_state_beside_config(&mut config, path);
    config
}

fn load(path: &Path) -> Result<Config, String> {
    let read = || -> Result<Config, String> {
        let source = match std::fs::read_to_string(path) {
            Ok(source) => source,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Config::default()),
            Err(e) => return Err(e.to_string()),
        };
        let tree = Node::parse_yaml(source.trim_start_matches('\u{feff}'))?;
        Config::deserialize(tree).map_err(|e| e.to_string())
    };
    read().map_err(|reason| {
        format!(
            "Could not load the configuration file {}: {reason}. Settings will not be saved, so \
             the file is not overwritten. Fix the file, or move it aside to start over, then \
             restart Cruncharr.",
            path.display()
        )
    })
}

/// Settings given to the container take the place of the saved ones.
fn apply_environment(config: &mut Config, variable: impl Fn(&str) -> Option<String>) {
    let given = |name: &str| variable(name).filter(|value| !value.is_empty());
    if let Some(email) = given("CRUNCHYROLL_EMAIL") {
        config.crunchyroll.email = email;
    }
    if let Some(password) = given("CRUNCHYROLL_PASSWORD") {
        config.crunchyroll.password = password;
    }
    if let Some(folder) = given("CRUNCHYROLL_OUTPUT_DIR") {
        config.download.output_dir = folder;
    }
    if let Some(folder) = given("CRUNCHYROLL_TEMP_DIR") {
        config.download.temp_dir = folder;
    }
    if let Some(host) = given("SONARR_HOST") {
        config.sonarr.host = Some(host);
    }
    if let Some(port) = given("SONARR_PORT").and_then(|port| port.trim().parse().ok()) {
        config.sonarr.port = port;
    }
    if let Some(key) = given("SONARR_API_KEY") {
        config.sonarr.api_key = Some(key);
    }
}

fn validate(config: &Config) -> Result<(), String> {
    let range = |value: f64, min: f64, max: f64, name: &str| {
        if value.is_finite() && (min..=max).contains(&value) {
            Ok(())
        } else {
            Err(format!("{name} must be between {min} and {max}."))
        }
    };
    let (download, queue) = (&config.download, &config.queue);
    range(
        download.simultaneous_downloads.into(),
        1.0,
        32.0,
        "Simultaneous downloads",
    )?;
    range(
        queue.simultaneous_processing_jobs.into(),
        1.0,
        32.0,
        "Processing jobs",
    )?;
    range(
        queue.max_simultaneous_transcodes.into(),
        1.0,
        32.0,
        "Simultaneous transcodes",
    )?;
    range(
        download.download_part_size.into(),
        1.0,
        1000.0,
        "Download threads",
    )?;
    range(download.retry_attempts.into(), 0.0, 100.0, "Retry attempts")?;
    range(
        download.download_speed_limit.into(),
        0.0,
        i32::MAX.into(),
        "Speed limit",
    )?;
    range(download.temp_memory_limit_gb, 0.0, 1024.0, "RAM limit")?;
    let history = &config.history;
    range(
        history.auto_refresh_interval_minutes.into(),
        0.0,
        1440.0,
        "History refresh interval",
    )?;
    if !matches!(history.auto_refresh_mode, 0 | 1 | 50) {
        return Err("Invalid history refresh mode.".into());
    }
    range(
        config.appearance.background_image_opacity,
        0.0,
        1.0,
        "Background opacity",
    )?;
    range(
        config.appearance.background_image_blur_radius,
        0.0,
        100.0,
        "Background blur",
    )?;

    let reachable = |host: Option<&str>, port: i32| {
        host.is_some_and(|host| !host.trim().is_empty()) && (1..=65535).contains(&port)
    };
    if config.proxy.enabled && !reachable(config.proxy.host.as_deref(), config.proxy.port) {
        return Err("An enabled proxy needs a host and port (1–65535).".into());
    }
    let solver = &config.flare_solverr;
    if solver.enabled && !reachable(Some(&solver.host), solver.port) {
        return Err("FlareSolverr needs a host and port (1–65535).".into());
    }
    if download.encode_enabled && (download.skip_muxing || download.no_video) {
        return Err("Video encoding requires video downloads and muxing to be enabled.".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests;
