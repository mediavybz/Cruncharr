using System.Text;
using Cruncharr.Core.Configuration;
using Cruncharr.Core.Models;
using Cruncharr.Core.Services;
using Cruncharr.Core.Utils;
using Cruncharr.Fetcher;
using Microsoft.Extensions.Logging;
using YamlDotNet.Serialization;

// Loads the tracks of one episode for the Rust app and ends. The Rust app closes the input when it
// no longer wants them.
var output = Console.Out;
var log = Console.Error;
// Nothing but messages may get between the messages.
Console.SetOut(new LogLines(LogLevel.Debug, log));
Console.SetError(new LogLines(LogLevel.Warning, log));
var channel = new Channel(Console.In, output);

try
{
    var order = await channel.ReadAsync<Order>(CancellationToken.None);
    var config = SettingsFor(order);
    var session = new BorrowedSession(channel, new HttpClientWrapper(config));
    LoadedTracks? tracks = null;
    var downloads = new DownloadService(session, new CrunchyrollApiService(session, config), new ServiceLog(log))
    {
        VideoChosen = (width, height) => channel.Write(new { Video = new { Width = width, Height = height } }),
        TracksLoaded = loaded => tracks = loaded
    };
    var result = await downloads.DownloadEpisodeAsync(EpisodeFor(order), config, new Steps(channel));
    if (tracks != null) channel.Write(new { Tracks = Described(tracks) });
    else Fail(result.ErrorMessage ?? "No tracks were loaded.", QueueService.IsRetryableDownloadError(result.ErrorType ?? DownloadErrorType.Unknown));
}
catch (DownloadException error)
{
    Fail(error.Message, QueueService.IsRetryableDownloadError(error.ErrorType));
}
catch (Exception error)
{
    log.WriteLine(error);
    Fail(error.Message, !QueueService.IsDeterministicFailure(error));
}

void Fail(string reason, bool mayWorkLater) =>
    channel.Write(new { Failed = new { Reason = reason, MayWorkLater = mayWorkLater } });

// The Rust app has already applied what is set for the show and decided what to load.
static CruncharrConfig SettingsFor(Order order)
{
    var config = new DeserializerBuilder().IgnoreUnmatchedProperties().Build().Deserialize<CruncharrConfig>(order.Settings);
    config.History.Enabled = false;
    config.Sonarr.Enabled = false;
    var download = config.Download;
    download.EncodeEnabled = false;
    download.DownloadFirstAvailableDub = false;
    download.DownloadOnlyWithAllSelectedDubSub = false;
    download.MuxCover = false;
    download.MuxFonts = false;
    download.IncludeChapters = false;
    download.IncludeVideoDescription = false;
    download.SyncTiming = false;
    download.OutputDirectory = order.Folder;
    download.UseTempFolder = true;
    download.TempDirectory = order.Folder;
    download.NoCleanup = true; // The Rust app needs the files and removes them afterwards.
    return config;
}

static EpisodeInfo EpisodeFor(Order order)
{
    var episode = order.Episode;
    episode.Id = order.VersionId;
    episode.SelectedDubs = [episode.AudioLocale, .. order.FurtherDubs];
    episode.SelectedSubs = order.Subtitles;
    return episode;
}

static object Described(LoadedTracks tracks) => new
{
    Videos = tracks.Videos.Select(video => new { video.Path, Locale = video.Lang }),
    Audio = tracks.Audio.Select(audio => new
    {
        audio.Path,
        Locale = audio.Lang,
        IsDescription = DownloadService.IsAudioDescriptionFile(audio.Path)
    }),
    Subtitles = tracks.Subtitles.Select(subtitle => new
    {
        Locale = subtitle.Lang,
        Address = subtitle.Url,
        subtitle.Format,
        IsClosedCaption = subtitle.IsCC,
        AudioLocale = subtitle.SourceAudioLocale
    })
};

internal sealed record Order(
    EpisodeInfo Episode,
    string VersionId,
    List<string> FurtherDubs,
    List<string> Subtitles,
    string Settings,
    string Folder);

internal sealed class Steps(Channel channel) : IProgress<DownloadProgress>
{
    public void Report(DownloadProgress value) => channel.Write(new
    {
        Step = new
        {
            value.Percent,
            value.Doing,
            BytesPerSecond = value.DownloadSpeedBytes,
            SecondsLeft = value.Time
        }
    });
}

/// <summary>Gives plain lines a level. The Rust app passes them on to its own log.</summary>
internal sealed class LogLines(LogLevel level, TextWriter log) : TextWriter
{
    public override Encoding Encoding => log.Encoding;
    public override void Write(char value) => log.Write(value);
    public override void WriteLine(string? text) => log.WriteLine($"{level}: {text?.ReplaceLineEndings(" ")}");
}

internal sealed class ServiceLog(TextWriter log) : ILogger<DownloadService>
{
    public IDisposable? BeginScope<TState>(TState state) where TState : notnull => null;
    public bool IsEnabled(LogLevel level) => level >= LogLevel.Information;

    public void Log<TState>(LogLevel level, EventId id, TState state, Exception? error, Func<TState, Exception?, string> format)
    {
        if (!IsEnabled(level)) return;
        var text = format(state, error).ReplaceLineEndings(" ");
        log.WriteLine($"{level}: {text}{(error == null ? "" : $" ({error.Message})")}");
    }
}
