using Newtonsoft.Json;

namespace Cruncharr.Core.Models;

// CR may send null for value-type fields; ignore them so one null never throws away the response.
[JsonObject(ItemNullValueHandling = NullValueHandling.Ignore)]
public class StreamError
{
    [JsonProperty("error")]
    public string? Error { get; set; }

    [JsonProperty("reason")]
    public string? Reason { get; set; }

    [JsonProperty("activeStreams")]
    public List<ActiveStream> ActiveStreams { get; set; } = new();

    [JsonIgnore]
    public string? RawJson { get; set; }

    public static StreamError? FromJson(string json)
    {
        try
        {
            var error = JsonConvert.DeserializeObject<StreamError>(json);
            if (error != null)
            {
                error.RawJson = json;
            }
            return error;
        }
        catch
        {
            return null;
        }
    }

    public bool IsTooManyActiveStreamsError()
    {
        return Error is "TOO_MANY_ACTIVE_STREAMS" or "TOO_MANY_CONCURRENT_STREAMS";
    }

    public bool IsPlaybackRateLimitError()
    {
        return Error?.Contains("4294") == true || RawJson?.Contains("4294") == true;
    }

    /// <summary>
    /// Whether Crunchyroll wants fewer requests. A server in front of it says so with the plain
    /// status 429 and a text that is not its own error format.
    /// </summary>
    public static bool IsRateLimited(string httpError, StreamError? error) =>
        error?.IsTooManyActiveStreamsError() != true &&
        (error?.IsPlaybackRateLimitError() == true || httpError.Contains("429"));

    public bool IsMaturityRatingError()
    {
        return Error?.Contains("Account maturity rating is lower than video rating") == true ||
               RawJson?.Contains("Account maturity rating is lower than video rating") == true;
    }
}

[JsonObject(ItemNullValueHandling = NullValueHandling.Ignore)]
public class ActiveStream
{
    [JsonProperty("token")]
    public string Token { get; set; } = "";

    [JsonProperty("contentId")]
    public string ContentId { get; set; } = "";
}
