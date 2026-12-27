use std::fs;

use serde_json::json;

use super::*;

fn store(content: &str) -> (tempfile::TempDir, ConfigStore) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cruncharr.yaml");
    fs::write(&path, content).unwrap();
    let store = ConfigStore::open(&path);
    (dir, store)
}

fn save(store: &ConfigStore, request: serde_json::Value) -> Result<Arc<Config>, UpdateError> {
    store.update_from_request(&request, |name| name == "Known preset")
}

fn reopened(store: &ConfigStore) -> Arc<Config> {
    ConfigStore::open(store.path()).get()
}

#[test]
fn an_unreadable_file_is_reported_and_never_overwritten() {
    let broken = "download:\n  output_dir: /media/anime\n  dub_languages: [en-US\n";
    let (_dir, store) = store(broken);
    let error = store.load_error().unwrap().to_owned();
    assert!(error.contains("cruncharr.yaml"));
    assert_eq!(
        describe(&store.get(), store.load_error())["loadError"],
        json!(error)
    );

    let request = json!({"general": {"logMode": true}});
    assert_eq!(
        save(&store, request.clone()),
        Err(UpdateError::NotSaved(error.clone()))
    );
    assert_eq!(store.reset(), Err(UpdateError::NotSaved(error)));
    assert_eq!(fs::read_to_string(store.path()).unwrap(), broken);
}

#[test]
fn the_settings_are_found_where_the_container_says() {
    let dir = tempfile::tempdir().unwrap();
    let path = |variables: &[(&str, &std::path::Path)]| {
        path_from(|name| {
            let mut given = variables.iter();
            let (_, value) = given.find(|(other, _)| *other == name)?;
            Some(value.as_os_str().to_owned())
        })
    };
    let usual = std::path::Path::new("/config/cruncharr.yaml");
    assert_eq!(path(&[]), usual);
    assert_eq!(path(&[("CRUNCHYROLL_CONFIG_PATH", "".as_ref())]), usual);

    let folder = ("CRUNCHYROLL_CONFIG_DIR", dir.path());
    assert_eq!(path(&[folder]), dir.path().join("cruncharr.yaml"));
    std::fs::write(dir.path().join("cruncharr.json"), "{}").unwrap();
    assert_eq!(path(&[folder]), dir.path().join("cruncharr.json"));
    std::fs::write(dir.path().join("cruncharr.yaml"), "").unwrap();
    assert_eq!(path(&[folder]), dir.path().join("cruncharr.yaml"));

    let file = std::path::Path::new("/elsewhere/own.yaml");
    assert_eq!(path(&[folder, ("CRUNCHYROLL_CONFIG_PATH", file)]), file);
}

#[test]
fn a_missing_file_is_a_fresh_install_and_empty_sections_keep_defaults() {
    let dir = tempfile::tempdir().unwrap();
    let fresh = ConfigStore::open(dir.path().join("cruncharr.yaml"));
    assert_eq!(fresh.load_error(), None);
    assert!(
        save(&fresh, json!({"general": {"logMode": true}}))
            .unwrap()
            .log_mode
    );
    assert!(reopened(&fresh).log_mode);

    let (_dir, store) =
        store("download:\nqueue:\nsonarr:\n  host: sonarr.local\nlog_mode: true\nold_setting: 1\n");
    let config = store.get();
    assert_eq!(config.download, Download::default());
    assert_eq!(config.sonarr.host.as_deref(), Some("sonarr.local"));
    assert!(config.log_mode);
}

#[test]
fn saved_settings_survive_a_restart() {
    let (_dir, store) = store("");
    save(&store, json!({
            "sonarr": {"autoAddSeries": false, "qualityProfileId": 9, "rootFolderPath": "/library/anime",
                       "port": "8989", "apiKey": "0123"},
            "historyPageProperties": {"selectedSorting": "NextAirDate", "ascending": true},
            "trackedSeriesReleaseLastCheckUtc": "2026-12-26T16:33:00.1234567Z",
        }))
        .unwrap();
    let config = reopened(&store);
    assert_eq!(config, store.get());
    assert_eq!(config.sonarr.api_key.as_deref(), Some("0123"));
    assert_eq!(config.sonarr.port, 8989);
    assert!(!config.sonarr.auto_add_series);
    assert_eq!(
        config.history_page_properties.selected_sorting,
        Sorting::NextAirDate
    );
    assert!(config.tracked_series_release_last_check_utc.is_some());
}

#[test]
fn unrelated_saves_leave_languages_alone_and_empty_selections_get_one() {
    let (_dir, store) = store("download:\n  dub_languages:\n  - en-US\n  soft_subs:\n  - none\n");
    let config = save(&store, json!({"queue": {"autoDownload": false}})).unwrap();
    assert_eq!(config.download.dub_languages, ["en-US"]);
    assert_eq!(config.download.soft_subs, ["none"]);

    let config = save(
        &store,
        json!({"download": {"dubLanguages": [], "softSubs": []}}),
    )
    .unwrap();
    assert_eq!(config.download.dub_languages, ["ja-JP"]);
    assert_eq!(config.download.soft_subs, ["en-US"]);
}

#[test]
fn a_change_for_now_never_gets_into_the_file() {
    let (_dir, store) = store("download:\n  output_dir: /downloads\n");
    store.change_for_now(|config| config.download.output_dir = "/elsewhere".into());
    let change = |config: &mut Config| {
        config.download.default_audio = "de-DE".into();
        Ok(())
    };
    store.update(change).unwrap();
    assert_eq!(store.get().download.output_dir, "/elsewhere");
    assert_eq!(store.get().download.default_audio, "de-DE");
    assert_eq!(reopened(&store).download.output_dir, "/downloads");
}

#[test]
fn a_refused_or_unsaved_change_applies_nothing() {
    let (dir, store) = store("");
    let before = store.get();
    let request = json!({"queue": {"autoDownload": true, "simultaneousProcessingJobs": 0}});
    assert!(matches!(
        save(&store, request.clone()),
        Err(UpdateError::Invalid(_))
    ));
    assert_eq!(store.get(), before);

    fs::create_dir(dir.path().join("cruncharr.yaml.tmp")).unwrap();
    let request = json!({"queue": {"autoDownload": true}});
    assert!(matches!(
        save(&store, request.clone()),
        Err(UpdateError::NotSaved(_))
    ));
    assert_eq!(store.get(), before);
}

#[test]
fn both_processing_limit_controls_set_the_same_limit() {
    for section in ["download", "queue"] {
        let (_dir, store) = store("");
        save(&store, json!({section: {"simultaneousProcessingJobs": 4}})).unwrap();
        let config = reopened(&store);
        assert_eq!(config.queue.simultaneous_processing_jobs, 4);
        assert_eq!(config.download.simultaneous_processing_jobs, 4);
    }
}

#[test]
fn optional_text_can_be_cleared_but_required_text_cannot() {
    let (_dir, store) = store(
        "sonarr:\n  url_base: /sonarr\nproxy:\n  username: name\n  password: secret\n\
         appearance:\n  background_image_path: /config/old.jpg\ndownload:\n  output_dir: /media\n",
    );
    save(
        &store,
        json!({
            "sonarr": {"urlBase": ""}, "proxy": {"username": "", "password": ""},
            "appearance": {"backgroundImagePath": "", "backgroundImageOpacity": 0},
            "download": {"outputDirectory": "", "muxDefaultDub": ""},
        }),
    )
    .unwrap();
    let config = reopened(&store);
    assert_eq!(config.sonarr.url_base.as_deref(), Some(""));
    assert_eq!(config.proxy.username.as_deref(), Some(""));
    assert_eq!(config.proxy.password.as_deref(), Some(""));
    assert_eq!(config.appearance.background_image_path.as_deref(), Some(""));
    assert_eq!(config.appearance.background_image_opacity, 0.0);
    assert_eq!(config.download.output_dir, "/media");
    assert_eq!(config.download.mux_default_dub, "ja-JP");
}

#[test]
fn secrets_are_hidden_and_kept_when_the_page_sends_the_placeholder() {
    let (_dir, store) = store(
        "crunchyroll:\n  password: cr-secret\n  stream_endpoint:\n    authorization: auth-secret\n\
         sonarr:\n  api_key: sonarr-secret\nproxy:\n  password: proxy-secret\n\
         notifications:\n  webhook_headers:\n    Authorization: hook-secret\n    X-Empty: ''\n",
    );
    let shown = describe(&store.get(), None);
    assert!(!shown.to_string().contains("secret"));
    assert_eq!(shown["sonarr"]["apiKey"], CONFIGURED_SECRET);

    let config = save(
        &store,
        json!({
            "crunchyroll": {"streamEndpoint": {"endpoint": "tv/samsung", "authorization": ""}},
            "sonarr": {"apiKey": CONFIGURED_SECRET}, "proxy": {"password": CONFIGURED_SECRET},
            "notifications": {"webhookHeaders": {"authorization": CONFIGURED_SECRET, "X-New": "n"}},
        }),
    )
    .unwrap();
    assert_eq!(config.crunchyroll.stream_endpoint.endpoint, "tv/samsung");
    assert_eq!(
        config.crunchyroll.stream_endpoint.authorization,
        "auth-secret"
    );
    assert_eq!(config.sonarr.api_key.as_deref(), Some("sonarr-secret"));
    assert_eq!(config.proxy.password.as_deref(), Some("proxy-secret"));
    assert_eq!(
        config.notifications.webhook_headers["authorization"],
        "hook-secret"
    );
    assert_eq!(config.notifications.webhook_headers.len(), 2);
}

#[test]
fn unsafe_paths_and_colours_are_refused() {
    let (_dir, store) = store("");
    let refused = [
        json!({"download": {"outputDirectory": "/media/../etc"}}),
        json!({"queue": {"queueFilePath": "/etc/queue.json"}}),
        json!({"appearance": {"backgroundImagePath": "/etc/passwd.png"}}),
        json!({"general": {"tokenFilePath": "~/token.json"}}),
        // A folder named in the same request does not open that folder.
        json!({"download": {"outputDirectory": "/etc"}, "general": {"tokenFilePath": "/etc/t.json"}}),
    ];
    for request in refused {
        assert!(
            matches!(save(&store, request.clone()), Err(UpdateError::Invalid(_))),
            "{request}"
        );
    }
    let colour = |text: &str| {
        let request = json!({"appearance": {"accentColor": text}});
        save(&store, request.clone())
            .unwrap()
            .appearance
            .accent_color
            .clone()
    };
    assert_eq!(colour("#F47521").as_deref(), Some("#F47521"));
    assert_eq!(colour("red;}body{display:none").as_deref(), Some("#F47521"));
    assert_eq!(colour("").as_deref(), Some(""));
}

#[test]
fn files_without_a_path_go_to_the_usual_place() {
    let (_dir, store) = store("");
    let usual = store.get();
    let request = json!({"general": {"tokenFilePath": ""}, "queue": {"queueFilePath": ""}});
    let config = save(&store, request).unwrap();
    assert_eq!(config.token_file, usual.token_file);
    assert_eq!(config.queue.queue_file_path, usual.queue.queue_file_path);
}

#[test]
fn reset_keeps_the_sign_in_and_the_folders() {
    let (_dir, store) = store(
        "crunchyroll:\n  email: a@example.com\n  password: p\ndownload:\n  output_dir: /media\n  quality_video: 720\nsonarr:\n  enabled: true\n",
    );
    let config = store.reset().unwrap();
    assert_eq!(config.crunchyroll.email, "a@example.com");
    assert_eq!(config.crunchyroll.password, "p");
    assert_eq!(config.download.output_dir, "/media");
    assert_eq!(config.download.quality_video, "best");
    assert!(!config.sonarr.enabled);
}

#[test]
fn container_variables_take_the_place_of_saved_settings() {
    let mut config = Config::default();
    apply_environment(&mut config, |name| match name {
        "SONARR_HOST" => Some("10.0.0.2".into()),
        "SONARR_PORT" => Some("8989".into()),
        "CRUNCHYROLL_OUTPUT_DIR" => Some(String::new()),
        _ => None,
    });
    assert_eq!(config.sonarr.host.as_deref(), Some("10.0.0.2"));
    assert_eq!(config.sonarr.port, 8989);
    assert_eq!(config.download.output_dir, "/downloads");
}

#[test]
fn encoding_needs_a_known_preset_and_a_muxed_video() {
    let (_dir, store) = store("");
    let encode = |preset: &str, skip_muxing: bool| {
        save(
            &store,
            json!({"download": {"encodeEnabled": true, "encodingPreset": preset, "skipMuxing": skip_muxing}}),
        )
    };
    assert!(encode("Unknown", false).is_err());
    assert!(encode("Known preset", true).is_err());
    assert!(
        encode("Known preset", false)
            .unwrap()
            .download
            .encode_enabled
    );
}
