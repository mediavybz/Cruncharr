using System.Diagnostics;
using System.Net.Http.Headers;
using System.Text.RegularExpressions;
using Cruncharr.Core.Configuration;
using Cruncharr.Core.Models;
using Cruncharr.Core.Utils;
using Cruncharr.Core.Utils.DRM;
using Cruncharr.Core.Utils.HLS;
using Cruncharr.Core.Utils.Parser;
using Microsoft.Extensions.Logging;
using Newtonsoft.Json;

namespace Cruncharr.Core.Services;

/// <summary>
/// Loads the tracks of one episode. The Rust app decides which, and makes a file of them.
/// </summary>
public class TrackLoader
{
    private readonly ILogger<TrackLoader>? _logger;
    private readonly ICrunchyrollSession _auth;
    private readonly HttpClientWrapper _httpClient;
    private readonly WidevineCdm _widevine;

    /// <summary>Hears the width and height of the video before it is loaded.</summary>
    public Action<int, int>? VideoChosen { get; init; }

    /// <summary>Hears how many bytes were received, and tells how to go on.</summary>
    public Func<int, Task<Pace>> Paced { get; init; } = _ => Task.FromResult(Pace.Unlimited);

    public TrackLoader(ICrunchyrollSession auth, HttpClientWrapper httpClient, ILogger<TrackLoader>? logger = null)
    {
        _auth = auth;
        _logger = logger;
        _httpClient = httpClient;
        // Use /widevine for Docker, fallback to default path
        var widevineDir = "/widevine";
        if (!Directory.Exists(widevineDir))
        {
            widevineDir = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.UserProfile), ".config", "cruncharr", "widevine");
        }
        _widevine = new WidevineCdm(widevineDir);
    }

    /// <param name="mediaGuid">The version that the video comes from.</param>
    /// <param name="folder">Where the files go. The Rust app removes it.</param>
    public async Task<LoadedTracks> LoadAsync(EpisodeInfo episode, string mediaGuid, string folder, CruncharrConfig config, IProgress<DownloadProgress>? progress = null, CancellationToken cancellationToken = default)
    {
        _logger?.LogInformation("Loading the tracks of {EpisodeId} - {Title}", mediaGuid, episode.Title);
        progress?.Report(new DownloadProgress { State = DownloadState.Downloading, Percent = 0, Doing = "Authenticating..." });
        if (!await _auth.RefreshTokenAsync(true, cancellationToken))
        {
            throw new DownloadException($"Crunchyroll sign-in is temporarily unavailable: {_auth.SessionError}", DownloadErrorType.NetworkError);
        }

        // Get playback data (use beta API)
        progress?.Report(new DownloadProgress { State = DownloadState.Downloading, Percent = 20, Doing = "Fetching playback data..." });
        var playbackData = await GetPlaybackDataAsync(mediaGuid, true, cancellationToken, config);
        if (playbackData == null)
        {
            throw new DownloadException("Failed to fetch playback data", DownloadErrorType.Unknown);
        }

        // Fetch DRM keys if needed
        List<ContentKey>? decryptionKeys = null;

        // For DASH, PSSH might be in the manifest instead of the JSON response
        string? pssh = playbackData.Pssh;
        if (string.IsNullOrEmpty(pssh) && playbackData.VideoUrl?.Contains(".mpd") == true)
        {
            _logger?.LogInformation("No PSSH in playback data, trying to extract from DASH manifest...");
            var manifestRequest = new HttpRequestMessage(HttpMethod.Get, playbackData.VideoUrl);
            manifestRequest.Headers.Add("Authorization", $"Bearer {_auth.Token?.access_token}");
            var (manifestOk, manifestContent, _) = await _httpClient.SendRequestAsync(manifestRequest);
            if (manifestOk && !string.IsNullOrEmpty(manifestContent))
            {
                var manifest = await DashDownloader.ParseManifestAsync(manifestContent, playbackData.VideoUrl, _httpClient.Client);
                pssh = manifest.VideoTracks.FirstOrDefault()?.Pssh ?? manifest.AudioTracks.FirstOrDefault()?.Pssh;
                _logger?.LogInformation("PSSH from manifest: {Pssh}", pssh ?? "(null)");
            }
        }

        // Select stream based on HardSubLang setting (ported from upstream DownloadMediaList)
        var streamSelection = SelectStreamWithHardsub(playbackData, config);
        if (!streamSelection.Success)
        {
            throw new DownloadException(streamSelection.ErrorMessage ?? "No stream was found.", DownloadErrorType.Unknown);
        }

        _logger?.LogInformation("PSSH: {Pssh}", pssh ?? "(null)");
        if (!string.IsNullOrEmpty(pssh) && _widevine.CanDecrypt)
        {
            progress?.Report(new DownloadProgress { State = DownloadState.Downloading, Percent = 25, Doing = "Fetching decryption keys..." });
            var authData = await CreateLicenseAuthDataAsync(mediaGuid, playbackData.VideoToken, cancellationToken);
            _logger?.LogInformation("Fetching Widevine keys for PSSH: {Pssh}", pssh);
            decryptionKeys = await _widevine.GetKeysAsync(pssh, ApiUrls.WidevineLicenceUrl, authData, _httpClient.Client);
            _logger?.LogInformation("Got {Count} decryption keys", decryptionKeys.Count);
            if (decryptionKeys.Count == 0)
            {
                _logger?.LogWarning("Failed to get decryption keys, stream may be undecryptable");
            }
        }
        else
        {
            _logger?.LogWarning("Skipping decryption - PSSH: {HasPssh}, CanDecrypt: {CanDecrypt}", !string.IsNullOrEmpty(playbackData.Pssh), _widevine.CanDecrypt);
        }

        Directory.CreateDirectory(folder);

        var downloadedFiles = new List<string>();
        var audioTrackLanguages = new List<(string Path, string Lang)>();
        var requiredTracks = new HashSet<string>(StringComparer.Ordinal); // primary-version tracks; extras are best-effort

        // Handle DASH manifest (contains both video and audio)
        if (playbackData.VideoUrl != null && (playbackData.VideoUrl.Contains(".mpd") || playbackData.VideoUrl.Contains("/dash/")))
        {
            progress?.Report(new DownloadProgress { State = DownloadState.Downloading, Percent = 30, Doing = "Downloading DASH streams..." });
            // License requests name the content that was played: mediaGuid (the /play URL id),
            // not the legacy "...V" mediaId. The keys fetched above for this PSSH are reused.
            var knownKeys = !string.IsNullOrEmpty(pssh) && decryptionKeys is { Count: > 0 }
                ? new Dictionary<string, List<ContentKey>> { [pssh] = decryptionKeys }
                : null;
            var (videoPath, audioPaths) = await DownloadDashTracksAsync(playbackData.VideoUrl, folder, config, progress, 30, 78, cancellationToken, playbackData.VideoToken, mediaGuid, episode.SelectedDubs, knownKeys: knownKeys);
            if (videoPath != null && !config.Download.NoVideo)
            {
                downloadedFiles.Add(videoPath);
                requiredTracks.Add(videoPath);
            }
            foreach (var (path, _) in audioPaths)
            {
                downloadedFiles.Add(path);
                requiredTracks.Add(path);
            }
            audioTrackLanguages = audioPaths;

            // [PT] Multi-dub for DASH: Crunchyroll's per-version manifest only contains
            // that version's audio, so each additional selected dub must be fetched from
            // its own version's playback (the HLS branch below does the equivalent). Without
            // this, selecting e.g. English + Japanese only ever downloaded the primary dub.
            if (ShouldDownloadMultipleDubs(episode, config))
            {
                var primaryLocale = episode.AudioLocale;
                var extraDubs = episode.SelectedDubs!
                    .Where(d => !string.IsNullOrEmpty(d) && !string.Equals(d, primaryLocale, StringComparison.OrdinalIgnoreCase))
                    .Distinct(StringComparer.OrdinalIgnoreCase)
                    .Where(d => !audioTrackLanguages.Any(a => string.Equals(a.Lang, d, StringComparison.OrdinalIgnoreCase)))
                    .ToList();

                foreach (var dub in extraDubs)
                {
                    var dubVersion = episode.Versions!.FirstOrDefault(v =>
                        string.Equals(v.AudioLocale, dub, StringComparison.OrdinalIgnoreCase));
                    if (dubVersion == null) continue;

                    var dubGuid = dubVersion.Guid;
                    if (!string.IsNullOrEmpty(dubGuid) && dubGuid.Contains(':')) dubGuid = dubGuid.Split(':')[1];
                    if (string.IsNullOrEmpty(dubGuid)) continue;

                    try
                    {
                        progress?.Report(new DownloadProgress { State = DownloadState.Downloading, Percent = 78, Doing = $"Downloading audio ({dub})..." });
                        var dubPlayback = await GetPlaybackDataAsync(dubGuid, true, cancellationToken, config);

                        // The first version is often a dub whose playback omits most subtitles,
                        // while the original version has all of them.
                        AddSubtitles(playbackData, dubPlayback?.Subtitles);

                        if (dubPlayback?.VideoUrl != null &&
                            (dubPlayback.VideoUrl.Contains(".mpd") || dubPlayback.VideoUrl.Contains("/dash/")))
                        {
                            var (_, dubAudioPaths) = await DownloadDashTracksAsync(dubPlayback.VideoUrl, folder, config, progress, 78, 80, cancellationToken, dubPlayback.VideoToken, dubGuid, new List<string> { dub }, audioOnly: true);
                            foreach (var ap in dubAudioPaths)
                            {
                                downloadedFiles.Add(ap.Path);
                                audioTrackLanguages.Add(ap);
                                _logger?.LogInformation("Downloaded additional DASH dub audio: {Dub} -> {Path}", dub, ap.Path);
                            }
                        }

                        if (config.Download.DownloadDelayUseDubBased && config.Download.DownloadDelaySeconds > 0)
                        {
                            await Task.Delay(TimeSpan.FromSeconds(config.Download.DownloadDelaySeconds), cancellationToken);
                        }
                    }
                    catch (Exception ex)
                    {
                        _logger?.LogWarning(ex, "Failed to download additional DASH dub: {Dub}", dub);
                    }
                }
            }

            // Only now: a second /play right after the first fails with 40016 "Outdated Token".
            await UnionOriginalVersionSubtitlesIfNeededAsync(
                episode, playbackData, mediaGuid, config, cancellationToken);

            // Desktop fetches AD as a separate playback role. A DASH primary therefore needs
            // a second, audio-only DASH download with a distinct filename and track role.
            if (!config.Download.NoAudio && config.Download.DownloadDescriptionAudio)
            {
                var adVersion = FindAudioDescriptionVersion(episode);
                if (adVersion != null && !string.IsNullOrEmpty(adVersion.Guid))
                {
                    var adGuid = adVersion.Guid.Contains(':') ? adVersion.Guid.Split(':')[1] : adVersion.Guid;
                    try
                    {
                        var adPlayback = await GetPlaybackDataAsync(adGuid, true, cancellationToken, config);
                        if (adPlayback?.VideoUrl != null &&
                            (adPlayback.VideoUrl.Contains(".mpd") || adPlayback.VideoUrl.Contains("/dash/")))
                        {
                            var (_, adAudioPaths) = await DownloadDashTracksAsync(
                                adPlayback.VideoUrl, folder, config, progress, 78, 80, cancellationToken,
                                adPlayback.VideoToken, adGuid, [adVersion.AudioLocale], audioOnly: true,
                                audioFileSuffix: "_ad");
                            foreach (var adAudio in adAudioPaths)
                            {
                                downloadedFiles.Add(adAudio.Path);
                                audioTrackLanguages.Add(adAudio);
                            }
                        }
                    }
                    catch (Exception ex)
                    {
                        _logger?.LogWarning(ex, "Failed to download DASH audio description for {Locale}", adVersion.AudioLocale);
                    }
                }
            }
        }
        else
        {
            // Check if URLs are HLS playlists
            bool videoIsHls = IsHlsUrl(playbackData.VideoUrl);
            bool audioIsHls = IsHlsUrl(playbackData.AudioUrl);

            if (videoIsHls || audioIsHls)
            {
                _logger?.LogInformation("Using HLS downloader for segmented streams");
            }

            // Download video (skip if NoVideo is enabled)
            if (playbackData.VideoUrl != null && !config.Download.NoVideo)
            {
                progress?.Report(new DownloadProgress { State = DownloadState.Downloading, Percent = 30, Doing = "Downloading video..." });
                var videoPath = Path.Combine(folder, "video.mp4");

                if (videoIsHls)
                {
                    var hlsResult = await DownloadHlsStreamAsync(playbackData.VideoUrl, videoPath, true, false, config, progress, 30, 60, cancellationToken);
                    if (hlsResult.Ok)
                    {
                        downloadedFiles.Add(videoPath);
                    }
                }
                else
                {
                    await DownloadStreamAsync(playbackData.VideoUrl, videoPath, progress, 30, 60, cancellationToken, playbackData.VideoToken);
                    downloadedFiles.Add(videoPath);
                }
            }
            else if (config.Download.NoVideo)
            {
                _logger?.LogInformation("NoVideo enabled, skipping video download");
            }

            // Download primary audio (skip if NoAudio is enabled)
            if (playbackData.AudioUrl != null && !config.Download.NoAudio)
            {
                progress?.Report(new DownloadProgress { State = DownloadState.Downloading, Percent = 60, Doing = $"Downloading audio ({episode.AudioLocale})..." });
                var audioPath = Path.Combine(folder, $"audio_{episode.AudioLocale.Replace("-", "").ToLower()}.m4a");

                if (audioIsHls)
                {
                    var hlsResult = await DownloadHlsStreamAsync(playbackData.AudioUrl, audioPath, false, true, config, progress, 60, 80, cancellationToken);
                    if (hlsResult.Ok)
                    {
                        downloadedFiles.Add(audioPath);
                        audioTrackLanguages.Add((audioPath, episode.AudioLocale));
                    }
                }
                else
                {
                    await DownloadStreamAsync(playbackData.AudioUrl, audioPath, progress, 60, 80, cancellationToken, playbackData.VideoToken);
                    downloadedFiles.Add(audioPath);
                    audioTrackLanguages.Add((audioPath, episode.AudioLocale));
                }
            }
            else if (config.Download.NoAudio)
            {
                _logger?.LogInformation("NoAudio enabled, skipping audio download");
            }

            // Audio description (AD) is a separate real stream, not a copy of the
            // primary audio. Upstream fetches it via the play endpoint with
            // ?audioRole=description; we download the real AD version below (see the
            // DownloadDescriptionAudio block). Fabricating an AD track by copying the
            // primary audio produced a duplicate track mislabeled as AD, so it was
            // removed.

            // Download additional dubs if configured (skip if NoAudio is enabled)
            // Note: Video is only downloaded once (DlVideoOnce optimization). Additional dubs reuse the same video stream.
            if (ShouldDownloadMultipleDubs(episode, config))
            {
                var primaryLocale = episode.AudioLocale;
                var selectedDubs = episode.SelectedDubs!
                    .Where(dub => !string.Equals(dub, primaryLocale, StringComparison.OrdinalIgnoreCase))
                    .ToList();

                _logger?.LogInformation("DlVideoOnce: Reusing video from primary dub for {Count} additional dubs", selectedDubs.Count);

                foreach (var dub in selectedDubs)
                {
                    var dubVersion = episode.Versions!.FirstOrDefault(v =>
                        string.Equals(v.AudioLocale, dub, StringComparison.OrdinalIgnoreCase));

                    if (dubVersion == null) continue;

                    var dubMediaGuid = dubVersion.Guid;
                    if (dubMediaGuid.Contains(':')) dubMediaGuid = dubMediaGuid.Split(':')[1];
                    if (string.IsNullOrEmpty(dubMediaGuid)) continue;

                    _logger?.LogInformation("Fetching playback data for additional dub: {Dub} (Guid={Guid})", dub, dubMediaGuid);

                    try
                    {
                        var dubPlayback = await GetPlaybackDataAsync(dubMediaGuid, true, cancellationToken, config);

                        if (dubPlayback?.AudioUrl != null)
                        {
                            progress?.Report(new DownloadProgress { State = DownloadState.Downloading, Percent = 65, Doing = $"Downloading audio ({dub})..." });

                            var dubAudioPath = Path.Combine(folder, $"audio_{(dub ?? "unknown").Replace("-", "").ToLower()}.m4a");
                            var dubAudioIsHls = IsHlsUrl(dubPlayback.AudioUrl);

                            if (dubAudioIsHls)
                            {
                                var hlsResult = await DownloadHlsStreamAsync(dubPlayback.AudioUrl, dubAudioPath, false, true, config, progress, 65, 80, cancellationToken);
                                if (hlsResult.Ok)
                                {
                                    downloadedFiles.Add(dubAudioPath);
                                    audioTrackLanguages.Add((dubAudioPath, dub ?? "unknown"));
                                    _logger?.LogInformation("Downloaded additional audio track: {Dub} -> {Path}", dub, dubAudioPath);
                                }
                            }
                            else
                            {
                                await DownloadStreamAsync(dubPlayback.AudioUrl, dubAudioPath, progress, 65, 80, cancellationToken, dubPlayback.VideoToken);
                                downloadedFiles.Add(dubAudioPath);
                                audioTrackLanguages.Add((dubAudioPath, dub ?? "unknown"));
                                _logger?.LogInformation("Downloaded additional audio track: {Dub} -> {Path}", dub, dubAudioPath);
                            }
                        }
                    }
                    catch (Exception ex)
                    {
                        _logger?.LogWarning(ex, "Failed to download additional dub: {Dub}", dub);
                    }

                    // Otherwise the Rust app waits once per episode.
                    if (config.Download.DownloadDelayUseDubBased && config.Download.DownloadDelaySeconds > 0)
                    {
                        _logger?.LogInformation("Waiting {Delay}s before next dub download...", config.Download.DownloadDelaySeconds);
                        await Task.Delay(TimeSpan.FromSeconds(config.Download.DownloadDelaySeconds), cancellationToken);
                    }
                }
            }

            // A dub playback commonly exposes only signs/songs. The full dialogue subtitles
            // live on the original version, so union them after the HLS audio work has settled.
            await UnionOriginalVersionSubtitlesIfNeededAsync(
                episode, playbackData, mediaGuid, config, cancellationToken);

            // Download Audio Description (AD) track if configured (skip if NoAudio is enabled)
            if (!config.Download.NoAudio && config.Download.DownloadDescriptionAudio && episode.Versions != null)
            {
                var adVersion = FindAudioDescriptionVersion(episode);

                if (adVersion != null)
                {
                    var adLocale = adVersion.AudioLocale;
                    // AD is a distinct playback role and normally shares the standard track's
                    // locale, so the normal locale must not suppress it.
                    var adMediaGuid = adVersion.Guid;
                    if (!string.IsNullOrEmpty(adMediaGuid))
                    {
                        if (adMediaGuid.Contains(':')) adMediaGuid = adMediaGuid.Split(':')[1];

                        _logger?.LogInformation("Fetching playback data for Audio Description: {Locale} (Guid={Guid})", adLocale, adMediaGuid);

                        try
                        {
                            var adPlayback = await GetPlaybackDataAsync(adMediaGuid, true, cancellationToken, config);
                            if (adPlayback?.AudioUrl != null)
                            {
                                progress?.Report(new DownloadProgress { State = DownloadState.Downloading, Percent = 67, Doing = $"Downloading audio description ({adLocale})..." });

                                var adAudioPath = Path.Combine(folder, $"audio_{(adLocale ?? "unknown").Replace("-", "").ToLower()}_ad.m4a");
                                var adAudioIsHls = IsHlsUrl(adPlayback.AudioUrl);

                                if (adAudioIsHls)
                                {
                                    var hlsResult = await DownloadHlsStreamAsync(adPlayback.AudioUrl, adAudioPath, false, true, config, progress, 60, 80, cancellationToken);
                                    if (hlsResult.Ok)
                                    {
                                        downloadedFiles.Add(adAudioPath);
                                        audioTrackLanguages.Add((adAudioPath, adLocale ?? "unknown"));
                                        _logger?.LogInformation("Downloaded audio description track: {Locale} -> {Path}", adLocale, adAudioPath);
                                    }
                                }
                                else
                                {
                                    await DownloadStreamAsync(adPlayback.AudioUrl, adAudioPath, progress, 60, 80, cancellationToken, adPlayback.VideoToken);
                                    downloadedFiles.Add(adAudioPath);
                                    audioTrackLanguages.Add((adAudioPath, adLocale ?? "unknown"));
                                    _logger?.LogInformation("Downloaded audio description track: {Locale} -> {Path}", adLocale, adAudioPath);
                                }
                            }
                        }
                        catch (Exception ex)
                        {
                            _logger?.LogWarning(ex, "Failed to download audio description for {Locale}", adLocale);
                        }
                    }
                    else
                    {
                        _logger?.LogWarning("Audio Description version missing media ID");
                    }
                }
            }
        }

        // Decrypt if keys available
        if (decryptionKeys != null && decryptionKeys.Count > 0)
        {
            progress?.Report(new DownloadProgress { State = DownloadState.Processing, Percent = 85, Doing = "Decrypting..." });
            downloadedFiles = await DecryptFilesAsync(downloadedFiles, decryptionKeys, cancellationToken);

            // Update audio track paths after decryption (paths change from .enc.m4s to .m4s)
            audioTrackLanguages = audioTrackLanguages.Select(a =>
            {
                var decryptedPath = Path.Combine(Path.GetDirectoryName(a.Path)!,
                    Path.GetFileNameWithoutExtension(a.Path).Replace(".enc", "") + Path.GetExtension(a.Path));
                return File.Exists(decryptedPath) ? (decryptedPath, a.Lang) : a;
            }).ToList();
        }

        foreach (var dropped in DropUndecryptedTracks(downloadedFiles, audioTrackLanguages, requiredTracks))
        {
            _logger?.LogWarning("Dropping {File}: it could not be decrypted and would not play", Path.GetFileName(dropped));
        }

        var sounds = audioTrackLanguages.Select(audio => audio.Path).ToHashSet(StringComparer.Ordinal);
        return new LoadedTracks(
            downloadedFiles.Where(file => !sounds.Contains(file)).Select(file => (file, episode.AudioLocale)).ToList(),
            audioTrackLanguages,
            playbackData.Subtitles ?? []);
    }

    private static bool ShouldDownloadMultipleDubs(EpisodeInfo episode, CruncharrConfig config) =>
        !config.Download.NoAudio && episode.SelectedDubs is { Count: > 1 } && episode.Versions is { Count: > 1 };

    internal static EpisodeVersion? FindAudioDescriptionVersion(EpisodeInfo episode) =>
        episode.Versions?.FirstOrDefault(version =>
            version.Roles?.Any(role => string.Equals(role, "description", StringComparison.OrdinalIgnoreCase)) == true);

    internal static bool IsAudioDescriptionFile(string path)
    {
        var fileName = Path.GetFileName(path);
        return fileName.Contains("_ad.", StringComparison.OrdinalIgnoreCase) ||
               fileName.Contains("_ad.enc.", StringComparison.OrdinalIgnoreCase);
    }

    private async Task UnionOriginalVersionSubtitlesIfNeededAsync(
        EpisodeInfo episode,
        PlaybackData playbackData,
        string currentMediaGuid,
        CruncharrConfig config,
        CancellationToken cancellationToken)
    {
        if (config.Download.SkipSubs || episode.Versions == null) return;

        var wantedSubs = episode.SelectedSubs?.Count > 0 ? episode.SelectedSubs : config.Download.SoftSubs;
        if (wantedSubs == null || wantedSubs.Count == 0 ||
            wantedSubs.Contains("none", StringComparer.OrdinalIgnoreCase)) return;

        var havePool = playbackData.Subtitles ?? [];
        var needsAll = wantedSubs.Contains("all", StringComparer.OrdinalIgnoreCase);
        var stillMissing = needsAll || wantedSubs.Any(requested =>
            !string.IsNullOrWhiteSpace(requested) &&
            !havePool.Any(subtitle =>
                string.Equals(subtitle.Lang, requested, StringComparison.OrdinalIgnoreCase) &&
                !subtitle.IsCC &&
                !IsSignsSubtitle(subtitle)));
        if (!stillMissing) return;

        var originalVersion = episode.Versions.FirstOrDefault(version => version.Original);
        if (originalVersion == null || string.IsNullOrEmpty(originalVersion.Guid)) return;

        var originalGuid = originalVersion.Guid.Contains(':')
            ? originalVersion.Guid.Split(':')[1]
            : originalVersion.Guid;
        if (string.Equals(originalGuid, currentMediaGuid, StringComparison.OrdinalIgnoreCase)) return;

        try
        {
            var originalPlayback = await GetPlaybackDataAsync(originalGuid, true, cancellationToken, config);
            if (originalPlayback?.Subtitles == null || originalPlayback.Subtitles.Count == 0) return;

            var added = AddSubtitles(playbackData, originalPlayback.Subtitles);
            _logger?.LogInformation(
                "Unioned {Added} subtitles from original version {Guid} (late, subs-only)",
                added, originalGuid);
        }
        catch (Exception ex)
        {
            _logger?.LogWarning(ex, "Failed to fetch original-version subtitles (late)");
        }
    }

    /// <summary>
    /// Adds what is not there yet and returns how many. Closed captions, and the signs of a dub,
    /// are something else than the full dialogue in the same language.
    /// </summary>
    private static int AddSubtitles(PlaybackData playback, List<SubtitleInfo>? subtitles)
    {
        static string Kind(SubtitleInfo subtitle) => $"{subtitle.Lang}|{subtitle.IsCC}|{IsSignsSubtitle(subtitle)}";
        playback.Subtitles ??= [];
        var known = new HashSet<string>(playback.Subtitles.Select(Kind), StringComparer.OrdinalIgnoreCase);
        var added = (subtitles ?? []).Where(subtitle => !string.IsNullOrEmpty(subtitle.Lang) && known.Add(Kind(subtitle))).ToList();
        playback.Subtitles.AddRange(added);
        return added.Count;
    }

    private async Task<PlaybackData?> GetPlaybackDataAsync(string episodeId, bool useBetaApi, CancellationToken cancellationToken, CruncharrConfig? config = null, int retryAttempt = 0)
    {
        var token = _auth.Token;
        if (token?.access_token == null)
        {
            throw new DownloadException("You are not logged in. Please log in to your Crunchyroll account.", DownloadErrorType.NotAuthenticated);
        }

        // Refresh token before playback API call (matches source behavior)
        await _auth.RefreshTokenAsync(useBetaApi, cancellationToken);

        // Re-read token after refresh
        token = _auth.Token;
        if (token?.access_token == null)
        {
            throw new DownloadException("You are not logged in. Please log in to your Crunchyroll account.", DownloadErrorType.NotAuthenticated);
        }

        const int maxRetries = 3;

        var endpoints = BuildPlaybackEndpoints(episodeId, _auth.StreamEndpoint);

        PlaybackData? mergedData = null;
        bool rateLimited = false;
        int retryDelaySeconds = GetRetryDelaySeconds(retryAttempt, config);

        foreach (var (endpoint, userAgent) in endpoints)
        {
            var request = HttpClientWrapper.CreateRequest(endpoint, HttpMethod.Get, true, token.access_token);
            request.Headers.Add("User-Agent", userAgent);

            // Do NOT log any portion of the access token: diagnostics logs are exposed
            // unauthenticated via /api/v1/diagnostics/logs.
            _logger?.LogInformation("[PLAYBACK REQUEST] Endpoint={Endpoint}, UserAgent={UserAgent}",
                endpoint,
                userAgent);

            var (isOk, content, error, headers) = await _httpClient.SendRequestWithHeadersAsync(request);

            _logger?.LogInformation("[PLAYBACK RESPONSE] IsOk={IsOk}, ContentLength={ContentLength}, Error={Error}",
                isOk,
                content?.Length ?? 0,
                error);

            if (!string.IsNullOrEmpty(content) && !isOk)
            {
                _logger?.LogWarning("[PLAYBACK ERROR BODY] {Content}", content);
            }

            if (isOk && content != null)
            {
                var data = await ParsePlaybackDataAsync(content, cancellationToken);
                if (data != null)
                {
                    if (mergedData == null)
                    {
                        mergedData = data;
                    }
                    else
                    {
                        // Merge hardsubs from multiple endpoints
                        if (data.HardSubs != null)
                        {
                            mergedData.HardSubs ??= new Dictionary<string, HardSub>();
                            foreach (var kvp in data.HardSubs)
                            {
                                if (!mergedData.HardSubs.ContainsKey(kvp.Key))
                                {
                                    mergedData.HardSubs[kvp.Key] = kvp.Value;
                                }
                            }
                        }
                        // Merge subtitles from multiple endpoints
                        if (data.Subtitles != null)
                        {
                            mergedData.Subtitles ??= new List<SubtitleInfo>();
                            var existing = new HashSet<string>(mergedData.Subtitles.Select(s => s.Lang));
                            foreach (var sub in data.Subtitles.Where(s => !existing.Contains(s.Lang)))
                            {
                                mergedData.Subtitles.Add(sub);
                            }
                        }
                        // Fill missing primary URLs from secondary endpoint
                        if (string.IsNullOrEmpty(mergedData.VideoUrl)) mergedData.VideoUrl = data.VideoUrl;
                        if (string.IsNullOrEmpty(mergedData.AudioUrl)) mergedData.AudioUrl = data.AudioUrl;
                        if (string.IsNullOrEmpty(mergedData.Pssh)) mergedData.Pssh = data.Pssh;
                    }

                    // [PT] Upstream parity (ProcessPlaybackResponseAsync -> DeAuthVideo):
                    // release the active-stream session as soon as the play response is
                    // read. The play token is only a concurrency lock - the manifest, DRM
                    // license and CDN segments don't need it. Each /play endpoint we hit
                    // (primary, secondary, fallback) opens its own session, so deauth every
                    // one. Without this each download leaks an active stream and CR quickly
                    // returns TOO_MANY_ACTIVE_STREAMS / rate-limits playback - even though
                    // the website streams fine because it manages its own session.
                    if (!string.IsNullOrEmpty(data.VideoToken))
                    {
                        await DeAuthVideoAsync(episodeId, data.VideoToken);
                    }
                }
                continue;
            }

            // Check for stream errors
            var streamError = string.IsNullOrEmpty(content) ? null : StreamError.FromJson(content);
            if (StreamError.IsRateLimited(error, streamError))
            {
                rateLimited = true;
                retryDelaySeconds = GetRetryDelaySeconds(retryAttempt, config);
                if (headers.TryGetValue("retry-after", out var retryAfter))
                {
                    retryDelaySeconds = SecondsToWait(retryAfter, DateTimeOffset.UtcNow) ?? retryDelaySeconds;
                }
                continue;
            }

            if (!string.IsNullOrEmpty(content))
            {
                if (streamError?.IsTooManyActiveStreamsError() == true)
                {
                    _logger?.LogWarning("Too many active streams detected. De-authing existing streams...");
                    foreach (var activeStream in streamError.ActiveStreams)
                    {
                        await DeAuthVideoAsync(activeStream.ContentId, activeStream.Token);
                    }
                    // Retry after de-auth
                    if (retryAttempt < maxRetries)
                    {
                        _logger?.LogInformation("Retrying playback request after de-auth (attempt {Attempt}/{Max})", retryAttempt + 1, maxRetries);
                        await Task.Delay(2000, cancellationToken);
                        return await GetPlaybackDataAsync(episodeId, useBetaApi, cancellationToken, config, retryAttempt + 1);
                    }
                    throw new DownloadException("Too many active streams. Close open Crunchyroll tabs in your browser and try again.", DownloadErrorType.TooManyActiveStreams);
                }

                if (streamError?.IsMaturityRatingError() == true)
                {
                    throw new DownloadException("Account maturity rating is lower than video rating. Change it in Crunchyroll account settings.", DownloadErrorType.MaturityRating);
                }

                // Check for subscription/auth errors
                if (streamError?.Error?.Contains("subscription", StringComparison.OrdinalIgnoreCase) == true ||
                    streamError?.Error?.Contains("access", StringComparison.OrdinalIgnoreCase) == true ||
                    streamError?.RawJson?.Contains("40016") == true)
                {
                    // If we already have data from a previous endpoint, just log and continue
                    if (mergedData != null)
                    {
                        _logger?.LogWarning("Token invalidated on secondary endpoint, using data from primary endpoint");
                        continue;
                    }
                    if (streamError?.Error?.Contains("does not have access", StringComparison.OrdinalIgnoreCase) == true)
                    {
                        throw new DownloadException("Premium subscription required. This content is only available to premium subscribers.", DownloadErrorType.PremiumContent);
                    }
                    if (streamError?.Error?.Contains("expired", StringComparison.OrdinalIgnoreCase) == true ||
                        streamError?.Error?.Contains("ended", StringComparison.OrdinalIgnoreCase) == true)
                    {
                        throw new DownloadException("Your Crunchyroll subscription has expired. Please renew your subscription.", DownloadErrorType.SubscriptionExpired);
                    }
                    throw new DownloadException("Subscription error: " + streamError?.Error, DownloadErrorType.SubscriptionExpired);
                }

                // Check for auth errors
                if (streamError?.RawJson?.Contains("401") == true ||
                    streamError?.Error?.Contains("unauthorized", StringComparison.OrdinalIgnoreCase) == true ||
                    streamError?.Error?.Contains("invalid token", StringComparison.OrdinalIgnoreCase) == true ||
                    streamError?.Error?.Contains("not authenticated", StringComparison.OrdinalIgnoreCase) == true)
                {
                    // If we already have data from a previous endpoint, just log and continue
                    if (mergedData != null)
                    {
                        _logger?.LogWarning("Auth error on secondary endpoint, using data from primary endpoint");
                        continue;
                    }
                    throw new DownloadException("Authentication failed. Please log in again.", DownloadErrorType.NotAuthenticated);
                }

                if (!string.IsNullOrEmpty(streamError?.Error))
                {
                    // [PT] Upstream: include the reason field in playback error output
                    _logger?.LogError("Playback API error: {Error} {Reason}", streamError.Error, streamError.Reason ?? "");
                }
            }
        }

        if (mergedData != null)
        {
            return mergedData;
        }

        if (rateLimited && retryAttempt < maxRetries)
        {
            _logger?.LogWarning("Playback API rate limited on all endpoints. Retrying in {Delay}s...", retryDelaySeconds);
            await Task.Delay(TimeSpan.FromSeconds(retryDelaySeconds), cancellationToken);
            return await GetPlaybackDataAsync(episodeId, useBetaApi, cancellationToken, config, retryAttempt + 1);
        }

        if (rateLimited)
        {
            throw new DownloadException("Crunchyroll wants fewer requests right now. Try again later.", DownloadErrorType.NetworkError);
        }

        throw new DownloadException("Failed to get playback data from all endpoints. The content may not be available in your region.", DownloadErrorType.NetworkError);
    }

    // /play endpoints to request. Every request carries the access token minted by the primary
    // stream client, and the play service rejects a play URL for any other device with 40016
    // "Outdated Token" (verified in 31e765e). So the secondary endpoint and the old hard-coded
    // web/firefox fallback could never return data: they only added a failing request and a
    // "[PLAYBACK ERROR BODY] 40016" warning to every download. Upstream sends its secondary
    // request with a separately signed-in client, which Cruncharr does not have.
    // (internal for the regression test)
    internal static List<(string Endpoint, string UserAgent)> BuildPlaybackEndpoints(string episodeId, CrAuthSettings primary)
    {
        var endpoints = new List<(string Endpoint, string UserAgent)>();
        if (primary.Video || primary.Audio)
        {
            endpoints.Add(($"{ApiUrls.Playback}/{episodeId}/{primary.Endpoint}/play", primary.UserAgent));
        }
        return endpoints;
    }

    // Exponential backoff for playback rate-limit retries (upstream Helpers.GetRetryDelaySeconds):
    // base * 2^attempt, capped at the configured max.
    private static int GetRetryDelaySeconds(int retryAttempt, CruncharrConfig? config)
    {
        int baseDelay = Math.Max(1, config?.Download.PlaybackRateLimitRetryDelaySeconds ?? 30);
        int maxDelay = Math.Max(baseDelay, config?.Download.RetryMaxDelaySeconds ?? 3600);
        int attempt = Math.Max(0, retryAttempt);
        double delay = baseDelay * Math.Pow(2, attempt);
        return (int)Math.Min(maxDelay, delay);
    }

    /// <summary>What a Retry-After header asks for: seconds, or the time from which to try again.</summary>
    internal static int? SecondsToWait(string retryAfter, DateTimeOffset now)
    {
        if (!RetryConditionHeaderValue.TryParse(retryAfter, out var asked)) return null;
        var wait = asked.Delta ?? asked.Date!.Value - now;
        const int longestDelay = int.MaxValue / 1000; // Task.Delay counts milliseconds.
        return (int)Math.Clamp(Math.Ceiling(wait.TotalSeconds), 0, longestDelay);
    }

    private (bool Success, string? ErrorMessage) SelectStreamWithHardsub(PlaybackData playback, CruncharrConfig config)
    {
        var hsLang = config.Download.HardSubLang;
        var rawFallback = config.Download.HardSubRawFallback;

        _logger?.LogInformation("Stream selection: HardSubLang={HardSubLang}, RawFallback={RawFallback}", hsLang, rawFallback);

        if (string.IsNullOrEmpty(hsLang) || hsLang == "none")
        {
            // Use raw stream (no hardsubs)
            if (playback.HardSubs != null)
            {
                _logger?.LogInformation("Using raw stream (no hardsubs). Available hardsubs: {Available}",
                    string.Join(", ", playback.HardSubs.Keys));
            }
            playback.IsHardsubbed = false;
            playback.HardsubLang = null;
            return (true, null);
        }

        // Looking for hardsub stream
        if (playback.HardSubs == null || playback.HardSubs.Count == 0)
        {
            if (rawFallback)
            {
                _logger?.LogWarning("No hardsubs available for {Lang}, falling back to raw stream", hsLang);
                playback.IsHardsubbed = false;
                playback.HardsubLang = null;
                return (true, null);
            }
            _logger?.LogError("No hardsubs available for {Lang} and raw fallback is disabled", hsLang);
            return (false, $"No hardsubs available for {hsLang}. Available: none. Enable 'Hard Sub Raw Fallback' to use raw stream.");
        }

        // Try exact match
        var exactMatch = playback.HardSubs.FirstOrDefault(kvp =>
            kvp.Value.Hlang?.Equals(hsLang, StringComparison.OrdinalIgnoreCase) == true);

        if (exactMatch.Value != null)
        {
            _logger?.LogInformation("Found exact hardsub match: {Lang} -> {Url}", hsLang, exactMatch.Value.Url);
            playback.VideoUrl = exactMatch.Value.Url;
            playback.IsHardsubbed = true;
            playback.HardsubLang = hsLang;
            return (true, null);
        }

        // Try language code match (e.g., "en" for "en-US")
        var langPrefix = hsLang?.Split('-')[0].ToLowerInvariant() ?? "";
        var prefixMatch = playback.HardSubs.FirstOrDefault(kvp =>
            kvp.Value.Hlang?.Split('-')[0].ToLowerInvariant() == langPrefix);

        if (prefixMatch.Value != null)
        {
            _logger?.LogInformation("Found prefix hardsub match: {Lang} -> {ActualLang} -> {Url}",
                hsLang, prefixMatch.Value.Hlang, prefixMatch.Value.Url);
            playback.VideoUrl = prefixMatch.Value.Url;
            playback.IsHardsubbed = true;
            playback.HardsubLang = prefixMatch.Value.Hlang;
            return (true, null);
        }

        // No match found
        if (rawFallback)
        {
            _logger?.LogWarning("Hardsub {Lang} not available. Available: {Available}. Falling back to raw stream.",
                hsLang, string.Join(", ", playback.HardSubs.Values.Select(h => h.Hlang).Where(h => !string.IsNullOrEmpty(h))));
            playback.IsHardsubbed = false;
            playback.HardsubLang = null;
            return (true, null);
        }

        _logger?.LogError("Hardsub {Lang} not available. Available: {Available}",
            hsLang, string.Join(", ", playback.HardSubs.Values.Select(h => h.Hlang).Where(h => !string.IsNullOrEmpty(h))));
        return (false, $"Hardsub {hsLang} not available. Available: {string.Join(", ", playback.HardSubs.Values.Select(h => h.Hlang).Where(h => !string.IsNullOrEmpty(h)))}. Enable 'Hard Sub Raw Fallback' to use raw stream.");
    }

    // License-request headers, built with a token refreshed right before the request.
    // RefreshTokenAsync only renews within 60 s of expiry, so the token read at /play time can
    // have barely a minute left; reusing it for a later license request is what returned
    // 401 {"error":"Forbidden"}. (internal for the regression test)
    internal async Task<Dictionary<string, string>> CreateLicenseAuthDataAsync(string contentId, string? videoToken, CancellationToken cancellationToken)
    {
        await _auth.RefreshTokenAsync(true, cancellationToken);
        return new Dictionary<string, string>{
            { "authorization", "Bearer " + (_auth.Token?.access_token ?? "") },
            { "x-cr-content-id", contentId },
            { "x-cr-video-token", videoToken ?? "" }
        };
    }

    // Keys for each distinct track PSSH: reuse keys already obtained for that PSSH, otherwise
    // request a license once. Empty results are kept so a failed PSSH is not requested twice.
    // (internal for the regression test)
    internal static async Task<Dictionary<string, List<ContentKey>>> ResolveTrackKeysAsync(
        IEnumerable<string?> psshs,
        IReadOnlyDictionary<string, List<ContentKey>>? knownKeys,
        Func<string, Task<List<ContentKey>>> requestKeys)
    {
        var keys = new Dictionary<string, List<ContentKey>>(StringComparer.Ordinal);
        foreach (var pssh in psshs)
        {
            if (string.IsNullOrEmpty(pssh) || keys.ContainsKey(pssh)) continue;
            keys[pssh] = knownKeys?.GetValueOrDefault(pssh) is { Count: > 0 } known
                ? known
                : await requestKeys(pssh);
        }
        return keys;
    }

    internal static bool IsUndecryptedTrack(string path) =>
        Path.GetFileName(path).Contains(".enc.", StringComparison.OrdinalIgnoreCase);

    // Run after every decryption attempt. A still-encrypted primary track used to be muxed as
    // is, so the item was reported Complete while its video or audio could not be played: fail
    // instead (the queue retries Unknown errors). A best-effort extra (additional dub, audio
    // description) is dropped with a warning, matching how a failed extra download is handled.
    // (internal for the regression test)
    internal static List<string> DropUndecryptedTracks(
        List<string> downloadedFiles,
        List<(string Path, string Lang)> audioTracks,
        IReadOnlySet<string> requiredTracks)
    {
        var undecrypted = downloadedFiles.Where(IsUndecryptedTrack).ToList();
        var required = undecrypted.Where(requiredTracks.Contains).ToList();
        if (required.Count > 0)
        {
            throw new DownloadException(
                $"Could not decrypt {string.Join(", ", required.Select(Path.GetFileName))}: no usable Widevine keys were obtained, so the file would not play.",
                DownloadErrorType.Unknown);
        }
        downloadedFiles.RemoveAll(undecrypted.Contains);
        audioTracks.RemoveAll(track => undecrypted.Contains(track.Path));
        return undecrypted;
    }

    private async Task DeAuthVideoAsync(string contentId, string videoToken)
    {
        try
        {
            var request = HttpClientWrapper.CreateRequest(
                $"https://cr-play-service.prd.crunchyrollsvc.com/v1/token/{contentId}/{videoToken}/inactive",
                HttpMethod.Patch,
                true,
                _auth.Token?.access_token);
            await _httpClient.SendRequestAsync(request, suppressError: true);
        }
        catch (Exception ex)
        {
            _logger?.LogWarning(ex, "Failed to de-auth video {ContentId}", contentId);
        }
    }

    // Upstream parity (CrunchyrollManager.DownloadSubtitles): "signs" = a non-CC subtitle whose
    // locale equals the audio locale of the playback version it was fetched from. Unknown origin
    // is treated as NOT signs — dropping a full dialogue track is far worse than keeping one
    // extra signs track. (internal for the guard test)
    internal static bool IsSignsSubtitle(SubtitleInfo s) =>
        !s.IsCC && !string.IsNullOrEmpty(s.SourceAudioLocale) &&
        string.Equals(s.Lang, s.SourceAudioLocale, StringComparison.OrdinalIgnoreCase);

    private async Task<PlaybackData?> ParsePlaybackDataAsync(string content, CancellationToken cancellationToken)
    {
        try
        {
            var playStream = JsonConvert.DeserializeObject<CrunchyStreamData>(content);
            if (playStream == null) return null;

            var playback = new PlaybackData();
            playback.VideoToken = playStream.Token;

            // Extract URL
            if (!string.IsNullOrEmpty(playStream.Url))
            {
                if (playStream.Url.Contains(".mpd") || playStream.Url.Contains("/dash/"))
                {
                    playback.VideoUrl = playStream.Url;
                }
                else
                {
                    var (video, audio, pssh) = await ParseHlsPlaylistAsync(playStream.Url, cancellationToken);
                    playback.VideoUrl = video;
                    playback.AudioUrl = audio;
                    playback.Pssh = pssh;
                }
            }

            // Extract subtitles
            if (playStream.Subtitles != null)
            {
                playback.Subtitles = new List<SubtitleInfo>();
                foreach (var sub in playStream.Subtitles)
                {
                    playback.Subtitles.Add(new SubtitleInfo
                    {
                        Lang = sub.Key,
                        Url = sub.Value.Url ?? "",
                        Format = sub.Value.Format ?? "vtt",
                        IsCC = false,
                        SourceAudioLocale = playStream.AudioLocale
                    });
                }
            }

            // [PT] Extract Closed Captions (upstream maps pbData.Meta.Captions as isCC=true).
            // Previously dropped entirely, so IncludeCcSubs could never surface a CC track.
            if (playStream.Captions != null)
            {
                playback.Subtitles ??= new List<SubtitleInfo>();
                foreach (var cap in playStream.Captions)
                {
                    var capLang = cap.Value.Language ?? cap.Key;
                    playback.Subtitles.Add(new SubtitleInfo
                    {
                        Lang = capLang,
                        Url = cap.Value.Url ?? "",
                        Format = cap.Value.Format ?? "vtt",
                        IsCC = true,
                        SourceAudioLocale = playStream.AudioLocale
                    });
                }
            }

            // Extract hardsubs
            if (playStream.HardSubs != null)
            {
                playback.HardSubs = playStream.HardSubs;
            }

            return playback;
        }
        catch (Exception ex)
        {
            _logger?.LogError(ex, "Failed to parse playback data");
            return null;
        }
    }

    private async Task<(string? Video, string? Audio, string? Pssh)> ParseHlsPlaylistAsync(string playlistUrl, CancellationToken cancellationToken)
    {
        try
        {
            var request = new HttpRequestMessage(HttpMethod.Get, playlistUrl);
            var (isOk, content, error) = await _httpClient.SendRequestAsync(request);

            if (!isOk)
            {
                return (null, null, null);
            }

            // Simple HLS parsing - look for video and audio variant playlists
            var lines = content.Split('\n');
            string? videoUrl = null;
            string? audioUrl = null;

            for (int i = 0; i < lines.Length; i++)
            {
                if (lines[i].Contains("VIDEO"))
                {
                    // Video stream
                    if (i + 1 < lines.Length && !lines[i + 1].StartsWith("#"))
                    {
                        videoUrl = lines[i + 1].Trim();
                        if (!videoUrl.StartsWith("http"))
                        {
                            var baseUri = new Uri(playlistUrl);
                            videoUrl = new Uri(baseUri, videoUrl).ToString();
                        }
                    }
                }
                if (lines[i].Contains("AUDIO"))
                {
                    // Audio stream
                    if (i + 1 < lines.Length && !lines[i + 1].StartsWith("#"))
                    {
                        audioUrl = lines[i + 1].Trim();
                        if (!audioUrl.StartsWith("http"))
                        {
                            var baseUri = new Uri(playlistUrl);
                            audioUrl = new Uri(baseUri, audioUrl).ToString();
                        }
                    }
                }
            }

            // If no video/audio found, the playlist might be a media playlist itself
            if (videoUrl == null && audioUrl == null)
            {
                // Check if this is a media playlist with segments
                if (lines.Any(l => l.StartsWith("#EXTINF")))
                {
                    videoUrl = playlistUrl;
                }
            }

            // Check for DRM PSSH in HLS key tags
            string? pssh = null;
            foreach (var line in lines)
            {
                if (line.StartsWith("#EXT-X-KEY") && line.Contains("URI=\"data:text/plain;base64,"))
                {
                    var match = Regex.Match(line, "URI=\"data:text/plain;base64,([^\"]+)\"");
                    if (match.Success)
                    {
                        pssh = match.Groups[1].Value;
                        break;
                    }
                }
            }

            return (videoUrl, audioUrl, pssh);
        }
        catch (Exception ex)
        {
            _logger?.LogError(ex, "Failed to parse HLS playlist");
            return (null, null, null);
        }
    }

    // A streamed body is not covered by HttpClient's timeout, so a connection that stops sending
    // would hold the download forever; it fails after this long without data and is retried.
    private static readonly TimeSpan StreamIdleTimeout = TimeSpan.FromSeconds(60);

    private async Task DownloadStreamAsync(string url, string outputPath, IProgress<DownloadProgress>? progress, double startPercent, double endPercent, CancellationToken cancellationToken, string? videoToken = null)
    {
        using var stalled = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
        stalled.CancelAfter(StreamIdleTimeout);
        try
        {
            await DownloadStreamCoreAsync(url, outputPath, progress, startPercent, endPercent, stalled);
        }
        catch (OperationCanceledException) when (!cancellationToken.IsCancellationRequested)
        {
            throw new IOException($"The stream stopped sending data for {StreamIdleTimeout.TotalSeconds:0} seconds.");
        }
    }

    private async Task DownloadStreamCoreAsync(string url, string outputPath, IProgress<DownloadProgress>? progress, double startPercent, double endPercent, CancellationTokenSource stalled)
    {
        var cancellationToken = stalled.Token;
        // Direct file download - stream to disk without buffering entire file in memory
        using var request = new HttpRequestMessage(HttpMethod.Get, url);
        using var response = await _httpClient.SendAsync(request, cancellationToken);
        response.EnsureSuccessStatusCode();

        await using var stream = await response.Content.ReadAsStreamAsync(cancellationToken);
        await using var fileStream = File.Create(outputPath);

        var totalBytes = response.Content.Headers.ContentLength ?? -1L;
        var buffer = new byte[8192];
        long downloaded = 0;
        long lastReportedBytes = 0;
        var lastReportTime = DateTime.UtcNow;
        int read;

        while ((read = await stream.ReadAsync(buffer.AsMemory(0, buffer.Length), cancellationToken)) > 0)
        {
            stalled.CancelAfter(StreamIdleTimeout);
            await fileStream.WriteAsync(buffer.AsMemory(0, read), cancellationToken);
            downloaded += read;

            if (totalBytes > 0 && progress != null)
            {
                var now = DateTime.UtcNow;
                var elapsedMs = (now - lastReportTime).TotalMilliseconds;
                // Report progress every ~500ms to avoid flooding
                if (elapsedMs >= 500)
                {
                    var percent = startPercent + (downloaded / (double)totalBytes) * (endPercent - startPercent);
                    var incrementalBytes = downloaded - lastReportedBytes;
                    var speedBytesPerSec = elapsedMs > 0 ? incrementalBytes / (elapsedMs / 1000.0) : 0;
                    if (speedBytesPerSec < 1) speedBytesPerSec = 1;

                    var remainingBytes = totalBytes - downloaded;
                    var etaSec = speedBytesPerSec > 0 ? remainingBytes / speedBytesPerSec : 0;
                    if (etaSec > TimeSpan.MaxValue.TotalSeconds) etaSec = TimeSpan.MaxValue.TotalSeconds;

                    progress.Report(new DownloadProgress
                    {
                        State = DownloadState.Downloading,
                        Percent = percent,
                        DownloadSpeedBytes = (long)speedBytesPerSec,
                        Time = etaSec
                    });

                    lastReportedBytes = downloaded;
                    lastReportTime = now;
                }
            }
        }
    }

    private async Task<(string? VideoPath, List<(string Path, string Lang)> AudioPaths)> DownloadDashTracksAsync(string manifestUrl, string tempDir, CruncharrConfig config, IProgress<DownloadProgress>? progress, double startPercent, double endPercent, CancellationToken cancellationToken, string? videoToken = null, string? mediaGuid = null, List<string>? selectedDubs = null, bool audioOnly = false, string audioFileSuffix = "", IReadOnlyDictionary<string, List<ContentKey>>? knownKeys = null)
    {
        // Download manifest with auth headers
        var manifestRequest = new HttpRequestMessage(HttpMethod.Get, manifestUrl);
        manifestRequest.Headers.Add("Authorization", $"Bearer {_auth.Token?.access_token}");
        // [PT] Use the active stream-endpoint UA so the manifest request matches the play client
        // instead of a hardcoded (and quickly stale) TV UA. Falls back to the current TV default.
        var manifestUserAgent = !string.IsNullOrEmpty(_auth.StreamEndpoint?.UserAgent)
            ? _auth.StreamEndpoint.UserAgent
            : "ANDROIDTV/3.75.0_22365 Android/16";
        manifestRequest.Headers.Add("User-Agent", manifestUserAgent);
        if (!string.IsNullOrEmpty(videoToken))
        {
            manifestRequest.Headers.Add("x-cr-video-token", videoToken);
        }

        var (isOk, manifestContent, error) = await _httpClient.SendRequestAsync(manifestRequest);
        if (!isOk || string.IsNullOrEmpty(manifestContent))
        {
            throw new Exception($"Failed to download DASH manifest: {error}");
        }

        // Parse manifest using qma source parser directly
        var streamPlaylists = await Cruncharr.Core.Utils.Parser.MpdParser.Parse(manifestContent, null, manifestUrl, _httpClient.Client);

        // Merge all server data
        var videoItems = new List<Cruncharr.Core.Utils.Parser.VideoItem>();
        var audioItems = new List<Cruncharr.Core.Utils.Parser.AudioItem>();

        foreach (var serverData in streamPlaylists.Data.Values)
        {
            if (serverData.video != null)
            {
                foreach (var vp in serverData.video)
                {
                    videoItems.Add(new Cruncharr.Core.Utils.Parser.VideoItem
                    {
                        bandwidth = vp.bandwidth,
                        codecs = vp.codecs,
                        quality = vp.quality ?? new Cruncharr.Core.Utils.Parser.Quality(),
                        resolutionText = $"{vp.quality?.width ?? 0}x{vp.quality?.height ?? 0}",
                        segments = vp.segments,
                        pssh = vp.pssh,
                        encryptionKeys = vp.encryptionKeys
                    });
                }
            }
            if (serverData.audio != null)
            {
                foreach (var ap in serverData.audio)
                {
                    audioItems.Add(new Cruncharr.Core.Utils.Parser.AudioItem
                    {
                        bandwidth = ap.bandwidth,
                        language = ap.language,
                        audioSamplingRate = ap.audioSamplingRate,
                        @default = ap.@default,
                        segments = ap.segments,
                        pssh = ap.pssh,
                        encryptionKeys = ap.encryptionKeys,
                        resolutionText = $"{Math.Round(ap.bandwidth / 1000.0)}kB/s",
                        resolutionTextSnap = $"{SnapToAudioBucket(ToKbps(ap.bandwidth))}kB/s"
                    });
                }
            }
        }

        int Segments() => videoItems.Sum(item => item.segments.Count) + audioItems.Sum(item => item.segments.Count);
        var listed = Segments();
        videoItems = OpeningPromo.LeaveOut(videoItems);
        audioItems = OpeningPromo.LeaveOut(audioItems);
        if (Segments() < listed) _logger?.LogInformation("Left out an opening promo of {MediaGuid}", mediaGuid);

        if (videoItems.Count == 0 && audioItems.Count == 0)
        {
            throw new Exception("No video or audio tracks found in DASH manifest");
        }

        _logger?.LogInformation("Manifest has {VideoCount} video tracks and {AudioCount} audio tracks", videoItems.Count, audioItems.Count);

        // Select video/audio tracks using ported upstream logic
        var chosenVideo = SelectVideoTrackQma(videoItems, config.Download.QualityVideo, config);
        if (!audioOnly && chosenVideo?.quality is { } size) VideoChosen?.Invoke(size.width, size.height);
        var chosenAudios = SelectAudioTracksUpstream(audioItems, selectedDubs?.Count > 0
            ? selectedDubs
            : config.Download.DubLanguages);

        // Apply QualityAudio filter (ported from upstream DownloadMediaList lines 1874-1895)
        chosenAudios = FilterAudioByQuality(chosenAudios, config.Download.QualityAudio);

        _logger?.LogInformation("Selected {AudioCount} audio tracks for download", chosenAudios.Count);

        // Get every track's keys BEFORE downloading any segments, as the up-front request in
        // DownloadEpisodeAsync does. Requesting them after each track finished (the old order)
        // sent the access token from /play time to the license server minutes later; the token
        // only lives ~5 minutes, so slow or long tracks got 401 {"error":"Forbidden"} and stayed
        // encrypted ("No decryption keys obtained for audio, may be unplayable").
        var trackKeys = new Dictionary<string, List<ContentKey>>();
        if (_widevine.CanDecrypt)
        {
            var trackPsshs = chosenAudios.Select(a => a.Track.pssh).Prepend(audioOnly ? null : chosenVideo?.pssh);
            trackKeys = await ResolveTrackKeysAsync(trackPsshs, knownKeys,
                async trackPssh => await _widevine.GetKeysAsync(trackPssh, ApiUrls.WidevineLicenceUrl,
                    await CreateLicenseAuthDataAsync(mediaGuid ?? "", videoToken, cancellationToken), _httpClient.Client));
        }

        string? videoPath = null;
        var audioPaths = new List<(string Path, string Lang)>();

        // Download video using HlsDownloader (qma approach). Skipped for additional
        // dubs (audioOnly): the video is downloaded once from the primary version.
        if (chosenVideo != null && !audioOnly)
        {
            var videoOutput = chosenVideo.pssh != null
                ? Path.Combine(tempDir, "video.enc.m4s")
                : Path.Combine(tempDir, "video.m4s");
            videoPath = Path.Combine(tempDir, "video.m4s");

            var videoJson = new Cruncharr.Core.Utils.HLS.M3U8Json
            {
                Segments = chosenVideo.segments?.Cast<dynamic>().ToList() ?? new List<dynamic>()
            };

            var videoDownloader = new Cruncharr.Core.Utils.HLS.HlsDownloader(
                new Cruncharr.Core.Utils.HLS.HlsOptions
                {
                    Output = videoOutput,
                    M3U8Json = videoJson,
                    Threads = config.Download.PartSize > 0 ? config.Download.PartSize : 5,
                    Retries = config.Download.RetryAttempts,
                    Timeout = config.Download.Timeout > 0 ? config.Download.Timeout : 15000,
                    FsRetryTime = config.Download.RetryDelay * 1000
                },
                true, false, config.Download.DownloadMethodeNew,
                _httpClient.Client, config, progress, cancellationToken)
            { Paced = Paced };

            _logger?.LogInformation("Downloading video stream to {Path}", videoOutput);
            var videoResult = await videoDownloader.Download();

            if (!videoResult.Ok)
            {
                throw new Exception("Video track download failed");
            }

            // Decrypt if needed
            if (chosenVideo.pssh != null && _widevine.CanDecrypt)
            {
                var keys = trackKeys.GetValueOrDefault(chosenVideo.pssh) ?? new List<ContentKey>();
                if (keys.Count > 0)
                {
                    await DecryptWithMp4Decrypt(videoOutput, videoPath, keys);
                }
                else
                {
                    _logger?.LogWarning("No decryption keys obtained, video may be unplayable");
                    videoPath = videoOutput; // Return encrypted file path since decryption failed
                }
            }
            else if (chosenVideo.pssh != null)
            {
                videoPath = videoOutput; // Return encrypted file path since we can't decrypt
            }
        }

        // Download audio tracks using HlsDownloader (qma approach)
        if (chosenAudios.Count > 0)
        {
            double audioStartPercent = startPercent + (endPercent - startPercent) * 0.6;
            double audioRange = (endPercent - startPercent) * 0.4;
            double perAudioPercent = audioRange / chosenAudios.Count;

            for (int i = 0; i < chosenAudios.Count; i++)
            {
                var (audioItem, lang) = chosenAudios[i];
                // Crunchyroll's dub manifest labels its audio track with the ORIGINAL locale (ja-JP),
                // not the dub's. So a single-dub download (e.g. user picks English-only) gets its
                // audio downloaded + MUXED as ja-JP even though the content is the English dub. When
                // exactly ONE dub is requested and ONE audio track is chosen (primary OR additional-
                // dub fetch), trust the requested dub locale so the track is labelled correctly.
                // Multi-dub downloads keep their per-track labels (condition requires Count==1).
                if (selectedDubs is { Count: 1 } && !string.IsNullOrEmpty(selectedDubs[0]) && chosenAudios.Count == 1)
                {
                    lang = selectedDubs[0];
                }
                var langCode = (lang ?? "unknown").Replace("-", "").ToLower();
                var audioFileName = chosenAudios.Count(a => a.Item2 == lang) > 1
                    ? $"audio_{langCode}_{i}{audioFileSuffix}.m4s"
                    : $"audio_{langCode}{audioFileSuffix}.m4s";
                var audioEncFileName = chosenAudios.Count(a => a.Item2 == lang) > 1
                    ? $"audio_{langCode}_{i}{audioFileSuffix}.enc.m4s"
                    : $"audio_{langCode}{audioFileSuffix}.enc.m4s";
                var audioOutput = audioItem.pssh != null
                    ? Path.Combine(tempDir, audioEncFileName)
                    : Path.Combine(tempDir, audioFileName);
                var audioFinalPath = Path.Combine(tempDir, audioFileName);

                progress?.Report(new DownloadProgress { State = DownloadState.Downloading, Percent = audioStartPercent + (i * perAudioPercent), Doing = $"Downloading audio ({lang})..." });

                var audioJson = new Cruncharr.Core.Utils.HLS.M3U8Json
                {
                    Segments = audioItem.segments?.Cast<dynamic>().ToList() ?? new List<dynamic>()
                };

                var audioDownloader = new Cruncharr.Core.Utils.HLS.HlsDownloader(
                    new Cruncharr.Core.Utils.HLS.HlsOptions
                    {
                        Output = audioOutput,
                        M3U8Json = audioJson,
                        Threads = config.Download.PartSize > 0 ? config.Download.PartSize : 5,
                        Retries = config.Download.RetryAttempts,
                        Timeout = config.Download.Timeout > 0 ? config.Download.Timeout : 15000,
                        FsRetryTime = config.Download.RetryDelay * 1000
                    },
                    false, true, config.Download.DownloadMethodeNew,
                    _httpClient.Client, config, progress, cancellationToken)
                { Paced = Paced };

                _logger?.LogInformation("Downloading audio stream ({Lang}) to {Path}", lang, audioOutput);
                var audioResult = await audioDownloader.Download();

                if (audioResult.Ok)
                {
                    var audioReturnPath = audioFinalPath;

                    // Decrypt if needed
                    if (audioItem.pssh != null && _widevine.CanDecrypt)
                    {
                        var keys = trackKeys.GetValueOrDefault(audioItem.pssh) ?? new List<ContentKey>();
                        if (keys.Count > 0)
                        {
                            await DecryptWithMp4Decrypt(audioOutput, audioFinalPath, keys);
                        }
                        else
                        {
                            _logger?.LogWarning("No decryption keys obtained for audio, may be unplayable");
                            audioReturnPath = audioOutput; // Return encrypted file path since decryption failed
                        }
                    }
                    else if (audioItem.pssh != null)
                    {
                        audioReturnPath = audioOutput; // Return encrypted file path since we can't decrypt
                    }

                    audioPaths.Add((audioReturnPath, lang ?? "unknown"));
                }
                else
                {
                    _logger?.LogWarning("Audio track download failed for language {Lang}", lang);
                }
            }
        }

        // NOTE: Audio Description (AD) tracks for DASH are handled at the episode preparation level
        // (similar to upstream DownloadMediaList lines 1306-1332). The AD version should be added
        // to episode.Versions before calling DownloadEpisodeAsync. When present in the manifest,
        // they will be downloaded as part of the normal audio track selection above.

        return (videoPath, audioPaths);
    }

    private List<Cruncharr.Core.Utils.Parser.VideoItem> DeduplicateVideoTracks(List<Cruncharr.Core.Utils.Parser.VideoItem> videos)
    {
        return videos
            .GroupBy(v => new { v.quality?.height, WB = WidthBucket(v.quality?.width ?? 0, v.quality?.height ?? 0) })
            .Select(g => g.OrderByDescending(v => v.bandwidth).First())
            .OrderBy(v => v.quality?.height)
            .ThenBy(v => v.bandwidth)
            .ToList();
    }

    // Ported from upstream Helpers.WidthBucket
    // Normalizes widths that are approximately 16:9 to the expected 16:9 width,
    // while keeping non-standard widths as-is. Used for video deduplication.
    private static int WidthBucket(int width, int height)
    {
        if (height == 0) return width;
        int expected = (int)Math.Round(height * 16 / 9.0);
        int tol = Math.Max(8, (int)(expected * 0.02)); // ~2% or >=8 px
        return Math.Abs(width - expected) <= tol ? expected : width;
    }

    private Cruncharr.Core.Utils.Parser.VideoItem? SelectVideoTrackQma(List<Cruncharr.Core.Utils.Parser.VideoItem> videos, string qualityPreference, CruncharrConfig config)
    {
        if (videos.Count == 0) return null;

        var deduped = DeduplicateVideoTracks(videos);

        // [PT] Ported from upstream: Kstream selects specific stream by 1-based index
        if (config.Download.Kstream > 0 && config.Download.Kstream <= deduped.Count)
        {
            var selected = deduped[config.Download.Kstream - 1];
            _logger?.LogInformation("Using Kstream selection: index {Index}, height {Height}, resolution {Resolution}",
                config.Download.Kstream, selected.quality?.height, selected.resolutionText);
            return selected;
        }

        if (string.IsNullOrWhiteSpace(qualityPreference))
        {
            qualityPreference = "best";
        }

        int dedupedCount = deduped.Count;
        int chosenIndex;
        if (qualityPreference == "best")
        {
            chosenIndex = dedupedCount;
        }
        else if (qualityPreference == "worst")
        {
            chosenIndex = 1;
        }
        else
        {
            var heightStr = qualityPreference.Replace("p", "").Trim();
            if (int.TryParse(heightStr, out var targetHeight))
            {
                var matchIndex = deduped.FindIndex(v => v.quality?.height == targetHeight);
                if (matchIndex >= 0)
                {
                    chosenIndex = matchIndex + 1;
                }
                else
                {
                    chosenIndex = dedupedCount;
                }
            }
            else
            {
                chosenIndex = dedupedCount;
            }
        }

        if (chosenIndex > dedupedCount)
        {
            chosenIndex = dedupedCount;
        }

        return deduped[chosenIndex - 1];
    }

    // Ported from upstream CrunchyrollManager.cs DownloadMediaList
    // Selects audio tracks matching configured DubLanguages, deduplicated by language+bandwidth bucket
    private List<(Cruncharr.Core.Utils.Parser.AudioItem Track, string Language)> SelectAudioTracksUpstream(
        List<Cruncharr.Core.Utils.Parser.AudioItem> audioTracks, List<string> languages)
    {
        if (audioTracks.Count == 0 || languages.Count == 0) return [];

        // Upstream deduplication: group by language + bandwidth bucket, pick best in each group
        var deduped = audioTracks
            .Select(a => new
            {
                Item = a,
                Lang = string.IsNullOrWhiteSpace(a.language?.CrLocale) ? "und" : a.language.CrLocale,
                Bucket = SnapToAudioBucket(ToKbps(a.bandwidth))
            })
            .GroupBy(x => new { x.Lang, x.Bucket })
            .Select(g => g.OrderByDescending(x => x.Item.@default)
                .ThenByDescending(x => x.Item.audioSamplingRate)
                .ThenByDescending(x => x.Item.bandwidth)
                .First().Item)
            .ToList();

        // Sort by configured DubLanguages order
        var rank = languages
            .Select((val, i) => new { val, i })
            .ToDictionary(x => x.val.ToLowerInvariant(), x => x.i, StringComparer.OrdinalIgnoreCase);

        var sorted = deduped
            .OrderBy(a =>
            {
                var key = a.language?.CrLocale ?? string.Empty;
                return rank.TryGetValue(key, out var r) ? r : int.MaxValue;
            })
            .ToList();

        // Filter to the REQUESTED languages. Crunchyroll's per-dub DASH manifest frequently
        // bundles the original (ja-JP) audio alongside the dub's audio (e.g. the en-US version
        // manifest carries both en-US@136.119 and ja-JP@136.031). Upstream takes a SINGLE audio
        // track per version's manifest; the previous port returned EVERY track and kept one per
        // language group, so requesting only "en-US" still muxed the Japanese track — and if CR
        // flags it default the player plays Japanese. Keep only tracks whose locale was asked for.
        var requested = new HashSet<string>(
            languages.Where(l => !string.IsNullOrWhiteSpace(l)), StringComparer.OrdinalIgnoreCase);
        var filtered = sorted
            .Where(a => requested.Contains(a.language?.CrLocale ?? "und"))
            .ToList();

        // Fallback: if NOTHING matched, CR mislabelled this dub's audio with the original locale
        // (the known dub-manifest mislabel) so no track carries the requested locale. Return all
        // tracks unchanged so the single-track relabel path (audio loop, selectedDubs Count==1)
        // can still tag it with the requested dub. Only this all-mislabelled case falls through.
        var chosen = filtered.Count > 0 ? filtered : sorted;

        return chosen.Select(a => (a, a.language?.CrLocale ?? "und")).ToList();
    }

    // Ported from upstream Helpers.SnapToAudioBucket
    private static int SnapToAudioBucket(double kbps)
    {
        var buckets = new[] { 32, 64, 96, 128, 160, 192, 256, 320, 500 };
        foreach (var bucket in buckets.OrderBy(b => b))
        {
            if (kbps <= bucket) return bucket;
        }
        return buckets.Last();
    }

    // Ported from upstream Helpers.ToKbps
    private static double ToKbps(long bandwidth) => bandwidth / 1000.0;

    // Ported from upstream DownloadMediaList lines 1874-1895
    // Filters audio tracks by QualityAudio setting (best, worst, or specific bandwidth)
    private List<(Cruncharr.Core.Utils.Parser.AudioItem Track, string Language)> FilterAudioByQuality(
        List<(Cruncharr.Core.Utils.Parser.AudioItem Track, string Language)> audioTracks, string qualityPreference)
    {
        if (audioTracks.Count == 0) return audioTracks;

        // Group by language
        var grouped = audioTracks.GroupBy(a => a.Language).ToList();
        var result = new List<(Cruncharr.Core.Utils.Parser.AudioItem Track, string Language)>();

        foreach (var group in grouped)
        {
            var tracks = group.OrderBy(a => a.Track.bandwidth).ToList();

            int chosenIndex;
            if (qualityPreference == "best")
            {
                chosenIndex = tracks.Count - 1; // Last = highest bandwidth
            }
            else if (qualityPreference == "worst")
            {
                chosenIndex = 0; // First = lowest bandwidth
            }
            else
            {
                // Try to match specific quality (e.g., "128kB/s" or bucket string)
                var matchIndex = tracks.FindIndex(a =>
                    a.Track.resolutionTextSnap?.Equals(qualityPreference, StringComparison.OrdinalIgnoreCase) == true ||
                    a.Track.resolutionText?.Equals(qualityPreference, StringComparison.OrdinalIgnoreCase) == true);
                if (matchIndex >= 0)
                {
                    chosenIndex = matchIndex;
                }
                else
                {
                    chosenIndex = tracks.Count - 1; // Fallback to best
                }
            }

            if (chosenIndex >= 0 && chosenIndex < tracks.Count)
            {
                result.Add(tracks[chosenIndex]);
                _logger?.LogInformation("QualityAudio [{Quality}]: Selected {Bandwidth}kbps for {Language}",
                    qualityPreference, ToKbps(tracks[chosenIndex].Track.bandwidth), group.Key);
            }
        }

        return result;
    }

    private async Task DecryptWithMp4Decrypt(string inputPath, string outputPath, List<ContentKey> keys)
    {
        keys = GetContentKeys(keys);
        if (keys.Count == 0) return;

        // Find decryptor tool (prefer shaka-packager, fallback to mp4decrypt)
        string? decryptToolPath;
        bool useShaka = false;

        var mp4decryptPath = FindExecutable("mp4decrypt");
        var shakaPath = FindExecutable("shaka-packager");

        if (shakaPath != null)
        {
            decryptToolPath = shakaPath;
            useShaka = true;
        }
        else if (mp4decryptPath != null)
        {
            decryptToolPath = mp4decryptPath;
        }
        else
        {
            _logger?.LogError("No decryptor found (mp4decrypt or shaka-packager). Cannot decrypt {Input}", inputPath);
            return;
        }

        _logger?.LogInformation("Decrypting {Input} -> {Output} using {Tool}", inputPath, outputPath, useShaka ? "shaka-packager" : "mp4decrypt");

        if (useShaka)
        {
            var shakaKeys = BuildShakaKeysParam(keys);
            var streamType = inputPath.Contains("audio") ? "audio" : "video";
            var args = new List<string>{
                $"input=\"{inputPath}\",stream={streamType},output=\"{outputPath}\"",
                shakaKeys
            };
            await RunProcessAsync(decryptToolPath!, args, CancellationToken.None);
        }
        else
        {
            var args = new List<string> { "--show-progress" };
            foreach (var key in keys)
            {
                args.Add("--key");
                args.Add($"{FormatKey(key.KeyID)}:{FormatKey(key.Bytes)}");
            }
            args.Add(inputPath);
            args.Add(outputPath);
            await RunProcessAsync(decryptToolPath!, args, CancellationToken.None);
        }

        if (File.Exists(outputPath))
        {
            _logger?.LogInformation("Decryption complete: {Output}", outputPath);
            // Clean up encrypted file
            try
            {
                File.Delete(inputPath);
                File.Delete(inputPath + ".resume");
            }
            catch
            {
                // Ignore cleanup errors
            }
        }
        else
        {
            _logger?.LogError("Decryption failed for {Input} - output not found", inputPath);
        }
    }

    private async Task<List<string>> DecryptFilesAsync(List<string> encryptedFiles, List<ContentKey> keys, CancellationToken cancellationToken)
    {
        keys = GetContentKeys(keys);
        var decryptedFiles = new List<string>();

        // Find decryptor tool
        string? decryptToolPath;
        bool useShaka = false;

        // Check for mp4decrypt first, then shaka-packager
        var mp4decryptPath = FindExecutable("mp4decrypt");
        var shakaPath = FindExecutable("shaka-packager");

        if (shakaPath != null)
        {
            decryptToolPath = shakaPath;
            useShaka = true;
        }
        else if (mp4decryptPath != null)
        {
            decryptToolPath = mp4decryptPath;
        }
        else
        {
            _logger?.LogWarning("No decryptor found (mp4decrypt or shaka-packager). Files remain encrypted.");
            return encryptedFiles;
        }

        foreach (var file in encryptedFiles)
        {
            // Skip files that are already decrypted (no .enc extension)
            if (!file.Contains(".enc"))
            {
                _logger?.LogDebug("Skipping already-decrypted file: {File}", file);
                decryptedFiles.Add(file);
                continue;
            }

            var decryptedPath = Path.Combine(Path.GetDirectoryName(file)!, Path.GetFileNameWithoutExtension(file).Replace(".enc", "") + Path.GetExtension(file));
            _logger?.LogInformation("Decrypting {File} -> {DecryptedPath}", file, decryptedPath);

            if (useShaka)
            {
                // Shaka-packager command
                var shakaKeys = BuildShakaKeysParam(keys);
                var streamType = file.Contains("audio") ? "audio" : "video";
                var args = new List<string>{
                    $"input=\"{file}\",stream={streamType},output=\"{decryptedPath}\"",
                    shakaKeys
                };

                _logger?.LogInformation("Running shaka-packager: {Args}", RedactContentKeys(string.Join(" ", args)));
                await RunProcessAsync(decryptToolPath!, args, cancellationToken);
            }
            else
            {
                // mp4decrypt command
                var args = new List<string> { "--show-progress" };
                foreach (var key in keys)
                {
                    args.Add("--key");
                    args.Add($"{FormatKey(key.KeyID)}:{FormatKey(key.Bytes)}");
                }
                args.Add(file);
                args.Add(decryptedPath);

                _logger?.LogInformation("Running mp4decrypt with {KeyCount} keys", keys.Count);
                await RunProcessAsync(decryptToolPath!, args, cancellationToken);
            }

            if (File.Exists(decryptedPath))
            {
                _logger?.LogInformation("Decryption successful: {DecryptedPath}", decryptedPath);
                decryptedFiles.Add(decryptedPath);
                // Clean up encrypted file
                try
                {
                    File.Delete(file);
                }
                catch
                {
                    // Ignore cleanup errors
                }
            }
            else
            {
                _logger?.LogError("Decryption failed for {File} - output not found", file);
                decryptedFiles.Add(file);
            }
        }

        return decryptedFiles;
    }

    internal static List<ContentKey> GetContentKeys(List<ContentKey> keys)
    {
        var contentKeys = keys
            .Where(key => string.Equals(key.Type, "Content", StringComparison.OrdinalIgnoreCase))
            .ToList();
        return contentKeys.Count > 0 ? contentKeys : keys;
    }

    private static string BuildShakaKeysParam(List<ContentKey> keys) =>
        "--enable_raw_key_decryption " + string.Join(" ",
            GetContentKeys(keys).Select(k => $"--keys key_id={FormatKey(k.KeyID)}:key={FormatKey(k.Bytes)}"));

    private static string FormatKey(byte[] keyBytes) =>
        BitConverter.ToString(keyBytes).Replace("-", "").ToLower();

    private static readonly System.Text.RegularExpressions.Regex ContentKeyPattern = new(
        @"(?<=(?:^|\s)--key\s+[0-9A-Fa-f]+:)[0-9A-Fa-f]+|(?<=\bkey=)[0-9A-Fa-f]+",
        System.Text.RegularExpressions.RegexOptions.Compiled);

    /// <summary>
    /// Masks DRM content keys (mp4decrypt <c>--key KID:KEY</c>, shaka <c>key=KEY</c>) before a
    /// command line is logged. The key ID stays visible for troubleshooting.
    /// </summary>
    internal static string RedactContentKeys(string commandLine) =>
        string.IsNullOrEmpty(commandLine) ? commandLine : ContentKeyPattern.Replace(commandLine, "[redacted]");

    private static string EscapeProcessArgument(string arg)
    {
        if (string.IsNullOrEmpty(arg)) return "";
        if (!arg.Contains(' ') && !arg.Contains('"') && !arg.Contains('\\')) return arg;
        return "\"" + arg.Replace("\\", "\\\\").Replace("\"", "\\\"") + "\"";
    }

    private async Task RunProcessAsync(string executable, List<string> args, CancellationToken cancellationToken)
    {
        var startInfo = new ProcessStartInfo
        {
            FileName = executable,
            Arguments = string.Join(" ", args.Select(EscapeProcessArgument)),
            RedirectStandardOutput = true,
            RedirectStandardError = true,
            UseShellExecute = false,
            CreateNoWindow = true
        };

        _logger?.LogDebug("Running: {Executable} {Args}", executable, RedactContentKeys(startInfo.Arguments));

        using var process = Process.Start(startInfo);
        if (process == null)
        {
            _logger?.LogError("Failed to start process: {Executable}", executable);
            return;
        }
        ProcessPriority.Lower(process);

        // Read stdout/stderr concurrently to avoid deadlocks on full buffers
        var outputTask = process.StandardOutput.ReadToEndAsync(cancellationToken);
        var errorTask = process.StandardError.ReadToEndAsync(cancellationToken);

        // Kill the child on cancellation — WaitForExitAsync alone only abandons the wait,
        // leaving ffmpeg/decrypt running orphaned after a queue-item cancel.
        await using var killRegistration = cancellationToken.Register(() =>
        {
            try { if (!process.HasExited) process.Kill(true); } catch { /* ignored */ }
        });

        await process.WaitForExitAsync(cancellationToken);

        var output = await outputTask;
        var error = await errorTask;

        if (process.ExitCode != 0)
        {
            _logger?.LogError("Process failed with exit code {ExitCode}: {Error}", process.ExitCode, error);
            if (!string.IsNullOrEmpty(output))
            {
                _logger?.LogError("Process output: {Output}", output);
            }
        }
        else
        {
            if (!string.IsNullOrEmpty(output))
            {
                _logger?.LogDebug("Process output: {Output}", output);
            }
            if (!string.IsNullOrEmpty(error))
            {
                _logger?.LogDebug("Process stderr: {Error}", error);
            }
        }
    }

    private string? FindExecutable(string name)
    {
        var paths = Environment.GetEnvironmentVariable("PATH")?.Split(Path.PathSeparator) ?? Array.Empty<string>();
        foreach (var path in paths)
        {
            var fullPath = Path.Combine(path, name);
            if (File.Exists(fullPath)) return fullPath;

            // Windows
            if (File.Exists(fullPath + ".exe")) return fullPath + ".exe";
        }
        return null;
    }

    private static bool IsHlsUrl(string? url)
    {
        if (string.IsNullOrEmpty(url)) return false;
        return url.Contains(".m3u8") || url.Contains("/hls/");
    }

    private async Task<(bool Ok, PartsData Parts)> DownloadHlsStreamAsync(string playlistUrl, string outputPath, bool isVideo, bool isAudio, CruncharrConfig config, IProgress<DownloadProgress>? progress, double startPercent, double endPercent, CancellationToken cancellationToken)
    {
        try
        {
            // Download playlist
            var request = new HttpRequestMessage(HttpMethod.Get, playlistUrl);
            var (isOk, content, _) = await _httpClient.SendRequestAsync(request);
            if (!isOk || string.IsNullOrEmpty(content))
            {
                _logger?.LogError("Failed to download HLS playlist from {Url}", playlistUrl);
                return (false, new PartsData());
            }

            // Parse playlist
            var m3u8 = M3u8MediaPlaylistParser.Parse(content, playlistUrl);

            var segments = m3u8.Segments as List<dynamic>;
            if (segments == null || segments.Count == 0)
            {
                _logger?.LogWarning("No segments found in HLS playlist");
                return (false, new PartsData());
            }

            int segmentCount = segments.Count;
            _logger?.LogInformation("HLS playlist has {Count} segments", segmentCount);

            // Download with HlsDownloader
            var options = new HlsOptions
            {
                M3U8Json = m3u8,
                Output = outputPath,
                Threads = config.Download.PartSize,
                Retries = config.Download.RetryAttempts,
                BaseUrl = playlistUrl,
                Timeout = config.Download.Timeout > 0 ? config.Download.Timeout : 15000,
                FsRetryTime = config.Download.RetryDelay * 1000,
                Override = config.Download.ForceOverride ? "Y" : "N"
            };

            var downloader = new HlsDownloader(options, isVideo, isAudio, config.Download.DownloadMethodeNew, _httpClient.Client, config,
                new Progress<DownloadProgress>(p =>
                {
                    if (progress != null && p.Percent > 0)
                    {
                        var overallPercent = startPercent + (p.Percent / 100.0) * (endPercent - startPercent);
                        progress.Report(new DownloadProgress
                        {
                            State = p.State,
                            Percent = overallPercent,
                            Doing = p.Doing,
                            DownloadSpeedBytes = p.DownloadSpeedBytes
                        });
                    }
                }), cancellationToken)
            { Paced = Paced };

            return await downloader.Download();
        }
        catch (Exception ex)
        {
            _logger?.LogError(ex, "HLS download failed for {Url}", playlistUrl);
            return (false, new PartsData());
        }
    }
}

public class PlaybackData
{
    public string? VideoUrl { get; set; }
    public string? AudioUrl { get; set; }
    public string? Pssh { get; set; }
    public string? VideoToken { get; set; }
    public List<SubtitleInfo>? Subtitles { get; set; }
    public Dictionary<string, HardSub>? HardSubs { get; set; }
    public bool IsHardsubbed { get; set; }
    public string? HardsubLang { get; set; }
}

/// <summary>The tracks of one episode, ready to be put into a file.</summary>
public sealed record LoadedTracks(
    IReadOnlyList<(string Path, string Lang)> Videos,
    IReadOnlyList<(string Path, string Lang)> Audio,
    IReadOnlyList<SubtitleInfo> Subtitles);

public class SubtitleInfo
{
    public string Lang { get; set; } = "";
    public string Url { get; set; } = "";
    public string Format { get; set; } = "vtt";
    // Closed Caption track (from playStream.Captions, not Subtitles).
    public bool IsCC { get; set; } = false;
    // Audio locale of the playback VERSION this subtitle came from. Upstream classifies a
    // subtitle as "signs" per version (sub locale == that version's audio locale), NOT
    // against the set of downloaded dubs: the full en-US dialogue track lives on the ja-JP
    // original version, while the en-US dub version only carries an en-US signs/songs track.
    // Without the origin, a merged sub pool misclassifies the full dialogue track as signs
    // and IncludeSignsSubs=false drops every subtitle (seen live).
    public string? SourceAudioLocale { get; set; }
}
