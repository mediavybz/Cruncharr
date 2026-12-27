using Cruncharr.Core.Models;
using Cruncharr.Core.Services;

namespace Cruncharr.Core.Tests;

public class SpeedLimitTests
{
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
