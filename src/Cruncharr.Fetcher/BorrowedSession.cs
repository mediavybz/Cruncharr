using Cruncharr.Core.Models;
using Cruncharr.Core.Services;
using Cruncharr.Core.Utils;

namespace Cruncharr.Fetcher;

internal sealed record Access(string? AccessToken, string? AccountId, string Endpoint, string UserAgent);

/// <summary>
/// The sign-in of the Rust app. Only that app renews it, because every renewal makes the earlier
/// refresh token invalid. This program asks for a token whenever it is about to use one.
/// </summary>
internal sealed class BorrowedSession(Channel channel, HttpClientWrapper http) : ICrunchyrollAuthService
{
    private readonly SemaphoreSlim _asking = new(1, 1);

    public CrToken? Token { get; private set; }
    // The Rust app only places an order for an account that may download.
    public CrProfile Profile { get; } = new() { HasPremium = true };
    public CrMultiProfile MultiProfile { get; } = new();
    public Subscription? Subscription => null;
    public bool IsAuthenticated => Token?.access_token != null;
    public string? SessionError { get; private set; }
    public HttpClientWrapper HttpClient => http;
    public CrAuthSettings AuthSettings => StreamEndpoint;
    public CrAuthSettings StreamEndpoint { get; private set; } = new();
    public CrAuthSettings StreamEndpointSecondary => StreamEndpoint;
    public CrunchyrollEndpoints EndpointEnum => CrunchyrollEndpoints.Unknown;
    public string? LastProfileSwitchError => null;

    public Task<bool> AuthenticateAsync(bool useBetaApi, CancellationToken cancellationToken = default) =>
        RefreshTokenAsync(useBetaApi, cancellationToken);

    public async Task<bool> RefreshTokenAsync(bool useBetaApi, CancellationToken cancellationToken = default, bool force = false)
    {
        await _asking.WaitAsync(cancellationToken);
        try
        {
            channel.Write(new { NeedsToken = true });
            var access = await channel.ReadAsync<Access>(cancellationToken);
            if (string.IsNullOrEmpty(access.AccessToken))
            {
                SessionError = "Cruncharr has no usable sign-in right now";
                Token = null;
                return false;
            }
            SessionError = null;
            Token = new CrToken { access_token = access.AccessToken, account_id = access.AccountId };
            StreamEndpoint = new CrAuthSettings { Endpoint = access.Endpoint, UserAgent = access.UserAgent };
            return true;
        }
        finally
        {
            _asking.Release();
        }
    }

    public void Init() { }
    public void LoadToken() { }
    public void SaveToken() { }

    // Signing in and out is up to the Rust app.
    public Task<bool> LoginAsync(string email, string password, bool useBetaApi, CancellationToken cancellationToken = default) => throw NotHere();
    public Task<bool> LoginWithTokenAsync(bool useBetaApi, CancellationToken cancellationToken = default) => throw NotHere();
    public Task LogoutAsync() => throw NotHere();
    public Task GetMultiProfileAsync(bool useBetaApi, CancellationToken cancellationToken = default) => throw NotHere();
    public Task<bool> ChangeProfileAsync(string profileId, bool useBetaApi, string? pin = null, CancellationToken cancellationToken = default) => throw NotHere();
    public Task AuthAnonymousAsync(bool useBetaApi, CancellationToken cancellationToken = default) => throw NotHere();
    public Task AuthAnonymousFoxyAsync(bool useBetaApi, CancellationToken cancellationToken = default) => throw NotHere();
    public Task<bool> CheckStreamEndpointUpdateAsync(CancellationToken cancellationToken = default) => throw NotHere();
    public Task<bool> UpdateAuthCredentialsAsync(CancellationToken cancellationToken = default) => throw NotHere();
    public void DeleteToken() => throw NotHere();
    public Task<string> GetBase64EncodedTokenAsync(CancellationToken cancellationToken = default) => throw NotHere();

    private static NotSupportedException NotHere() => new("The Rust app manages the sign-in.");
}
