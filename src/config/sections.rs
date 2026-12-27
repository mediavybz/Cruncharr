//! The settings file's sections. Field names are the names used in `cruncharr.yaml`.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// Declares a settings section together with its defaults.
macro_rules! settings {
    ($(#[$meta:meta])* pub struct $name:ident { $($(#[$note:meta])* $field:ident: $type:ty = $default:expr,)+ }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
        #[serde(default)]
        pub struct $name { $($(#[$note])* pub $field: $type,)+ }

        impl Default for $name {
            fn default() -> Self {
                Self { $($field: $default,)+ }
            }
        }
    };
}

/// Every dub and subtitle language offered in Settings.
pub const LANGUAGES: [&str; 26] = [
    "ja-JP", "de-DE", "en-US", "en-IN", "es-419", "es-ES", "pt-BR", "pt-PT", "fr-FR", "it-IT",
    "pl-PL", "id-ID", "ms-MY", "ca-ES", "vi-VN", "tr-TR", "ru-RU", "ar-SA", "hi-IN", "ta-IN",
    "te-IN", "zh-CN", "zh-HK", "zh-TW", "ko-KR", "th-TH",
];

fn all_languages() -> Vec<String> {
    LANGUAGES.map(String::from).to_vec()
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub crunchyroll: Crunchyroll,
    pub download: Download,
    pub history: History,
    pub history_page_properties: PageProperties,
    pub seasons_page_properties: PageProperties,
    pub queue: Queue,
    pub notifications: Notifications,
    pub sonarr: Sonarr,
    pub proxy: Proxy,
    pub flare_solverr: FlareSolverr,
    pub calendar: Calendar,
    pub appearance: Appearance,
    pub add_download: AddDownload,
    pub token_file: String,
    pub log_mode: bool,
    pub remove_finished_download: bool,
    pub tracked_series_release_last_check_utc: Option<DateTime<Utc>>,
}

/// How a page sorts its series. Earlier versions wrote these names in Pascal case.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct PageProperties {
    pub selected_sorting: Sorting,
    pub ascending: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub enum Sorting {
    #[default]
    #[serde(alias = "0")]
    SeriesTitle,
    #[serde(alias = "1")]
    NextAirDate,
    #[serde(alias = "2")]
    HistorySeriesAddDate,
}

settings! {
    pub struct Crunchyroll {
        email: String = "".into(),
        password: String = "".into(),
        use_beta_api: bool = true,
        mark_as_watched: bool = false,
        /// The profile whose languages were last copied into the download defaults.
        last_synced_profile_id: String = "".into(),
        search_fetch_featured_music: bool = false,
        stream_endpoint: StreamEndpoint = Default::default(),
        stream_endpoint_secondary: StreamEndpoint = Default::default(),
    }
}

settings! {
    pub struct StreamEndpoint {
        endpoint: String = "tv/android_tv".into(),
        authorization: String = "".into(),
        user_agent: String = "".into(),
        device_type: String = "".into(),
        device_name: String = "".into(),
        video: bool = true,
        audio: bool = true,
        use_default: bool = true,
    }
}

settings! {
    pub struct Download {
        output_dir: String = "/downloads".into(),
        /// Sort finished downloads into `<series>/Season NN/`, the layout Sonarr and Plex expect.
        organize_into_folders: bool = true,
        temp_dir: String = "/tmp/cruncharr".into(),
        use_temp_folder: bool = false,
        /// Ceiling for the app's memory while the temp folder is in RAM. 0 means automatic, a quarter of the memory available to the app.
        temp_memory_limit_gb: f64 = 0.0,
        filename_template: String = "{SeriesTitle} - S{season:00}E{episode:00} - {EpisodeTitle}".into(),
        filename: String = "${seriesTitle} - S${season}E${episode} [${height}p]".into(),
        filename_whitespace_substitute: String = "".into(),
        video_title: Option<String> = Default::default(),
        include_video_description: bool = false,
        description_lang: String = "en-US".into(),
        leading_numbers: i32 = 2,
        quality: String = "best".into(),
        quality_video: String = "best".into(),
        encoding_preset: Option<String> = Default::default(),
        quality_audio: String = "best".into(),
        dub_languages: Vec<String> = all_languages(),
        default_audio: String = "ja-JP".into(),
        /// Take the default languages from the Crunchyroll profile when the active profile changes.
        sync_defaults_from_profile: bool = true,
        download_description_audio: bool = false,
        download_first_available_dub: bool = false,
        download_multiple_dubs: bool = false,
        dl_video_once: bool = true,
        /// No longer used. A finished download always hands on its slot. Kept so older files and clients still load.
        download_allow_early_start: bool = false,
        keep_dubs_separate: bool = false,
        keep_audio_descriptions_separate: bool = false,
        download_delay_seconds: i32 = 0,
        download_delay_use_dub_based: bool = false,
        cooldown_delay_seconds: i32 = 0,
        hard_sub_lang: String = "none".into(),
        hard_sub_raw_fallback: bool = false,
        kstream: i32 = 0,
        stream_server: i32 = 0,
        subtitle_languages: Vec<String> = all_languages(),
        soft_subs: Vec<String> = all_languages(),
        default_sub: String = "en-US".into(),
        include_signs_subs: bool = false,
        signs_subs_as_forced: bool = false,
        include_cc_subs: bool = false,
        cc_subs_muxing_flag: bool = false,
        subs_download_duplicate: bool = false,
        fix_ccc_subtitles: bool = true,
        timeout: i32 = 15000,
        skip_subs: bool = false,
        cc_tag: String = "CC".into(),
        convert_vtt_to_ass: bool = true,
        cc_subs_font: String = "Trebuchet MS".into(),
        subs_add_scaled_border: String = "DontAdd".into(),
        simultaneous_downloads: i32 = 2,
        simultaneous_processing_jobs: i32 = 2,
        download_methode_new: bool = false,
        download_only_with_all_selected_dubsub: bool = false,
        /// Kilobytes per second, or 0 for no limit.
        download_speed_limit: i32 = 0,
        /// Gives every download the whole limit, instead of all of them together.
        download_speed_limit_per_download: bool = false,
        download_speed_bits: bool = false,
        retry_attempts: i32 = 5,
        retry_delay: i32 = 5,
        retry_delay_seconds: i32 = 5,
        playback_rate_limit_retry_delay_seconds: i32 = 30,
        retry_max_delay_seconds: i32 = 3600,
        download_part_size: i32 = 10,
        no_video: bool = false,
        no_audio: bool = false,
        include_chapters: bool = true,
        skip_muxing: bool = false,
        mux_mp4: bool = false,
        mux_audio_only_to_mp3: bool = false,
        mux_skip_subs: bool = false,
        mux_fonts: bool = false,
        mux_typesetting_fonts: bool = false,
        mux_cover: bool = false,
        mux_default_video: String = "ja-JP".into(),
        mux_default_dub: String = "ja-JP".into(),
        mux_default_sub: String = "en-US".into(),
        mux_default_sub_signs: bool = false,
        mux_default_sub_forced_display: bool = false,
        mux_sync_dubs: bool = false,
        mux_sync_fallback_full_quality: bool = false,
        mux_sync_hwaccel: Option<String> = Default::default(),
        mux_mkvmerge: Vec<String> = Vec::new(),
        mux_ffmpeg: Vec<String> = Vec::new(),
        encode_enabled: bool = false,
        history_enabled: bool = true,
        no_cleanup: bool = false,
        force_override: bool = false,
        replace_existing_files: bool = false,
    }
}

settings! {
    pub struct History {
        enabled: bool = true,
        count_missing: bool = false,
        check_partial_downloads: bool = true,
        include_cr_artists: bool = false,
        remove_missing_episodes: bool = true,
        add_specials: bool = false,
        skip_unmonitored: bool = false,
        count_sonarr: bool = false,
        lang: String = "en-US".into(),
        auto_refresh_interval_minutes: i32 = 0,
        auto_refresh_mode: i32 = 50,
        auto_refresh_add_to_queue: bool = true,
    }
}

settings! {
    pub struct Queue {
        /// Keep the queue across restarts and resume interrupted items.
        persist: bool = true,
        auto_download: bool = false,
        simultaneous_processing_jobs: i32 = 2,
        /// Separate from processing jobs, so muxing can run in parallel while the heavy encodes wait their turn.
        max_simultaneous_transcodes: i32 = 1,
        queue_file_path: String = "/config/queue.json".into(),
        shutdown_when_queue_empty: bool = false,
    }
}

settings! {
    pub struct Notifications {
        webhook_url: Option<String> = Default::default(),
        on_complete: bool = true,
        on_error: bool = true,
        webhook_enabled: bool = false,
        webhook_method: String = "POST".into(),
        webhook_content_type: String = "application/json".into(),
        webhook_headers: BTreeMap<String, String> = Default::default(),
        webhook_body_template: String = "".into(),
        notify_queue_finished: bool = false,
        notify_download_finished: bool = false,
        notify_download_failed: bool = false,
        notify_tracked_series_released: bool = false,
        notify_login_expired: bool = false,
        notify_update_available: bool = false,
        download_finished_play_sound: bool = false,
        download_finished_sound_path: Option<String> = Default::default(),
        download_finished_execute: bool = false,
        download_finished_execute_path: Option<String> = Default::default(),
    }
}

settings! {
    pub struct Sonarr {
        enabled: bool = false,
        host: Option<String> = Default::default(),
        port: i32 = 0,
        api_key: Option<String> = Default::default(),
        use_ssl: bool = false,
        url_base: Option<String> = Default::default(),
        use_sonarr_numbering: bool = false,
        auto_add_series: bool = true,
        search_without_premium: bool = true,
        unmonitor_premium_requests: bool = true,
        quality_profile_id: i32 = 0,
        root_folder_path: String = "".into(),
        download_path: String = "".into(),
    }
}

settings! {
    pub struct Proxy {
        enabled: bool = false,
        all_traffic: bool = true,
        socks: bool = false,
        host: Option<String> = Default::default(),
        port: i32 = 0,
        username: Option<String> = Default::default(),
        password: Option<String> = Default::default(),
    }
}

settings! {
    pub struct FlareSolverr {
        enabled: bool = false,
        host: String = "localhost".into(),
        port: i32 = 0,
        use_ssl: bool = false,
        mitm_enabled: bool = false,
        mitm_host: String = "localhost".into(),
        mitm_port: i32 = 8080,
        mitm_use_ssl: bool = false,
    }
}

settings! {
    pub struct Calendar {
        language: String = "en-us".into(),
        dub_filter: String = "none".into(),
        custom: bool = true,
        hide_dubs: bool = false,
        show_upcoming_episodes: bool = false,
        update_history: bool = false,
        show_history_mark: bool = true,
    }
}

settings! {
    pub struct AddDownload {
        search_add_to_history: bool = true,
        single_episode_instant_add: bool = true,
        default_search_enabled: bool = false,
    }
}

settings! {
    pub struct Appearance {
        theme: String = "System".into(),
        accent_color: Option<String> = Default::default(),
        background_image_path: Option<String> = Default::default(),
        background_image_opacity: f64 = 0.5,
        background_image_blur_radius: f64 = 10.0,
    }
}
