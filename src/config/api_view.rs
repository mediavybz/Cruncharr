//! The settings as the web page sees them: camelCase names, secrets hidden, and the few places
//! where a page name differs from the name in the file.

use std::collections::BTreeMap;
use std::path::Path;

use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{json, Map, Value};

use super::text::Node;
use super::{paths, Config, StreamEndpoint};

/// Shown in place of a saved secret. Sent back unchanged, it means "keep the saved one".
pub const CONFIGURED_SECRET: &str = "[configured]";

/// Page names that are not simply the camelCase form of the name in the file.
const RENAMED: [(&str, &str); 13] = [
    ("output_dir", "outputDirectory"),
    ("temp_dir", "tempDirectory"),
    (
        "download_only_with_all_selected_dubsub",
        "downloadOnlyWithAllSelectedDubSub",
    ),
    ("download_speed_bits", "downloadSpeedInBits"),
    ("download_part_size", "partSize"),
    ("mux_skip_subs", "skipSubMux"),
    ("mux_default_video", "defaultVideo"),
    ("mux_sync_dubs", "syncTiming"),
    (
        "mux_sync_fallback_full_quality",
        "syncTimingFullQualityFallback",
    ),
    ("mux_sync_hwaccel", "syncHwAccel"),
    ("mux_mkvmerge", "mkvmergeOptions"),
    ("mux_ffmpeg", "ffmpegOptions"),
    ("persist", "persistQueue"),
];

/// Settings the page neither shows nor changes.
const HIDDEN: [&str; 10] = [
    "crunchyroll.password",
    "crunchyroll.last_synced_profile_id",
    "download.quality",
    "download.subtitle_languages",
    "download.retry_delay_seconds",
    "download.history_enabled",
    "download.no_cleanup",
    "download.force_override",
    "notifications.on_complete",
    "notifications.on_error",
];

/// Text settings that may be cleared. Empty text for any other setting leaves it as it was.
const CLEARABLE: [&str; 19] = [
    "download.filename_template",
    "download.filename_whitespace_substitute",
    "download.video_title",
    "download.mux_sync_hwaccel",
    "download.encoding_preset",
    "notifications.webhook_url",
    "notifications.webhook_body_template",
    "notifications.download_finished_sound_path",
    "notifications.download_finished_execute_path",
    "sonarr.host",
    "sonarr.api_key",
    "sonarr.url_base",
    "sonarr.root_folder_path",
    "sonarr.download_path",
    "proxy.host",
    "proxy.username",
    "proxy.password",
    "appearance.accent_color",
    "appearance.background_image_path",
];

pub fn page_name(file_name: &str) -> String {
    if let Some((_, page)) = RENAMED.iter().find(|(file, _)| *file == file_name) {
        return (*page).to_owned();
    }
    let mut words = file_name.split('_');
    let mut name = words.next().unwrap_or_default().to_owned();
    for word in words {
        let (first, rest) = word.split_at(1.min(word.len()));
        name.push_str(&first.to_ascii_uppercase());
        name.push_str(rest);
    }
    name
}

fn is_hidden(section: &str, field: &str) -> bool {
    HIDDEN.contains(&format!("{section}.{field}").as_str())
}

fn section_map(section: &impl Serialize) -> Map<String, Value> {
    match serde_json::to_value(section) {
        Ok(Value::Object(map)) => map,
        _ => Map::new(),
    }
}

fn secret(value: Option<&String>) -> Value {
    match value {
        Some(text) if !text.is_empty() => CONFIGURED_SECRET.into(),
        _ => Value::Null,
    }
}

/// The settings page's view of the configuration, without any password, key or token.
pub fn describe(config: &Config, load_error: Option<&str>) -> Value {
    let show = |name: &str, section: Map<String, Value>| {
        let fields = section
            .into_iter()
            .filter(|(field, _)| !is_hidden(name, field));
        Value::Object(
            fields
                .map(|(field, value)| {
                    let value = if value.is_null() { "".into() } else { value };
                    (page_name(&field), value)
                })
                .collect(),
        )
    };

    let mut crunchyroll = show("crunchyroll", section_map(&config.crunchyroll));
    crunchyroll["streamEndpoint"] = describe_endpoint(&config.crunchyroll.stream_endpoint);
    crunchyroll["streamEndpointSecondary"] =
        describe_endpoint(&config.crunchyroll.stream_endpoint_secondary);
    crunchyroll["defaultStreamEndpoint"] = json!({
        "endpoint": "tv/android_tv",
        "authorization": "",
        "userAgent": "ANDROIDTV/3.75.0_22365 Android/16",
        "deviceType": "Android TV",
        "deviceName": "Android TV",
        "video": true,
        "audio": true,
    });
    crunchyroll["defaultStreamEndpointSecondary"] = json!({
        "endpoint": "android/phone",
        "authorization": "",
        "userAgent": "Crunchyroll/3.110.0 Android/16 okhttp/4.12.0",
        "deviceType": "OnePlus CPH2449",
        "deviceName": "CPH2449",
        "video": true,
        "audio": true,
    });

    let mut notifications = show("notifications", section_map(&config.notifications));
    let headers = config
        .notifications
        .webhook_headers
        .iter()
        .map(|(name, value)| {
            let shown = if value.is_empty() {
                ""
            } else {
                CONFIGURED_SECRET
            };
            (name.clone(), shown.into())
        });
    notifications["webhookHeaders"] = Value::Object(headers.collect());

    let mut sonarr = show("sonarr", section_map(&config.sonarr));
    sonarr["host"] = config.sonarr.host.as_deref().unwrap_or("localhost").into();
    sonarr["apiKey"] = secret(config.sonarr.api_key.as_ref());
    let mut proxy = show("proxy", section_map(&config.proxy));
    proxy["password"] = secret(config.proxy.password.as_ref());

    let page = |properties: &super::PageProperties| {
        json!({
            "selectedSorting": properties.selected_sorting,
            "ascending": properties.ascending,
        })
    };
    without_nulls(json!({
        "crunchyroll": crunchyroll,
        "download": show("download", section_map(&config.download)),
        "queue": show("queue", section_map(&config.queue)),
        "history": show("history", section_map(&config.history)),
        "historyPageProperties": page(&config.history_page_properties),
        "seasonsPageProperties": page(&config.seasons_page_properties),
        "trackedSeriesReleaseLastCheckUtc": config.tracked_series_release_last_check_utc,
        "notifications": notifications,
        "sonarr": sonarr,
        "proxy": proxy,
        "flareSolverr": show("flare_solverr", section_map(&config.flare_solverr)),
        "calendar": show("calendar", section_map(&config.calendar)),
        "addDownload": show("add_download", section_map(&config.add_download)),
        "appearance": show("appearance", section_map(&config.appearance)),
        "general": {
            "logMode": config.log_mode,
            "removeFinishedDownload": config.remove_finished_download,
            "tokenFilePath": config.token_file,
        },
        "loadError": load_error,
    }))
}

/// The page reads these two with either spelling. Pascal case is what it has always been sent.
fn describe_endpoint(endpoint: &StreamEndpoint) -> Value {
    json!({
        "Endpoint": endpoint.endpoint,
        "Authorization": "",
        "UserAgent": endpoint.user_agent,
        "DeviceType": endpoint.device_type,
        "DeviceName": endpoint.device_name,
        "Video": endpoint.video,
        "Audio": endpoint.audio,
        "UseDefault": endpoint.use_default,
    })
}

fn without_nulls(value: Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.into_iter()
                .filter(|(_, value)| !value.is_null())
                .map(|(name, value)| (name, without_nulls(value)))
                .collect(),
        ),
        other => other,
    }
}

/// A property of a request, whatever the case of its name.
fn property<'a>(request: &'a Value, name: &str) -> Option<&'a Value> {
    let entries = request.as_object()?;
    let found = entries
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name));
    found
        .map(|(_, value)| value)
        .filter(|value| !value.is_null())
}

/// The requested values of one section, by their names in the file. Empty text only counts for
/// settings that may be cleared.
fn requested(section: &str, fields: &Map<String, Value>, request: &Value) -> Map<String, Value> {
    let mut changes = Map::new();
    for field in fields.keys().filter(|field| !is_hidden(section, field)) {
        let Some(value) = property(request, &page_name(field)) else {
            continue;
        };
        let clears = value.as_str() == Some("");
        if !clears || CLEARABLE.contains(&format!("{section}.{field}").as_str()) {
            changes.insert(field.clone(), value.clone());
        }
    }
    changes
}

/// Lays the requested values over a section.
fn merge<T: Serialize + DeserializeOwned>(
    target: &mut T,
    changes: Map<String, Value>,
) -> Result<(), String> {
    let mut fields = section_map(target);
    fields.extend(changes);
    *target = read_section(Value::Object(fields))?;
    Ok(())
}

fn read_section<T: DeserializeOwned>(fields: Value) -> Result<T, String> {
    T::deserialize(Node::from(&fields)).map_err(|e| format!("Invalid setting: {e}"))
}

/// Applies a settings request. Sections and settings it does not mention stay as they are.
pub fn apply(config: &mut Config, request: &Value, dir: &Path) -> Result<(), String> {
    if !request.is_object() {
        return Err("Request body is required".into());
    }
    // Folders changed in this same request do not widen where the app's own files may go.
    let before = config.clone();
    let environment =
        ["CRUNCHYROLL_OUTPUT_DIR", "CRUNCHYROLL_TEMP_DIR"].map(|n| std::env::var(n).ok());
    let folders = [
        Some(before.download.output_dir.as_str()),
        Some(before.download.temp_dir.as_str()),
        environment[0].as_deref(),
        environment[1].as_deref(),
    ];
    let own_file = |path: &str, setting: &str, saved: &str| {
        if path == saved {
            Ok(path.to_owned())
        } else {
            paths::confined(path, setting, dir, &folders)
        }
    };

    if let Some(request) = property(request, "crunchyroll") {
        let mut changes = requested("crunchyroll", &section_map(&config.crunchyroll), request);
        changes.shift_remove("stream_endpoint");
        changes.shift_remove("stream_endpoint_secondary");
        merge(&mut config.crunchyroll, changes)?;
        if let Some(endpoint) = property(request, "streamEndpoint") {
            replace_endpoint(&mut config.crunchyroll.stream_endpoint, endpoint)?;
        }
        if let Some(endpoint) = property(request, "streamEndpointSecondary") {
            replace_endpoint(&mut config.crunchyroll.stream_endpoint_secondary, endpoint)?;
        }
    }

    if let Some(request) = property(request, "download") {
        let changes = requested("download", &section_map(&config.download), request);
        let jobs_changed = changes.contains_key("simultaneous_processing_jobs");
        merge(&mut config.download, changes)?;
        let download = &mut config.download;
        paths::checked(&download.output_dir, "OutputDirectory")?;
        paths::checked(&download.temp_dir, "TempDirectory")?;
        // An empty selection would download nothing at all.
        if download.dub_languages.is_empty() {
            download.dub_languages = vec!["ja-JP".into()];
        }
        if download.soft_subs.is_empty() {
            download.soft_subs = vec!["en-US".into()];
        }
        if jobs_changed {
            config.queue.simultaneous_processing_jobs = download.simultaneous_processing_jobs;
        }
    }

    if let Some(request) = property(request, "queue") {
        let changes = requested("queue", &section_map(&config.queue), request);
        merge(&mut config.queue, changes)?;
        config.download.simultaneous_processing_jobs = config.queue.simultaneous_processing_jobs;
        config.queue.queue_file_path = own_file(
            &config.queue.queue_file_path,
            "QueueFilePath",
            &before.queue.queue_file_path,
        )?;
    }

    if let Some(request) = property(request, "history") {
        let changes = requested("history", &section_map(&config.history), request);
        merge(&mut config.history, changes)?;
    }
    if let Some(time) = property(request, "trackedSeriesReleaseLastCheckUtc") {
        config.tracked_series_release_last_check_utc = read_section(time.clone())?;
    }
    if let Some(page) = property(request, "historyPageProperties") {
        config.history_page_properties = read_page(page)?;
    }
    if let Some(page) = property(request, "seasonsPageProperties") {
        config.seasons_page_properties = read_page(page)?;
    }

    if let Some(request) = property(request, "notifications") {
        let mut changes = requested(
            "notifications",
            &section_map(&config.notifications),
            request,
        );
        let headers = changes.shift_remove("webhook_headers");
        merge(&mut config.notifications, changes)?;
        let notifications = &mut config.notifications;
        if let Some(headers) = headers {
            notifications.webhook_headers =
                merged_headers(&notifications.webhook_headers, read_section(headers)?);
        }
        let paths = [
            (
                &notifications.download_finished_sound_path,
                "DownloadFinishedSoundPath",
            ),
            (
                &notifications.download_finished_execute_path,
                "DownloadFinishedExecutePath",
            ),
        ];
        for (path, setting) in paths {
            paths::checked(path.as_deref().unwrap_or_default(), setting)?;
        }
    }

    if let Some(request) = property(request, "sonarr") {
        let mut changes = requested("sonarr", &section_map(&config.sonarr), request);
        keep_saved_secret(&mut changes, "api_key");
        merge(&mut config.sonarr, changes)?;
        config.sonarr.quality_profile_id = config.sonarr.quality_profile_id.max(0);
    }
    if let Some(request) = property(request, "proxy") {
        let mut changes = requested("proxy", &section_map(&config.proxy), request);
        keep_saved_secret(&mut changes, "password");
        merge(&mut config.proxy, changes)?;
    }
    if let Some(request) = property(request, "flareSolverr") {
        let changes = requested(
            "flare_solverr",
            &section_map(&config.flare_solverr),
            request,
        );
        merge(&mut config.flare_solverr, changes)?;
    }
    if let Some(request) = property(request, "calendar") {
        let changes = requested("calendar", &section_map(&config.calendar), request);
        merge(&mut config.calendar, changes)?;
    }
    if let Some(request) = property(request, "addDownload") {
        let changes = requested("add_download", &section_map(&config.add_download), request);
        merge(&mut config.add_download, changes)?;
    }

    if let Some(request) = property(request, "appearance") {
        let mut changes = requested("appearance", &section_map(&config.appearance), request);
        // The page puts this into a style sheet, so anything but a plain colour is ignored.
        let colour = changes.shift_remove("accent_color");
        merge(&mut config.appearance, changes)?;
        let colour = colour.as_ref().and_then(Value::as_str).map(str::trim);
        if let Some(colour) = colour.filter(|colour| is_hex_colour(colour)) {
            config.appearance.accent_color = Some(colour.to_owned());
        }
        if let Some(path) = &config.appearance.background_image_path {
            let saved = before
                .appearance
                .background_image_path
                .as_deref()
                .unwrap_or_default();
            config.appearance.background_image_path =
                Some(own_file(path, "BackgroundImagePath", saved)?);
        }
    }

    if let Some(request) = property(request, "general") {
        if let Some(enabled) = property(request, "logMode") {
            config.log_mode = read_section(enabled.clone())?;
        }
        if let Some(enabled) = property(request, "removeFinishedDownload") {
            config.remove_finished_download = read_section(enabled.clone())?;
        }
        if let Some(path) = property(request, "tokenFilePath").and_then(Value::as_str) {
            config.token_file = own_file(path, "TokenFilePath", &before.token_file)?;
        }
    }
    Ok(())
}

fn replace_endpoint(saved: &mut StreamEndpoint, request: &Value) -> Result<(), String> {
    let mut fields = Map::new();
    for name in section_map(saved).keys() {
        if let Some(value) = property(request, &page_name(name)) {
            fields.insert(name.clone(), value.clone());
        }
    }
    let mut endpoint: StreamEndpoint = read_section(Value::Object(fields))?;
    // The page is never shown the saved authorization, so an empty one means "unchanged".
    if endpoint.authorization.is_empty() {
        endpoint.authorization = std::mem::take(&mut saved.authorization);
    }
    *saved = endpoint;
    Ok(())
}

fn read_page(request: &Value) -> Result<super::PageProperties, String> {
    let mut fields = Map::new();
    for name in ["SelectedSorting", "Ascending"] {
        if let Some(value) = property(request, name) {
            fields.insert(name.into(), value.clone());
        }
    }
    read_section(Value::Object(fields))
}

fn keep_saved_secret(changes: &mut Map<String, Value>, field: &str) {
    if changes.get(field).and_then(Value::as_str) == Some(CONFIGURED_SECRET) {
        changes.shift_remove(field);
    }
}

fn merged_headers(
    saved: &BTreeMap<String, String>,
    mut requested: BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    for (name, value) in &mut requested {
        if value == CONFIGURED_SECRET {
            let known = saved
                .iter()
                .find(|(saved_name, _)| saved_name.eq_ignore_ascii_case(name));
            if let Some((_, saved_value)) = known {
                value.clone_from(saved_value);
            }
        }
    }
    requested
}

fn is_hex_colour(text: &str) -> bool {
    text.is_empty()
        || text.strip_prefix('#').is_some_and(|digits| {
            (3..=8).contains(&digits.len()) && digits.chars().all(|c| c.is_ascii_hexdigit())
        })
}
