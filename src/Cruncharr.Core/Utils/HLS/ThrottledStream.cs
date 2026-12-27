namespace Cruncharr.Core.Utils.HLS;

/// <summary>Spreads what all connections of this program receive evenly over time.</summary>
internal sealed class Pacer
{
    private readonly object _lock = new();
    private DateTime _free;

    /// <summary>How long to wait after receiving these bytes to stay within the limit.</summary>
    public TimeSpan Reserve(int bytes, int limitKbPerSecond, DateTime now)
    {
        lock (_lock)
        {
            if (_free < now) _free = now;
            _free += TimeSpan.FromSeconds(bytes / (limitKbPerSecond * 1024.0));
            return _free - now;
        }
    }
}

/// <summary>Reads another stream no faster than the limit, which all of these share.</summary>
public class ThrottledStream(Stream baseStream, int limitKbPerSecond = 0) : Stream
{
    private static readonly Pacer Pacer = new();

    public override bool CanRead => baseStream.CanRead;
    public override bool CanSeek => false;
    public override bool CanWrite => false;
    public override long Length => baseStream.Length;

    public override long Position
    {
        get => baseStream.Position;
        set => throw new NotSupportedException();
    }

    public override int Read(byte[] buffer, int offset, int count)
    {
        var received = baseStream.Read(buffer, offset, AtOnce(count));
        if (limitKbPerSecond > 0) Thread.Sleep(Pacer.Reserve(received, limitKbPerSecond, DateTime.UtcNow));
        return received;
    }

    public override async ValueTask<int> ReadAsync(Memory<byte> buffer, CancellationToken cancellationToken = default)
    {
        var received = await baseStream.ReadAsync(buffer[..AtOnce(buffer.Length)], cancellationToken);
        if (limitKbPerSecond > 0) await Task.Delay(Pacer.Reserve(received, limitKbPerSecond, DateTime.UtcNow), cancellationToken);
        return received;
    }

    // Small portions, so that no connection has to wait so long that it looks stalled.
    private int AtOnce(int count) => limitKbPerSecond > 0 ? Math.Min(count, Math.Max(1, limitKbPerSecond * 1024 / 10)) : count;

    public override void Flush() => baseStream.Flush();
    public override long Seek(long offset, SeekOrigin origin) => throw new NotSupportedException();
    public override void SetLength(long value) => throw new NotSupportedException();
    public override void Write(byte[] buffer, int offset, int count) => throw new NotSupportedException();

    protected override void Dispose(bool disposing)
    {
        if (disposing) baseStream.Dispose();
        base.Dispose(disposing);
    }
}
