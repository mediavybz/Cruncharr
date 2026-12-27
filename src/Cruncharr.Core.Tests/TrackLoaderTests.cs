using System.Collections.Concurrent;
using System.Diagnostics;
using System.Net;
using Cruncharr.Core.Configuration;
using Cruncharr.Core.Models;
using Cruncharr.Core.Services;
using Cruncharr.Core.Utils;
using Cruncharr.Core.Utils.HLS;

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
    public async Task AnOpeningPromoIsNotTakenForTheEpisode()
    {
        string[] promos =
        [
            FakeCrunchyroll.Period(5, "PROMO", trackPrefix: "better-", quality: 9),
            FakeCrunchyroll.Period(5, "DUB", filePrefix: "promo-")
        ];
        foreach (var promo in promos)
        {
            _service.Promo = promo;
            var tracks = await Load(["en-US"], []);
            Assert.Equal("video of DUB", Content(tracks.Videos[0].Path));
            Assert.Equal("sound of DUB", Content(Assert.Single(tracks.Audio).Path));
        }
    }

    [Fact]
    public async Task AShortPartAfterTheEpisodeIsKept()
    {
        _service.Ending = FakeCrunchyroll.Period(5, "DUB", filePrefix: "ending-");
        var tracks = await Load(["en-US"], []);
        Assert.Equal("video of DUBvideo of DUB", Content(tracks.Videos[0].Path));
    }

    [Fact]
    public async Task EveryConnectionKeepsToThePaceItIsTold()
    {
        var received = new ConcurrentBag<int>();
        var sinceLast = new Stopwatch();
        Task<Pace> Paced(int bytes, int limit)
        {
            received.Add(bytes);
            sinceLast.Restart();
            return Task.FromResult(new Pace(limit, bytes > 0 ? 0.2 : 0));
        }

        var tracks = await Load(["en-US"], [], paced: bytes => Paced(bytes, 1));
        Assert.True(sinceLast.ElapsedMilliseconds >= 190, "it did not wait");
        Assert.Equal("video of DUB", Content(tracks.Videos[0].Path));
        string[] files = [tracks.Videos[0].Path, tracks.Audio[0].Path];
        Assert.Equal(files.Sum(file => new FileInfo(file).Length), received.Sum());

        received.Clear();
        await Load(["en-US"], [], paced: bytes => Paced(bytes, 0));
        Assert.Equal(0, received.Sum());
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

    private async Task<LoadedTracks> Load(List<string> dubs, List<string> subtitles, Action<int, int>? videoChosen = null, Func<int, Task<Pace>>? paced = null)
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
        var loader = new TrackLoader(new FakeSession("token"), http)
        {
            VideoChosen = videoChosen,
            Paced = paced ?? (_ => Task.FromResult(Pace.Unlimited))
        };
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
        /// <summary>A period before the episode.</summary>
        public string Promo { get; set; } = "";
        /// <summary>A period after the episode.</summary>
        public string Ending { get; set; } = "";

        protected override Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken cancellationToken)
        {
            var address = request.RequestUri!;
            if (address.Host != "cdn.example.test") Assert.Equal("Bearer token", request.Headers.Authorization?.ToString());
            var path = address.AbsolutePath.Trim('/').Split('/');
            var isRefused = path[0] == "v3" && Refusal != null;
            var answer = path[0] switch
            {
                "v3" => Refusal ?? Play(path[1]),
                "v1" => Release(path[2]),
                _ when path[^1] == "manifest.mpd" => Manifest(path[0]),
                _ when path[^1] == "init.mp4" => "init ",
                _ => $"{path[1]} of {path[0]}"
            };
            return Task.FromResult(new HttpResponseMessage(isRefused ? HttpStatusCode.Forbidden : HttpStatusCode.OK)
            {
                Content = new StringContent(answer)
            });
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

        private string Manifest(string id) => $"""
            <MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static">
              {Promo}
              {Period(60, id)}
              {Ending}
            </MPD>
            """;

        public static string Period(int seconds, string id, string trackPrefix = "", string filePrefix = "", int quality = 1)
        {
            var files = $"""<SegmentTemplate timescale="1" duration="{seconds}" startNumber="1" initialization="{filePrefix}init.mp4" media="{filePrefix}segment-$Number$.m4s" />""";
            return $"""
                <Period duration="PT{seconds}S">
                  <AdaptationSet contentType="video" mimeType="video/mp4">
                    <Representation id="{trackPrefix}v" bandwidth="{quality}000000" width="1280" height="720" codecs="avc1.4d401f">
                      <BaseURL>https://cdn.example.test/{id}/video/</BaseURL>
                      {files}
                    </Representation>
                  </AdaptationSet>
                  <AdaptationSet contentType="audio" mimeType="audio/mp4" lang="{(id == "ORIGINAL" ? "ja-JP" : "en-US")}">
                    <Representation id="{trackPrefix}a" bandwidth="{quality}28000" codecs="mp4a.40.2" audioSamplingRate="48000">
                      <BaseURL>https://cdn.example.test/{id}/sound/</BaseURL>
                      {files}
                    </Representation>
                  </AdaptationSet>
                </Period>
                """;
        }
    }
}
