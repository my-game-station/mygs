using System.IO.Compression;

// Steam compresses individual Cloud objects as a single-entry ZIP. Decode streams
// only: archive entry names never select a filesystem destination. The caller also
// verifies the uncompressed SHA-1 and remote version before publishing a snapshot.
internal static class CloudDownloadDecoder
{
    private const long MaxBytes = 256L * 1024 * 1024;

    public static async Task<string> Copy(Stream wire, Stream destination, long wireSize, long rawSize, CancellationToken token)
    {
        token.ThrowIfCancellationRequested();
        if (wireSize < 0 || rawSize < 0 || wireSize > MaxBytes || rawSize > MaxBytes
            || !wire.CanRead || !wire.CanSeek || wire.Position != 0 || wire.Length != wireSize)
            throw new InvalidDataException("Invalid Cloud payload bounds");
        if (wireSize == rawSize)
        {
            await CopyExact(wire, destination, rawSize, token);
            return "raw";
        }
        byte[] prefix = new byte[4];
        int available = (int)Math.Min(prefix.Length, wireSize);
        await wire.ReadExactlyAsync(prefix.AsMemory(0, available), token);
        wire.Position = 0;
        if (available == 4 && prefix[0] == 0x50 && prefix[1] == 0x4b && prefix[2] == 3 && prefix[3] == 4)
        {
            using ZipArchive archive = new(wire, ZipArchiveMode.Read, leaveOpen: true);
            if (archive.Entries.Count != 1 || archive.Entries[0].Length != rawSize)
                throw new InvalidDataException("Cloud ZIP must contain one bounded file");
            using Stream decoded = archive.Entries[0].Open();
            await CopyExact(decoded, destination, rawSize, token);
            return "zip";
        }
        if (available >= 2 && prefix[0] == 0x1f && prefix[1] == 0x8b)
        {
            using GZipStream decoded = new(wire, CompressionMode.Decompress, leaveOpen: true);
            await CopyExact(decoded, destination, rawSize, token);
            return "gzip";
        }
        if (available >= 2 && (prefix[0] & 15) == 8 && ((prefix[0] << 8) + prefix[1]) % 31 == 0)
        {
            using ZLibStream decoded = new(wire, CompressionMode.Decompress, leaveOpen: true);
            await CopyExact(decoded, destination, rawSize, token);
            return "zlib";
        }
        throw new InvalidDataException("Unsupported Cloud compression format");
    }

    private static async Task CopyExact(Stream input, Stream output, long expected, CancellationToken token)
    {
        byte[] buffer = new byte[64 * 1024];
        long copied = 0;
        int count;
        while ((count = await input.ReadAsync(buffer, token)) != 0)
        {
            if (count > expected - copied) throw new InvalidDataException("Cloud payload exceeds expected size");
            await output.WriteAsync(buffer.AsMemory(0, count), token);
            copied += count;
        }
        if (copied != expected) throw new InvalidDataException("Cloud payload size mismatch");
    }
}
