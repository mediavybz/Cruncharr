using Cruncharr.Core.Models;
using Cruncharr.Core.Services;

namespace Cruncharr.Core.Tests;

/// <summary>Begins with the first token and gives the next one at every renewal.</summary>
internal sealed class FakeSession(params string[] tokens) : ICrunchyrollSession
{
    private readonly Queue<string> _next = new(tokens.Skip(1));

    public CrToken? Token { get; private set; } = new() { access_token = tokens[0] };
    public string? SessionError => null;
    public CrAuthSettings StreamEndpoint { get; } = new();

    public Task<bool> RefreshTokenAsync(bool useBetaApi, CancellationToken cancellationToken = default)
    {
        if (_next.TryDequeue(out var token)) Token = new CrToken { access_token = token };
        return Task.FromResult(true);
    }
}
