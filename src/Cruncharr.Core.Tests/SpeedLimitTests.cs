using Cruncharr.Core.Models;
using Cruncharr.Core.Services;
using Cruncharr.Core.Utils.HLS;

namespace Cruncharr.Core.Tests;

public class SpeedLimitTests
{
    [Fact]
    public void AllConnectionsTogetherStayWithinTheLimit()
    {
        var pacer = new Pacer();
        var now = new DateTime(2026, 1, 1, 0, 0, 0, DateTimeKind.Utc);
        // Three connections receive 100 KB each at the same moment, with 100 KB/s for all.
        var waits = Enumerable.Range(0, 3).Select(_ => pacer.Reserve(100 * 1024, 100, now).TotalSeconds);
        Assert.Equal([1.0, 2.0, 3.0], waits);
        // Time that was not used is not made up for.
        Assert.Equal(1.0, pacer.Reserve(100 * 1024, 100, now.AddSeconds(60)).TotalSeconds);
    }

    [Fact]
    public async Task ALimitedStreamTakesItsTime()
    {
        var content = new byte[100 * 1024];
        Random.Shared.NextBytes(content);
        await using var limited = new ThrottledStream(new MemoryStream(content), 200);
        var received = new MemoryStream();
        var started = DateTime.UtcNow;
        await limited.CopyToAsync(received);
        Assert.Equal(content, received.ToArray());
        Assert.InRange((DateTime.UtcNow - started).TotalSeconds, 0.45, 5);
    }

    [Theory]
    [InlineData("Response status code does not indicate success: 429 (Too Many Requests).", "error code: 1015", true)]
    [InlineData("Response status code does not indicate success: 429 (Too Many Requests).", "", true)]
    [InlineData("Response status code does not indicate success: 420.", """{"error":"4294"}""", true)]
    [InlineData("Response status code does not indicate success: 429 (Too Many Requests).", """{"error":"TOO_MANY_ACTIVE_STREAMS"}""", false)]
    [InlineData("Response status code does not indicate success: 403 (Forbidden).", """{"error":"no"}""", false)]
    public void APlain429IsARateLimitToo(string httpError, string content, bool expected) =>
        Assert.Equal(expected, StreamError.IsRateLimited(httpError, StreamError.FromJson(content)));

    [Theory]
    [InlineData("90", 90)]
    [InlineData("Thu, 01 Jan 2026 00:02:00 GMT", 120)]
    [InlineData("Wed, 31 Dec 2025 23:00:00 GMT", 0)]
    [InlineData("Fri, 31 Dec 9999 23:59:59 GMT", int.MaxValue / 1000)]
    [InlineData("soon", null)]
    public void TheTimeToWaitCanBeADate(string retryAfter, int? seconds) =>
        Assert.Equal(seconds, TrackLoader.SecondsToWait(retryAfter, new DateTimeOffset(2026, 1, 1, 0, 0, 0, TimeSpan.Zero)));
}
