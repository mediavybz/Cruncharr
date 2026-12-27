using Cruncharr.Core.Models;
using Cruncharr.Core.Services;

namespace Cruncharr.Fetcher;

internal sealed record Access(string? AccessToken, string? AccountId, string Endpoint, string UserAgent);

/// <summary>
/// The sign-in of the Rust app. Only that app renews it, because every renewal makes the earlier
/// refresh token invalid. This program asks for a token whenever it is about to use one.
/// </summary>
internal sealed class BorrowedSession(Channel channel) : ICrunchyrollSession
{
    private readonly SemaphoreSlim _asking = new(1, 1);

    public CrToken? Token { get; private set; }
    public string? SessionError { get; private set; }
    public CrAuthSettings StreamEndpoint { get; private set; } = new();

    public async Task<bool> RefreshTokenAsync(bool useBetaApi, CancellationToken cancellationToken = default)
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
}
