namespace Cruncharr.Core.Utils.Parser;

/// <summary>
/// An episode can begin with a few seconds that advertise something else. The manifest has them as
/// a period of their own, either with other tracks or as another part of the same ones.
/// </summary>
internal static class OpeningPromo
{
    private const double LongestShareOfEpisode = 0.1;

    public static List<T> LeaveOut<T>(List<T> tracks) where T : PlaylistItem
    {
        foreach (var track in tracks)
        {
            // Each part has its own initialization. Short parts after the episode belong to it.
            var parts = track.segments.GroupBy(segment => segment.map.uri).ToList();
            var isShort = ShortBeside(parts);
            var promos = parts.TakeWhile(part => isShort(part)).Select(part => part.Key).ToHashSet();
            track.segments = track.segments.Where(segment => !promos.Contains(segment.map.uri)).ToList();
        }
        var isShortTrack = ShortBeside(tracks.Select(track => track.segments));
        return tracks.Where(track => !isShortTrack(track.segments)).ToList();
    }

    private static Func<IEnumerable<Segment>, bool> ShortBeside(IEnumerable<IEnumerable<Segment>> all)
    {
        double Length(IEnumerable<Segment> segments) => segments.Sum(segment => segment.duration);
        var longest = all.Select(Length).DefaultIfEmpty().Max();
        return segments => Length(segments) < longest * LongestShareOfEpisode;
    }
}
