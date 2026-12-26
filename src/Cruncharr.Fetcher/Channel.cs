using Newtonsoft.Json;
using Newtonsoft.Json.Serialization;

namespace Cruncharr.Fetcher;

/// <summary>
/// Talks to the Rust app: one JSON object per line, orders and tokens come in, progress and
/// results go out.
/// </summary>
internal sealed class Channel(TextReader input, TextWriter output)
{
    private static readonly JsonSerializerSettings Format = new()
    {
        ContractResolver = new CamelCasePropertyNamesContractResolver
        {
            NamingStrategy = new CamelCaseNamingStrategy { ProcessDictionaryKeys = false }
        }
    };
    private readonly object _writing = new();

    public async Task<T> ReadAsync<T>(CancellationToken cancellationToken)
    {
        var line = await input.ReadLineAsync(cancellationToken)
            ?? throw new EndOfStreamException("Cruncharr has closed the connection.");
        return JsonConvert.DeserializeObject<T>(line, Format)
            ?? throw new InvalidDataException("Cruncharr sent an empty message.");
    }

    public void Write(object message)
    {
        var line = JsonConvert.SerializeObject(message, Format);
        lock (_writing)
        {
            output.WriteLine(line);
            output.Flush();
        }
    }
}
