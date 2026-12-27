using Cruncharr.Core.Models;

namespace Cruncharr.Core.Services;

/// <summary>The sign-in that tracks are loaded with.</summary>
public interface ICrunchyrollSession
{
    CrToken? Token { get; }
    /// <summary>Why there is no token.</summary>
    string? SessionError { get; }
    /// <summary>The kind of device that the token was made for.</summary>
    CrAuthSettings StreamEndpoint { get; }
    Task<bool> RefreshTokenAsync(bool useBetaApi, CancellationToken cancellationToken = default);
}
