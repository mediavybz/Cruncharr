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
    private readonly SemaphoreSlim _asking = new(1, 1);

    /// <summary>One question at a time, because the answers do not say what they belong to.</summary>
    public async Task<T> AskAsync<T>(object question)
    {
        await _asking.WaitAsync();
        try
        {
            Write(question);
            return await ReadAsync<T>();
        }
        finally
        {
            _asking.Release();
        }
    }

    public async Task<T> ReadAsync<T>()
    {
        var line = await input.ReadLineAsync()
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
