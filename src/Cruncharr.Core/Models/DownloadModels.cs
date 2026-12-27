using Microsoft.CSharp.RuntimeBinder;

namespace Cruncharr.Core.Models;

public class DownloadProgress
{
    public DownloadState State { get; set; }
    public double Percent { get; set; }
    public string Doing { get; set; } = "";
    public long DownloadSpeedBytes { get; set; }
    public double Time { get; set; }
}

public enum DownloadState
{
    Downloading,
    Processing
}

public class EpisodeInfo
{
    public string Title { get; set; } = "";
    /// <summary>The language of the version that the video comes from.</summary>
    public string AudioLocale { get; set; } = "ja-JP";
    public List<EpisodeVersion>? Versions { get; set; }
    public List<string>? SelectedDubs { get; set; }
    public List<string>? SelectedSubs { get; set; }
}

public class EpisodeVersion
{
    public string AudioLocale { get; set; } = "";
    public string Guid { get; set; } = "";
    public bool Original { get; set; }
    public List<string>? Roles { get; set; }
}

public enum DownloadErrorType
{
    Unknown,
    NotAuthenticated,
    SubscriptionExpired,
    PremiumContent,
    TooManyActiveStreams,
    MaturityRating,
    NetworkError
}

public class DownloadException(string message, DownloadErrorType errorType) : Exception(message)
{
    public DownloadErrorType ErrorType { get; } = errorType;

    /// <summary>
    /// Whether another attempt makes sense. The user has to change something first in some cases,
    /// and programming errors are the same every time.
    /// </summary>
    public static bool MayWorkLater(Exception error) => error is DownloadException known
        ? known.ErrorType is not (
            DownloadErrorType.NotAuthenticated or
            DownloadErrorType.SubscriptionExpired or
            DownloadErrorType.PremiumContent or
            DownloadErrorType.MaturityRating)
        : error is not (RuntimeBinderException or InvalidCastException or MissingMemberException or NotImplementedException);
}
