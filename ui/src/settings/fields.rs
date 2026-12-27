//! What each tab of the settings shows.

use crate::languages::CALENDAR_LANGUAGES;
use crate::theme::DEFAULT_ACCENT;

#[derive(PartialEq)]
pub struct Section {
    pub title: &'static str,
    pub detail: &'static str,
    pub rows: &'static [Row],
}

#[derive(PartialEq)]
pub struct Row {
    pub label: &'static str,
    pub detail: &'static str,
    pub field: Field,
}

type Choices = &'static [(&'static str, &'static str)];

/// How a setting is changed. The first text is the name of the setting.
#[derive(Clone, Copy, PartialEq)]
pub enum Field {
    Switch(&'static str),
    /// Shows the opposite of the setting.
    Inverse(&'static str),
    /// Name and what an empty field says.
    Text(&'static str, &'static str),
    Password(&'static str),
    Lines(&'static str),
    Number(&'static str, Range),
    /// Name and the colour if none is chosen.
    Color(&'static str, &'static str),
    Choice(&'static str, Choices),
    /// Name, and a choice for "no language" if there is one.
    Language(&'static str, Choices),
    Languages(&'static str),
    /// Name and an example.
    List(&'static str, &'static str),
    Special(Special),
}

#[derive(Clone, Copy, PartialEq)]
pub struct Range {
    pub least: f64,
    pub most: Option<f64>,
    pub step: Option<&'static str>,
}

/// Rows that are more than one setting.
#[derive(Clone, Copy, PartialEq)]
pub enum Special {
    KeepsQueue,
    AdaptiveLanguage,
    ForgetLanguages,
    EncodingPreset,
    ManagePresets,
    WebhookHeaders,
    TestWebhook,
}

impl Field {
    /// The setting that "Reset tab" puts back.
    pub fn path(self) -> Option<&'static str> {
        match self {
            Self::Switch(path)
            | Self::Inverse(path)
            | Self::Text(path, _)
            | Self::Password(path)
            | Self::Lines(path)
            | Self::Number(path, _)
            | Self::Color(path, _)
            | Self::Choice(path, _)
            | Self::Language(path, _)
            | Self::Languages(path)
            | Self::List(path, _) => Some(path),
            Self::Special(Special::EncodingPreset) => Some("download.encodingPreset"),
            Self::Special(Special::WebhookHeaders) => Some("notifications.webhookHeaders"),
            Self::Special(_) => None,
        }
    }
}

const fn row(label: &'static str, detail: &'static str, field: Field) -> Row {
    Row {
        label,
        detail,
        field,
    }
}

const fn switch(label: &'static str, detail: &'static str, path: &'static str) -> Row {
    row(label, detail, Field::Switch(path))
}

const fn text(label: &'static str, detail: &'static str, path: &'static str) -> Row {
    row(label, detail, Field::Text(path, ""))
}

const fn number(label: &'static str, detail: &'static str, path: &'static str, least: f64) -> Row {
    row(
        label,
        detail,
        Field::Number(
            path,
            Range {
                least,
                most: None,
                step: None,
            },
        ),
    )
}

const fn port(path: &'static str) -> Row {
    row(
        "Port",
        "",
        Field::Number(
            path,
            Range {
                least: 0.0,
                most: Some(65_535.0),
                step: None,
            },
        ),
    )
}

const fn special(label: &'static str, detail: &'static str, special: Special) -> Row {
    row(label, detail, Field::Special(special))
}

const SEVERAL: &str = "You can choose more than one";
const NO_LANGUAGE: Choices = &[("none", "None")];
const YES_OR_NO_BORDER: Choices = &[
    ("DontAdd", "Don't Add"),
    ("ScaledBorderAndShadowYes", "Yes"),
    ("ScaledBorderAndShadowNo", "No"),
];
pub const VIDEO_QUALITIES: Choices = &[
    ("best", "Best Available"),
    ("1080", "1080"),
    ("720", "720"),
    ("480", "480"),
    ("360", "360"),
    ("240", "240"),
    ("worst", "Worst"),
];
const AUDIO_QUALITIES: Choices = &[
    ("best", "Best Available"),
    ("192kB/s", "192kB/s"),
    ("128kB/s", "128kB/s"),
    ("96kB/s", "96kB/s"),
    ("64kB/s", "64kB/s"),
    ("worst", "Worst"),
];
const THEMES: Choices = &[
    ("System", "System"),
    ("Dark", "Dark"),
    ("Light", "Light"),
    ("Cinematic", "Cinematic"),
    ("AMOLED", "AMOLED"),
    ("Nebula", "Nebula"),
    ("Seerr", "Seerr"),
    ("Sonarr", "Sonarr"),
];

pub const GENERAL: &[Section] = &[Section {
    title: "General",
    detail: "General application settings",
    rows: &[
        switch("Log Mode", "Enable verbose logging", "general.logMode"),
        switch(
            "Remove Finished Downloads",
            "Auto-remove completed items from queue, unless a language is missing",
            "general.removeFinishedDownload",
        ),
        text("Token File Path", "", "general.tokenFilePath"),
    ],
}];

pub const CRUNCHYROLL: &[Section] = &[
    Section {
        title: "Crunchyroll Settings",
        detail: "Crunchyroll-specific options",
        rows: &[switch(
            "Mark as Watched",
            "Mark downloaded episodes as watched on Crunchyroll",
            "crunchyroll.markAsWatched",
        )],
    },
    Section {
        title: "Dub Languages",
        detail: "Select languages to download",
        rows: &[
            row("Dub Languages", SEVERAL, Field::Languages("download.dubLanguages")),
            switch(
                "Download Audio Description (AD)",
                "Download audio-description tracks for the selected dubs, if available",
                "download.downloadDescriptionAudio",
            ),
            switch(
                "Download Multiple Dubs",
                "Download all selected dubs per episode",
                "download.downloadMultipleDubs",
            ),
            switch(
                "Download First Available Dub",
                "Only download the first available dub by priority instead of all selected",
                "download.downloadFirstAvailableDub",
            ),
        ],
    },
    Section {
        title: "Hardsubs",
        detail: "Hardsub language settings",
        rows: &[
            row("Hardsubs Language", "", Field::Language("download.hardSubLang", NO_LANGUAGE)),
            switch(
                "No-Hardsubs Fallback",
                "If no hardsubs exist for the chosen language, download the raw (no-hardsub) video \
                 instead",
                "download.hardSubRawFallback",
            ),
        ],
    },
    Section {
        title: "Softsubs",
        detail: "Subtitle download options",
        rows: &[
            row("Softsubs Languages", SEVERAL, Field::Languages("download.softSubs")),
            row(
                "Add ScaledBorderAndShadow",
                "",
                Field::Choice("download.subsAddScaledBorder", YES_OR_NO_BORDER),
            ),
            switch(
                "Signs as Forced in MKV",
                "Flag Signs subtitles as \"forced\" in the MKV",
                "download.signsSubsAsForced",
            ),
            switch(
                "CC as Hearing Impaired in MKV",
                "Flag CC subtitles as hearing-impaired (SDH) in the MKV",
                "download.ccSubsMuxingFlag",
            ),
            switch(
                "Convert CC VTT to ASS",
                "Convert closed-caption WEBVTT subtitles into ASS format",
                "download.convertVttToAss",
            ),
            text(
                "CC Font",
                "Font applied when CC subtitles are converted to ASS",
                "download.ccSubsFont",
            ),
            switch(
                "Include Signs Subtitles",
                "Download signs/forced-only subtitle tracks",
                "download.includeSignsSubs",
            ),
            switch(
                "Include CC Subtitles",
                "Download Closed Caption tracks",
                "download.includeCcSubs",
            ),
            switch(
                "Download Duplicate Subs",
                "Allow the same subtitle to be downloaded per dub",
                "download.subsDownloadDuplicate",
            ),
            switch(
                "Fix CCC Subtitles",
                "Clean up Closed Caption Converter output",
                "download.fixCccSubtitles",
            ),
            switch("Skip Subtitles", "Do not download any subtitles", "download.skipSubs"),
            text("CC Tag", "", "download.ccTag"),
        ],
    },
];

pub const DOWNLOAD: &[Section] = &[Section {
    title: "Download Settings",
    detail: "Adjust download behavior",
    rows: &[
        text(
            "Output Directory",
            "Where downloads are saved",
            "download.outputDirectory",
        ),
        switch(
            "Organize Into Folders",
            "Save as <output>/Series Title/Season NN/file (Sonarr/Plex layout) instead of all in \
             the root",
            "download.organizeIntoFolders",
        ),
        text(
            "Temp Directory",
            "Working dir for downloads + muxing/transcoding when \"Use Temp Folder\" is on. Point \
             at a RAM disk (tmpfs) to keep that I/O off your SSD.",
            "download.tempDirectory",
        ),
        switch(
            "Use Temp Folder",
            "Download, mux and encode in the Temp Directory, then move the finished file to the \
             output folder. Off = work directly in the output folder.",
            "download.useTempFolder",
        ),
        row(
            "RAM Limit (GB)",
            "Only when the Temp Directory is a RAM disk (tmpfs): new downloads wait until \
             Cruncharr's memory, including the encoder and temp files, fits under this limit. 0 = \
             automatic (a quarter of available memory).",
            Field::Number(
                "download.tempMemoryLimitGb",
                Range {
                    least: 0.0,
                    most: Some(1024.0),
                    step: Some("0.5"),
                },
            ),
        ),
        number(
            "Part Size",
            "Download chunk size in MB (larger = fewer requests, more memory)",
            "download.partSize",
            1.0,
        ),
        number(
            "Download Delay (seconds)",
            "Delay before each download",
            "download.downloadDelaySeconds",
            0.0,
        ),
        switch(
            "Delay Between Dubs",
            "Apply the delay per dub instead of per episode",
            "download.downloadDelayUseDubBased",
        ),
        number(
            "Cooldown Between Downloads (seconds)",
            "Delay before starting next download",
            "download.cooldownDelaySeconds",
            0.0,
        ),
        row(
            "Simultaneous Downloads",
            "",
            Field::Number(
                "download.simultaneousDownloads",
                Range {
                    least: 1.0,
                    most: Some(10.0),
                    step: None,
                },
            ),
        ),
        number(
            "Simultaneous Processing Jobs",
            "",
            "queue.simultaneousProcessingJobs",
            1.0,
        ),
        number(
            "Download Speed Limit (KB/s)",
            "For all downloads together. 0 = unlimited",
            "download.downloadSpeedLimit",
            0.0,
        ),
        switch(
            "Separate Limit for Each Download",
            "Every download may use the whole speed limit, so two at once can be twice as fast",
            "download.downloadSpeedLimitPerDownload",
        ),
        switch(
            "Show Speed in Bits (Mbps)",
            "Display transfer speeds as Mbps instead of MB/s",
            "download.downloadSpeedInBits",
        ),
        number("Retry Attempts", "", "download.retryAttempts", 1.0),
        number("Retry Delay (seconds)", "", "download.retryDelay", 0.0),
        number(
            "Playback Rate Limit Retry Delay (seconds)",
            "",
            "download.playbackRateLimitRetryDelaySeconds",
            0.0,
        ),
        number(
            "Retry Max Delay (seconds)",
            "",
            "download.retryMaxDelaySeconds",
            0.0,
        ),
        switch(
            "Use New Download Method",
            "Updated download handling; may improve performance and stability",
            "download.downloadMethodeNew",
        ),
        switch(
            "Replace Existing Files",
            "Overwrite an existing output file instead of creating a numbered copy",
            "download.replaceExistingFiles",
        ),
    ],
}];

/// Shown below the stream endpoints.
pub const MEDIA: &[Section] = &[Section {
    title: "Video / Audio",
    detail: "Media download options",
    rows: &[
        row("Download Video", "", Field::Inverse("download.noVideo")),
        row(
            "Download Video for Every Dub",
            "Re-download the video for each dub instead of reusing one video file",
            Field::Inverse("download.dlVideoOnce"),
        ),
        switch(
            "Keep Files Separate",
            "Create a separate output file per dub language instead of one multi-audio file",
            "download.keepDubsSeparate",
        ),
        switch(
            "Keep Audio Descriptions Separate",
            "When separate dub files are enabled, put audio-description tracks in their own .AD \
             files",
            "download.keepAudioDescriptionsSeparate",
        ),
        row(
            "Video Quality",
            "",
            Field::Choice("download.qualityVideo", VIDEO_QUALITIES),
        ),
        row("Download Audio", "", Field::Inverse("download.noAudio")),
        row(
            "Audio Quality",
            "",
            Field::Choice("download.qualityAudio", AUDIO_QUALITIES),
        ),
        switch(
            "Chapters",
            "Include chapter markers (intro/outro) in the file",
            "download.includeChapters",
        ),
    ],
}];

pub const FILENAME: &[Section] = &[Section {
    title: "Filename Settings",
    detail: "Configure output filenames",
    rows: &[
        number(
            "Leading Zeros for Seasons/Episodes",
            "Pad season/episode numbers to this many digits (2 → E01)",
            "download.leadingNumbers",
            1.0,
        ),
        text(
            "Filename Whitespace Substitute",
            "Replace spaces in filenames with this character (blank = keep spaces)",
            "download.filenameWhitespaceSubstitute",
        ),
        text(
            "Filename Template (${var} syntax)",
            "Variables: ${seriesTitle}, ${episodeTitle}, ${season}, ${episode}, ${seasonTitle}, \
             ${height}, ${width}, ${quality}, ${dubs}, ${audioLang}, ${seriesId}, ${seasonId}, \
             ${episodeId}",
            "download.filename",
        ),
        row(
            "Filename Template ({var:00} syntax)",
            "Advanced: {seriesTitle}, {season:00}, {episode:00}, {height}, {width}, \
             {episodeTitle}, {seasonTitle}, {Quality Full} (WEBDL-1080p), \
             {crSeriesTitle}/{crEpisodeTitle} (always Crunchyroll), \
             {sonarrSeriesTitle}/{sonarrEpisodeTitle}. With Sonarr naming on + matched, \
             series/episode titles, season/episode numbers, illegal-character replacements, and \
             season folders follow Sonarr.",
            Field::Text(
                "download.filenameTemplate",
                "Leave empty to use default above",
            ),
        ),
    ],
}];

pub const MUXING: &[Section] = &[
    Section {
        title: "Muxing Settings",
        detail: "Output and muxing options",
        rows: &[
            switch("Skip Muxing", "", "download.skipMuxing"),
            switch(
                "MP4 Output",
                "Output MP4 instead of MKV — not recommended (no soft subs/fonts)",
                "download.muxMp4",
            ),
            switch(
                "MP3 Output",
                "Output MP3 instead of MKV/MP4 when only audio was downloaded",
                "download.muxAudioOnlyToMp3",
            ),
            switch(
                "Keep Subtitles Separate",
                "Save subtitles as external files instead of muxing them into the video",
                "download.skipSubMux",
            ),
            row(
                "Default Video",
                "Language flagged as the default video track in the muxed file",
                Field::Language("download.defaultVideo", NO_LANGUAGE),
            ),
            row(
                "Default Audio",
                "Language flagged as the default audio track in the muxed file",
                Field::Language("download.defaultAudio", &[]),
            ),
            row(
                "Default Subtitle",
                "Language flagged as the default subtitle track in the muxed file",
                Field::Language("download.defaultSub", &[]),
            ),
            switch(
                "Set Defaults From Crunchyroll Profile",
                "When you log in or switch Crunchyroll profiles, set Default Audio/Subtitle to \
                 that profile's preferred languages. A manual change here sticks while you stay on \
                 the same profile; switching profiles re-syncs.",
                "download.syncDefaultsFromProfile",
            ),
            special(
                "Adaptive Default Language",
                "Learn from the audio/subtitle languages you keep picking and offer to make them \
                 your default. Opt-in — you confirm each change, and \"don't ask again\" is \
                 remembered.",
                Special::AdaptiveLanguage,
            ),
            special(
                "Reset Learned Languages",
                "Clear the recorded language history behind adaptive defaults",
                Special::ForgetLanguages,
            ),
            switch(
                "Default Subtitle Signs",
                "Use the Signs/Songs subtitle as the default track instead",
                "download.muxDefaultSubSigns",
            ),
            switch(
                "Force Default Subtitle Display",
                "Marks the default subtitle as forced so it shows automatically during playback",
                "download.muxDefaultSubForcedDisplay",
            ),
            switch(
                "Include Fonts",
                "Embed subtitle fonts into the MKV",
                "download.muxFonts",
            ),
            switch(
                "Include Typesetting Fonts",
                "Also embed fonts used for on-screen typesetting/signs",
                "download.muxTypesettingFonts",
            ),
            switch(
                "Include Episode Thumbnail",
                "Embed the episode thumbnail into the MKV as cover art",
                "download.muxCover",
            ),
            text(
                "File Title",
                "Internal title metadata stored in the file (not the filename)",
                "download.videoTitle",
            ),
            switch(
                "Include Episode Description",
                "",
                "download.includeVideoDescription",
            ),
            row(
                "Episode Description Language",
                "",
                Field::Language("download.descriptionLang", &[]),
            ),
            switch(
                "Sync Dub Timings",
                "Move additional dubs so that their sound fits the video. Works for dubs that \
                 start earlier or later, not for ones that are cut differently.",
                "download.syncTiming",
            ),
        ],
    },
    Section {
        title: "Additional Options",
        detail: "Extra muxing options",
        rows: &[
            row(
                "Additional MKVMerge Options",
                "",
                Field::List("download.mkvmergeOptions", "--option"),
            ),
            row(
                "Additional FFmpeg Options",
                "",
                Field::List("download.ffmpegOptions", "-option"),
            ),
            switch("Enable Encoding", "", "download.encodeEnabled"),
            special("Encoding Preset", "", Special::EncodingPreset),
            special(
                "Custom Presets",
                "Create, edit or remove your own encoding presets",
                Special::ManagePresets,
            ),
        ],
    },
];

pub const QUEUE: &[Section] = &[Section {
    title: "Queue Settings",
    detail: "Queue behavior options",
    rows: &[
        special(
            "Persist Queue",
            "Always on — the queue is saved to /config so downloads and transcodes resume \
             automatically after a container restart.",
            Special::KeepsQueue,
        ),
        switch(
            "Auto Download",
            "Start downloads automatically",
            "queue.autoDownload",
        ),
        switch(
            "Wait for Selected Languages",
            "Only queue if all selected languages available",
            "download.downloadOnlyWithAllSelectedDubSub",
        ),
        number(
            "Simultaneous Processing Jobs",
            "How many downloads may be in the mux/encode phase at once",
            "queue.simultaneousProcessingJobs",
            1.0,
        ),
        number(
            "Simultaneous Transcodes",
            "Max concurrent transcodes (the CPU-heavy encode step). Downloads/muxing stay \
             parallel; only encoding is limited. Keep at 1 for software encoding; raise it for \
             hardware encoders.",
            "queue.maxSimultaneousTranscodes",
            1.0,
        ),
        text("Queue File Path", "", "queue.queueFilePath"),
        switch(
            "Stop When the Queue Is Finished",
            "Ends Cruncharr once after the last download, when Sonarr has the files. It then has \
             to be started again by hand, unless its container restarts on its own.",
            "queue.shutdownWhenQueueEmpty",
        ),
    ],
}];

const REFRESH_MODES: Choices = &[
    ("0", "Default All"),
    ("1", "With Missing Episodes"),
    ("50", "Fast New Releases"),
];

pub const HISTORY: &[Section] = &[Section {
    title: "History Settings",
    detail: "History tracking options",
    rows: &[
        switch("Enabled", "", "history.enabled"),
        switch("Remove Missing Episodes", "", "history.removeMissingEpisodes"),
        switch(
            "Check Partial Downloads",
            "Track missing dubs/subs on downloaded episodes",
            "history.checkPartialDownloads",
        ),
        switch(
            "Count Sonarr",
            "Include episodes with files in Sonarr in History’s available counts.",
            "history.countSonarr",
        ),
        row("History Language", "", Field::Language("history.lang", &[])),
        number(
            "Auto Refresh Interval (minutes)",
            "Legacy bulk refresh of ALL History series. 0 disables this. Use the Scheduler tab for \
             individual show subscriptions.",
            "history.autoRefreshIntervalMinutes",
            0.0,
        ),
        row(
            "Auto Refresh Mode",
            "Fast New Releases checks Crunchyroll's release feed; the other modes refresh tracked \
             History series.",
            Field::Choice("history.autoRefreshMode", REFRESH_MODES),
        ),
        switch(
            "Bulk-Add Missing History Episodes",
            "After each legacy bulk refresh, queue missing episodes from ALL History series using \
             season/series language overrides. Enable Queue → Auto Download if they should start \
             without manual approval.",
            "history.autoRefreshAddToQueue",
        ),
    ],
}];

pub const NOTIFICATIONS: &[Section] = &[
    Section {
        title: "Webhook Configuration",
        detail: "Configure webhook notifications",
        rows: &[
            text("Webhook URL", "", "notifications.webhookUrl"),
            switch("Webhook Enabled", "", "notifications.webhookEnabled"),
            row(
                "Webhook Method",
                "",
                Field::Choice(
                    "notifications.webhookMethod",
                    &[("POST", "POST"), ("GET", "GET")],
                ),
            ),
            text(
                "Webhook Content-Type",
                "",
                "notifications.webhookContentType",
            ),
            special(
                "Webhook Headers",
                "One header per line (Key: Value)",
                Special::WebhookHeaders,
            ),
            row(
                "Webhook Body Template",
                "",
                Field::Lines("notifications.webhookBodyTemplate"),
            ),
            special(
                "Connection",
                "Send a test message to the webhook URL",
                Special::TestWebhook,
            ),
        ],
    },
    Section {
        title: "Notification Events",
        detail: "Select events to trigger webhook",
        rows: &[
            switch("Queue Finished", "", "notifications.notifyQueueFinished"),
            switch(
                "Download Finished",
                "",
                "notifications.notifyDownloadFinished",
            ),
            switch("Download Failed", "", "notifications.notifyDownloadFailed"),
            switch(
                "Update Available",
                "",
                "notifications.notifyUpdateAvailable",
            ),
            switch(
                "New Episode of a Tracked Series",
                "",
                "notifications.notifyTrackedSeriesReleased",
            ),
            switch(
                "Login Expired",
                "Also tells you when it works again",
                "notifications.notifyLoginExpired",
            ),
        ],
    },
];

pub const PROXY: &[Section] = &[Section {
    title: "Proxy Settings",
    detail: "Configure proxy connection",
    rows: &[
        switch("Enabled", "", "proxy.enabled"),
        switch(
            "Proxy All Traffic",
            "Off = only Crunchyroll traffic uses the proxy",
            "proxy.allTraffic",
        ),
        switch("SOCKS Proxy", "", "proxy.socks"),
        text("Host", "", "proxy.host"),
        port("proxy.port"),
        text("Username", "", "proxy.username"),
        row("Password", "", Field::Password("proxy.password")),
    ],
}];

pub const FLARESOLVERR: &[Section] = &[Section {
    title: "FlareSolverr Settings",
    detail: "Cloudflare bypass configuration",
    rows: &[
        switch("Enabled", "", "flareSolverr.enabled"),
        text("Host", "", "flareSolverr.host"),
        port("flareSolverr.port"),
        switch("Use SSL", "", "flareSolverr.useSsl"),
    ],
}];

pub const CALENDAR: &[Section] = &[
    Section {
        title: "Calendar Settings",
        detail: "Calendar display options",
        rows: &[
            row(
                "Calendar Language",
                "",
                Field::Choice("calendar.language", &CALENDAR_LANGUAGES),
            ),
            row(
                "Dub Filter",
                "Only show episodes with this audio language",
                Field::Language("calendar.dubFilter", &[("none", "All Languages")]),
            ),
            switch("Hide Dubs", "", "calendar.hideDubs"),
            switch(
                "Show History Marks",
                "Mark calendar episodes that are in your history",
                "calendar.showHistoryMark",
            ),
        ],
    },
    Section {
        title: "Add Download Settings",
        detail: "Add Download tab behavior",
        rows: &[
            switch(
                "Add Search Results to History",
                "",
                "addDownload.searchAddToHistory",
            ),
            switch(
                "Single Episode Instant Add",
                "Add single-episode URLs to the queue immediately",
                "addDownload.singleEpisodeInstantAdd",
            ),
        ],
    },
];

pub const APPEARANCE: &[Section] = &[Section {
    title: "Appearance Settings",
    detail: "Customize the UI",
    rows: &[
        row("Theme", "", Field::Choice("appearance.theme", THEMES)),
        row(
            "Accent Color",
            "",
            Field::Color("appearance.accentColor", DEFAULT_ACCENT),
        ),
        text(
            "Background Image Path",
            "JPG, PNG, WebP or GIF file inside the container (for example /config/background.jpg).",
            "appearance.backgroundImagePath",
        ),
        row(
            "Background Opacity",
            "",
            Field::Number(
                "appearance.backgroundImageOpacity",
                Range {
                    least: 0.0,
                    most: Some(1.0),
                    step: Some("0.1"),
                },
            ),
        ),
        number(
            "Background Blur Radius",
            "",
            "appearance.backgroundImageBlurRadius",
            0.0,
        ),
    ],
}];

/// Shown between the switch for Sonarr and its connection test, see [`super::sonarr`].
pub const SONARR_CONNECTION: &[Row] = &[
    text("Host", "", "sonarr.host"),
    port("sonarr.port"),
    text("API Key", "", "sonarr.apiKey"),
    switch("Use SSL", "", "sonarr.useSsl"),
    text("URL Base", "", "sonarr.urlBase"),
    switch(
        "Register Cruncharr Downloads in Sonarr",
        "Add the series before downloading and submit completed files for import. Newly added \
         series start unmonitored, with no automatic search.",
        "sonarr.autoAddSeries",
    ),
    switch(
        "Use Sonarr without Premium",
        "Send selected episodes to Sonarr when Crunchyroll Premium is unavailable. Sonarr monitors \
         and searches those episodes using its configured sources.",
        "sonarr.searchWithoutPremium",
    ),
    switch(
        "Turn Off Sonarr Monitoring for Premium Requests",
        "Also turn off monitoring for an existing show while Cruncharr supplies it, and for each \
         episode while it waits in the Cruncharr queue. An episode is monitored again once its file \
         is imported, or if its download fails or is removed. Downloads already queued in Sonarr \
         are unaffected.",
        "sonarr.unmonitorPremiumRequests",
    ),
];

pub const SONARR_FOLDER: Row = row(
    "Cruncharr Download Folder as Seen by Sonarr",
    "Leave blank when both apps see the same paths. Otherwise enter Sonarr's path to Cruncharr's \
     download folder. Imports copy files into Sonarr's library.",
    Field::Text("sonarr.downloadPath", "Same path in both apps"),
);
