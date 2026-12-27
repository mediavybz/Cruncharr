using System.Dynamic;
using Cruncharr.Core.Utils;
using Cruncharr.Core.Utils.Parser;
using Cruncharr.Core.Utils.Parser.Segments;

namespace Cruncharr.Core.Tests;

public class ManifestParserTests
{
    [Fact]
    public void PsshEncoding_AcceptsByteArraysAndIndexedDictionaries()
    {
        Assert.Equal("AQID", MpdParser.EncodePssh(new byte[] { 1, 2, 3 }));
        Assert.Equal("AQID", MpdParser.EncodePssh(new Dictionary<string, object>
        {
            ["2"] = 3,
            ["0"] = 1,
            ["1"] = 2
        }));
    }

    [Fact]
    public void ParserMerge_IncludesAnonymousObjectMembers()
    {
        dynamic inherited = new ExpandoObject();
        inherited.timescale = 1000;

        var merged = (IDictionary<string, object>)Cruncharr.Core.Utils.Parser.Utils.ObjectUtilities.MergeExpandoObjects(
            inherited,
            new { duration = 5000, sourceURL = "init.mp4" });

        Assert.Equal(1000, merged["timescale"]);
        Assert.Equal(5000, merged["duration"]);
        Assert.Equal("init.mp4", merged["sourceURL"]);
    }

    [Fact]
    public void SegmentUrl_UsesLowercaseByteRangeAndSafeResolution()
    {
        dynamic input = new ExpandoObject();
        input.baseUrl = "https://cdn.example.test/video/manifest.mpd";
        input.source = "segment.m4s";
        input.range = "10-19";

        var segment = (IDictionary<string, object>)UrlType.UrlTypeToSegment(input);

        Assert.Equal("https://cdn.example.test/video/segment.m4s", segment["resolvedUri"]);
        Assert.True(segment.ContainsKey("byterange"));
        Assert.False(segment.ContainsKey("ByteRange"));
        Assert.Equal("relative.m4s", UrlUtils.ResolveUrl(string.Empty, "relative.m4s"));
    }

    [Fact]
    public void DurationParser_ReturnsFlatSegmentsAndTrimsTheLastDuration()
    {
        dynamic attributes = new ExpandoObject();
        attributes.type = "static";
        attributes.timescale = 1;
        attributes.duration = 5d;
        attributes.periodDuration = 12d;
        attributes.periodStart = 0d;
        attributes.startNumber = 1;

        var segments = DurationTimeParser.ParseByDuration(attributes);

        Assert.Equal(3, segments.Count);
        Assert.Equal(1, (int)segments[0].number);
        Assert.Equal(3, (int)segments[2].number);
        Assert.Equal(2d, (double)segments[2].duration);
    }

    [Fact]
    public void TimelineParser_ExpandsNegativeRepeatUntilTheNextTimelineEntry()
    {
        dynamic attributes = new ExpandoObject();
        attributes.type = "static";
        attributes.timescale = 1L;
        attributes.sourceDuration = 20d;
        attributes.periodStart = 0d;
        attributes.startNumber = 1;
        attributes.media = "segment-$Number$.m4s";

        dynamic first = new ExpandoObject();
        first.t = 0L;
        first.d = 5L;
        first.r = -1;
        dynamic second = new ExpandoObject();
        second.t = 15L;
        second.d = 5L;
        second.r = 0;

        List<dynamic> segments = TimelineTimeParser.ParseByTimeline(
            attributes,
            new List<dynamic> { first, second });

        Assert.Equal(4, segments.Count);
        Assert.Equal(new long[] { 0L, 5L, 10L, 15L }, segments.Select(segment => (long)segment.time));
    }

    [Fact]
    public async Task MpdParser_ParsesStaticSegmentTemplateEndToEnd()
    {
        const string manifest = """
            <MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static" mediaPresentationDuration="PT12S">
              <Period duration="PT12S">
                <AdaptationSet contentType="video" mimeType="video/mp4">
                  <Representation id="video-1" bandwidth="1000000" width="1280" height="720"
                                  codecs="avc1.4d401f">
                    <BaseURL>https://cdn.example.test/video/</BaseURL>
                    <SegmentTemplate timescale="1" duration="5" startNumber="1"
                                     initialization="init.mp4" media="segment-$Number$.m4s" />
                  </Representation>
                </AdaptationSet>
                <AdaptationSet contentType="audio" mimeType="audio/mp4" lang="en-US">
                  <Representation id="audio-1" bandwidth="128000" codecs="mp4a.40.2"
                                  audioSamplingRate="48000">
                    <BaseURL>https://cdn.example.test/audio/</BaseURL>
                    <SegmentTemplate timescale="1" duration="5" startNumber="1"
                                     initialization="init.mp4" media="segment-$Number$.m4s" />
                  </Representation>
                </AdaptationSet>
              </Period>
            </MPD>
            """;

        var parsed = await MpdParser.Parse(manifest, null, null, new HttpClient());

        var server = Assert.Single(parsed.Data).Value;
        var playlist = Assert.Single(server.video!);
        Assert.Equal(3, playlist.segments.Count);
        Assert.Equal("https://cdn.example.test/video/segment-1.m4s", playlist.segments[0].uri);
        Assert.Equal(2d, playlist.segments[2].duration);
    }
}
