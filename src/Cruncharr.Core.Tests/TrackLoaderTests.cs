using System.Net;
using Cruncharr.Core.Configuration;
using Cruncharr.Core.Models;
using Cruncharr.Core.Services;
using Cruncharr.Core.Utils;

namespace Cruncharr.Core.Tests;

/// <summary>Loads whole episodes without copy protection from a stand-in for Crunchyroll.</summary>
public sealed class TrackLoaderTests : IDisposable
{
    private readonly DirectoryInfo _folder = Directory.CreateTempSubdirectory("cruncharr-tracks-");
    private readonly FakeCrunchyroll _service = new();
    private readonly CruncharrConfig _config = new();

    public void Dispose() => _folder.Delete(recursive: true);

    [Fact]
    public async Task AnEpisodeWithTwoDubsAndADescriptionIsLoaded()
    {
        _config.Download.DownloadDescriptionAudio = true;
        var tracks = await Load(["en-US", "ja-JP"], ["en-US", "de-DE"]);

        Assert.Equal([("video.m4s", "en-US")], Named(tracks.Videos));
        Assert.Equal(
            [("audio_enus.m4s", "en-US"), ("audio_jajp.m4s", "ja-JP"), ("audio_enus_ad.m4s", "en-US")],
            Named(tracks.Audio));
        Assert.Equal("video of DUB", Content(tracks.Videos[0].Path));
        Assert.Equal(["sound of DUB", "sound of ORIGINAL", "sound of SPOKEN"], tracks.Audio.Select(audio => Content(audio.Path)));
        // The signs of the dub, and the full dialogue and German of the original version.
        Assert.Equal(
            [("en-US", "en-US"), ("en-US", "ja-JP"), ("de-DE", "ja-JP")],
            tracks.Subtitles.Select(subtitle => (subtitle.Lang, subtitle.SourceAudioLocale)));
        Assert.Equal(["DUB", "ORIGINAL", "SPOKEN"], _service.Played);
        Assert.Equal(_service.Played, _service.Released);
    }

    [Fact]
    public async Task ASingleDubGetsItsSubtitlesFromTheOriginalVersion()
    {
        var tracks = await Load(["en-US"], ["en-US"]);
        Assert.Equal([("audio_enus.m4s", "en-US")], Named(tracks.Audio));
        Assert.Contains(tracks.Subtitles, subtitle => subtitle.Lang == "en-US" && subtitle.SourceAudioLocale == "ja-JP");
        Assert.Equal(["DUB", "ORIGINAL"], _service.Played);
    }

    [Theory]
    [InlineData(true, "none")]
    [InlineData(false, "none")]
    [InlineData(true, "en-US")]
    public async Task WithoutWantedSubtitlesTheOriginalVersionIsNotAskedFor(bool skipSubs, string subtitles)
    {
        _config.Download.SkipSubs = skipSubs;
        await Load(["en-US"], [subtitles]);
        Assert.Equal(["DUB"], _service.Played);
    }

    [Fact]
    public async Task OnlyTheVideoIsLoadedIfThatIsWanted()
    {
        _config.Download.SkipSubs = true;
        (int, int)? chosen = null;
        var tracks = await Load(["en-US", "ja-JP"], [], (width, height) => chosen = (width, height));
        Assert.Equal((1280, 720), chosen);
        Assert.Equal(2, tracks.Audio.Count);

        _config.Download.NoAudio = true;
        _service.Played.Clear();
        await Load(["en-US", "ja-JP"], []);
        Assert.Equal(["DUB"], _service.Played);
    }

    [Fact]
    public async Task ARefusalSaysWhetherAnotherAttemptMakesSense()
    {
        _service.Refusal = """{"error":"Account maturity rating is lower than video rating"}""";
        var error = await Assert.ThrowsAsync<DownloadException>(() => Load(["en-US"], []));
        Assert.False(DownloadException.MayWorkLater(error));

        _service.Refusal = """{"error":"Something else"}""";
        error = await Assert.ThrowsAsync<DownloadException>(() => Load(["en-US"], []));
        Assert.True(DownloadException.MayWorkLater(error));
    }

    private async Task<LoadedTracks> Load(List<string> dubs, List<string> subtitles, Action<int, int>? videoChosen = null)
    {
        var episode = new EpisodeInfo
        {
            AudioLocale = dubs[0],
            SelectedDubs = dubs,
            SelectedSubs = subtitles,
            Versions =
            [
                new EpisodeVersion { AudioLocale = "en-US", Guid = "episode:DUB" },
                new EpisodeVersion { AudioLocale = "ja-JP", Guid = "episode:ORIGINAL", Original = true },
                new EpisodeVersion { AudioLocale = "en-US", Guid = "episode:SPOKEN", Roles = ["description"] }
            ]
        };
        using var http = new HttpClientWrapper(_config, transport: _service);
        var loader = new TrackLoader(new FakeSession("token"), http) { VideoChosen = videoChosen };
        return await loader.LoadAsync(episode, "DUB", _folder.FullName, _config, null, TestContext.Current.CancellationToken);
    }

    private static IEnumerable<(string, string)> Named(IEnumerable<(string Path, string Lang)> tracks) =>
        tracks.Select(track => (Path.GetFileName(track.Path), track.Lang));

    /// <summary>Without the beginning that every stand-in track has.</summary>
    private static string Content(string path) => File.ReadAllText(path).Replace("init ", "");

    private sealed class FakeCrunchyroll : HttpMessageHandler
    {
        public List<string> Played { get; } = [];
        public List<string> Released { get; } = [];
        public string? Refusal { get; set; }

        protected override Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken cancellationToken)
        {
            var path = request.RequestUri!.AbsolutePath.Trim('/').Split('/');
            Assert.Equal("Bearer token", request.RequestUri.Host == "cdn.example.test" ? "Bearer token" : request.Headers.Authorization?.ToString());
            var (status, answer) = path switch
            {
                ["v3", _, .., "play"] when Refusal != null => (HttpStatusCode.Forbidden, Refusal),
                ["v3", var id, .., "play"] => (HttpStatusCode.OK, Play(id)),
                ["v1", "token", var id, "lock", "inactive"] => (HttpStatusCode.OK, Release(id)),
                [var id, "manifest.mpd"] => (HttpStatusCode.OK, Manifest(id)),
                [_, _, "init.mp4"] => (HttpStatusCode.OK, "init "),
                [var id, var kind, "segment-1.m4s"] => (HttpStatusCode.OK, $"{kind} of {id}"),
                _ => (HttpStatusCode.NotFound, "")
            };
            return Task.FromResult(new HttpResponseMessage(status) { Content = new StringContent(answer) });
        }

        private string Release(string id)
        {
            Released.Add(id);
            return "";
        }

        private string Play(string id)
        {
            Played.Add(id);
            var (locale, subtitles) = id == "ORIGINAL"
                ? ("ja-JP", """{"en-US":{"format":"ass","url":"https://cdn.example.test/full"},"de-DE":{"format":"ass","url":"https://cdn.example.test/german"}}""")
                : ("en-US", """{"en-US":{"format":"ass","url":"https://cdn.example.test/signs"}}""");
            return $$"""{"audioLocale":"{{locale}}","token":"lock","url":"https://cdn.example.test/{{id}}/manifest.mpd","subtitles":{{subtitles}}}""";
        }

        private static string Manifest(string id) => $"""
            <MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static" mediaPresentationDuration="PT5S">
              <Period duration="PT5S">
                <AdaptationSet contentType="video" mimeType="video/mp4">
                  <Representation id="v" bandwidth="1000000" width="1280" height="720" codecs="avc1.4d401f">
                    <BaseURL>https://cdn.example.test/{id}/video/</BaseURL>
                    <SegmentTemplate timescale="1" duration="5" startNumber="1" initialization="init.mp4" media="segment-$Number$.m4s" />
                  </Representation>
                </AdaptationSet>
                <AdaptationSet contentType="audio" mimeType="audio/mp4" lang="{(id == "ORIGINAL" ? "ja-JP" : "en-US")}">
                  <Representation id="a" bandwidth="128000" codecs="mp4a.40.2" audioSamplingRate="48000">
                    <BaseURL>https://cdn.example.test/{id}/sound/</BaseURL>
                    <SegmentTemplate timescale="1" duration="5" startNumber="1" initialization="init.mp4" media="segment-$Number$.m4s" />
                  </Representation>
                </AdaptationSet>
              </Period>
            </MPD>
            """;
    }
}
