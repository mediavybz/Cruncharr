namespace Cruncharr.Core.Utils;

// Lists the video and audio tracks of a DASH manifest
public class DashDownloader
{
    public static async Task<DashManifest> ParseManifestAsync(string manifestXml, string manifestUrl, HttpClient httpClient)
    {
        // Use the ported MpdParser and convert to DashManifest format
        var parsed = await Cruncharr.Core.Utils.Parser.MpdParser.Parse(manifestXml, null, manifestUrl, httpClient);
        return ConvertToDashManifest(parsed);
    }

    private static DashManifest ConvertToDashManifest(Cruncharr.Core.Utils.Parser.MPDParsed parsed)
    {
        var manifest = new DashManifest();

        foreach (var serverData in parsed.Data.Values)
        {
            // Convert video playlists
            if (serverData.video != null)
            {
                foreach (var vp in serverData.video)
                {
                    var track = new DashTrack
                    {
                        Id = $"video_{vp.bandwidth}",
                        Type = "video",
                        Bandwidth = vp.bandwidth,
                        Width = vp.quality?.width,
                        Height = vp.quality?.height,
                        Codecs = vp.codecs ?? "",
                        Pssh = vp.pssh,
                        BaseUrl = ""
                    };

                    if (vp.segments != null && vp.segments.Count > 0)
                    {
                        // Extract init segment from first segment's map
                        var firstSeg = vp.segments[0];
                        if (firstSeg.map != null && !string.IsNullOrEmpty(firstSeg.map.uri))
                        {
                            track.InitSegment = new DashSegment
                            {
                                Url = firstSeg.map.uri,
                                StartByte = firstSeg.map.byteRange?.Offset,
                                EndByte = firstSeg.map.byteRange != null
                                    ? firstSeg.map.byteRange.Offset + firstSeg.map.byteRange.Length - 1
                                    : null
                            };
                        }

                        foreach (var seg in vp.segments)
                        {
                            track.Segments.Add(new DashSegment
                            {
                                Url = seg.uri,
                                Duration = seg.duration,
                                StartByte = seg.byteRange?.Offset,
                                EndByte = seg.byteRange != null
                                    ? seg.byteRange.Offset + seg.byteRange.Length - 1
                                    : null
                            });
                        }
                    }

                    manifest.VideoTracks.Add(track);
                }
            }

            // Convert audio playlists
            if (serverData.audio != null)
            {
                foreach (var ap in serverData.audio)
                {
                    var roleValue = ObjectUtilities.GetMemberValue(ap, "attributes") != null
                        ? ObjectUtilities.GetMemberValue(ObjectUtilities.GetMemberValue(ap, "attributes"), "role")?.ToString()
                        : null;
                    var track = new DashTrack
                    {
                        Id = $"audio_{ap.language?.CrLocale ?? "unknown"}_{ap.bandwidth}",
                        Type = "audio",
                        Bandwidth = ap.bandwidth,
                        Language = ap.language?.CrLocale,
                        Pssh = ap.pssh,
                        Role = roleValue,
                        BaseUrl = ""
                    };

                    if (ap.segments != null && ap.segments.Count > 0)
                    {
                        // Extract init segment from first segment's map
                        var firstSeg = ap.segments[0];
                        if (firstSeg.map != null && !string.IsNullOrEmpty(firstSeg.map.uri))
                        {
                            track.InitSegment = new DashSegment
                            {
                                Url = firstSeg.map.uri,
                                StartByte = firstSeg.map.byteRange?.Offset,
                                EndByte = firstSeg.map.byteRange != null
                                    ? firstSeg.map.byteRange.Offset + firstSeg.map.byteRange.Length - 1
                                    : null
                            };
                        }

                        foreach (var seg in ap.segments)
                        {
                            track.Segments.Add(new DashSegment
                            {
                                Url = seg.uri,
                                Duration = seg.duration,
                                StartByte = seg.byteRange?.Offset,
                                EndByte = seg.byteRange != null
                                    ? seg.byteRange.Offset + seg.byteRange.Length - 1
                                    : null
                            });
                        }
                    }

                    manifest.AudioTracks.Add(track);
                }
            }
        }

        return manifest;
    }
}

public class DashManifest
{
    public List<DashTrack> VideoTracks { get; set; } = new();
    public List<DashTrack> AudioTracks { get; set; } = new();
}

public class DashTrack
{
    public string Id { get; set; } = "";
    public string Type { get; set; } = "";
    public int Bandwidth { get; set; }
    public int? Width { get; set; }
    public int? Height { get; set; }
    public string Codecs { get; set; } = "";
    public string? Language { get; set; }
    public string? Pssh { get; set; }
    public string? Role { get; set; }
    public List<DashSegment> Segments { get; set; } = new();
    public DashSegment? InitSegment { get; set; }
    public string BaseUrl { get; set; } = "";
}

public class DashSegment
{
    public string Url { get; set; } = "";
    public long? StartByte { get; set; }
    public long? EndByte { get; set; }
    public double Duration { get; set; }
}


