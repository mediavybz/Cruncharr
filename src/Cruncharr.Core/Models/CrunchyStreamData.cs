namespace Cruncharr.Core.Models;

/// <summary>What Crunchyroll answers to a playback request.</summary>
public class CrunchyStreamData
{
    public string? AudioLocale { get; set; }
    public Dictionary<string, Caption>? Captions { get; set; }
    public Dictionary<string, HardSub>? HardSubs { get; set; }
    public Dictionary<string, SubtitleStream>? Subtitles { get; set; }
    public string? Token { get; set; }
    public string? Url { get; set; }
}

public class Caption
{
    public string? Format { get; set; }
    public string? Language { get; set; }
    public string? Url { get; set; }
}

public class HardSub
{
    public string? Hlang { get; set; }
    public string? Url { get; set; }
}

public class SubtitleStream
{
    public string? Format { get; set; }
    public string? Url { get; set; }
}
