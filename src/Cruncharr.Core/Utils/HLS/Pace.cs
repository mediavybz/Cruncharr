namespace Cruncharr.Core.Utils.HLS;

/// <summary>How fast to go on after a part was received. All downloads can share one speed limit, so the Rust app decides.</summary>
/// <param name="LimitKbPerSecond">0 without a limit.</param>
public sealed record Pace(int LimitKbPerSecond, double WaitSeconds)
{
    public static readonly Pace Unlimited = new(0, 0);

    /// <summary>Small portions, so that all connections get their share.</summary>
    public int Portion(int most) => LimitKbPerSecond > 0 ? Math.Min(most, Math.Max(1, LimitKbPerSecond * 1024 / 10)) : most;
}
