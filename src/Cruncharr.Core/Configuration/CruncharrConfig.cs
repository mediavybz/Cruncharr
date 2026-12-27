using YamlDotNet.Serialization;

namespace Cruncharr.Core.Configuration;

/// <summary>The settings that matter for loading tracks, by their names in the settings file.</summary>
public class CruncharrConfig
{
    [YamlMember(Alias = "download", ApplyNamingConventions = false)]
    public DownloadConfig Download { get; set; } = new();

    [YamlMember(Alias = "proxy", ApplyNamingConventions = false)]
    public ProxyConfig Proxy { get; set; } = new();

    [YamlMember(Alias = "flare_solverr", ApplyNamingConventions = false)]
    public FlareSolverrConfig FlareSolverr { get; set; } = new();
}

public class DownloadConfig
{
    [YamlMember(Alias = "quality_video", ApplyNamingConventions = false)]
    public string QualityVideo { get; set; } = "best";

    [YamlMember(Alias = "quality_audio", ApplyNamingConventions = false)]
    public string QualityAudio { get; set; } = "best";

    [YamlMember(Alias = "dub_languages", ApplyNamingConventions = false)]
    public List<string> DubLanguages { get; set; } = new() {
        "ja-JP", "de-DE", "en-US", "en-IN", "es-419", "es-ES",
        "pt-BR", "pt-PT", "fr-FR", "it-IT", "pl-PL", "id-ID",
        "ms-MY", "ca-ES", "vi-VN", "tr-TR", "ru-RU", "ar-SA",
        "hi-IN", "ta-IN", "te-IN", "zh-CN", "zh-HK", "zh-TW",
        "ko-KR", "th-TH"
    };

    [YamlMember(Alias = "download_description_audio", ApplyNamingConventions = false)]
    public bool DownloadDescriptionAudio { get; set; } = false;

    [YamlMember(Alias = "download_delay_seconds", ApplyNamingConventions = false)]
    public int DownloadDelaySeconds { get; set; } = 0;

    [YamlMember(Alias = "download_delay_use_dub_based", ApplyNamingConventions = false)]
    public bool DownloadDelayUseDubBased { get; set; } = false;

    [YamlMember(Alias = "hard_sub_lang", ApplyNamingConventions = false)]
    public string HardSubLang { get; set; } = "none";

    [YamlMember(Alias = "hard_sub_raw_fallback", ApplyNamingConventions = false)]
    public bool HardSubRawFallback { get; set; } = false;

    [YamlMember(Alias = "kstream", ApplyNamingConventions = false)]
    public int Kstream { get; set; } = 0;

    [YamlMember(Alias = "soft_subs", ApplyNamingConventions = false)]
    public List<string> SoftSubs { get; set; } = new() {
        "ja-JP", "de-DE", "en-US", "en-IN", "es-419", "es-ES",
        "pt-BR", "pt-PT", "fr-FR", "it-IT", "pl-PL", "id-ID",
        "ms-MY", "ca-ES", "vi-VN", "tr-TR", "ru-RU", "ar-SA",
        "hi-IN", "ta-IN", "te-IN", "zh-CN", "zh-HK", "zh-TW",
        "ko-KR", "th-TH"
    };

    [YamlMember(Alias = "timeout", ApplyNamingConventions = false)]
    public int Timeout { get; set; } = 15000;

    [YamlMember(Alias = "skip_subs", ApplyNamingConventions = false)]
    public bool SkipSubs { get; set; } = false;

    [YamlMember(Alias = "download_methode_new", ApplyNamingConventions = false)]
    public bool DownloadMethodeNew { get; set; } = false;

    [YamlMember(Alias = "download_speed_limit", ApplyNamingConventions = false)]
    public int DownloadSpeedLimit { get; set; } = 0;

    [YamlMember(Alias = "download_speed_bits", ApplyNamingConventions = false)]
    public bool DownloadSpeedInBits { get; set; } = false;

    [YamlMember(Alias = "retry_attempts", ApplyNamingConventions = false)]
    public int RetryAttempts { get; set; } = 5;

    [YamlMember(Alias = "retry_delay", ApplyNamingConventions = false)]
    public int RetryDelay { get; set; } = 5;

    [YamlMember(Alias = "playback_rate_limit_retry_delay_seconds", ApplyNamingConventions = false)]
    public int PlaybackRateLimitRetryDelaySeconds { get; set; } = 30;

    [YamlMember(Alias = "retry_max_delay_seconds", ApplyNamingConventions = false)]
    public int RetryMaxDelaySeconds { get; set; } = 3600;

    [YamlMember(Alias = "download_part_size", ApplyNamingConventions = false)]
    public int PartSize { get; set; } = 10;

    [YamlMember(Alias = "no_video", ApplyNamingConventions = false)]
    public bool NoVideo { get; set; } = false;

    [YamlMember(Alias = "no_audio", ApplyNamingConventions = false)]
    public bool NoAudio { get; set; } = false;

    [YamlMember(Alias = "force_override", ApplyNamingConventions = false)]
    public bool ForceOverride { get; set; } = false;
}

public class ProxyConfig
{
    [YamlMember(Alias = "enabled", ApplyNamingConventions = false)]
    public bool Enabled { get; set; } = false;

    [YamlMember(Alias = "all_traffic", ApplyNamingConventions = false)]
    public bool AllTraffic { get; set; } = true;

    [YamlMember(Alias = "socks", ApplyNamingConventions = false)]
    public bool Socks { get; set; } = false;

    [YamlMember(Alias = "host", ApplyNamingConventions = false)]
    public string? Host { get; set; }

    [YamlMember(Alias = "port", ApplyNamingConventions = false)]
    public int Port { get; set; } = 0;

    [YamlMember(Alias = "username", ApplyNamingConventions = false)]
    public string? Username { get; set; }

    [YamlMember(Alias = "password", ApplyNamingConventions = false)]
    public string? Password { get; set; }
}

public class FlareSolverrConfig
{
    [YamlMember(Alias = "enabled", ApplyNamingConventions = false)]
    public bool Enabled { get; set; } = false;

    [YamlMember(Alias = "host", ApplyNamingConventions = false)]
    public string Host { get; set; } = "localhost";

    [YamlMember(Alias = "port", ApplyNamingConventions = false)]
    public int Port { get; set; } = 0;

    [YamlMember(Alias = "use_ssl", ApplyNamingConventions = false)]
    public bool UseSsl { get; set; } = false;
}
