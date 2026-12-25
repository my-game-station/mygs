using System.Buffers.Binary;

// Measured on Steam build 1745623383 (commits 1b2a233db, df7602a13); static evidence shows the same
// layout in 1792618285. OpenSteamworks 1.2.2's managed callback attributes use a different private
// callback base. No build number gates it: a payload is accepted only with exactly this size and a
// plausible result, and the coordinator accepts it only for the requested app and direction. Any other
// layout never completes a request, so the sync fails and the game falls back.
// No payload bytes or SDK text are retained.
internal static class CloudCompletionCallback
{
    internal sealed record Observation(int CallbackId, uint AppId, int Result, int FileCount, string Direction)
    {
        public bool Succeeded => Result == 1;
    }

    public static Observation? Decode(int callbackId, ReadOnlySpan<byte> data)
    {
        if (callbackId is not (1250001 or 1250002) || data.Length != 12)
            return null;
        uint app = BinaryPrimitives.ReadUInt32LittleEndian(data);
        int result = BinaryPrimitives.ReadInt32LittleEndian(data[4..]);
        int count = BinaryPrimitives.ReadInt32LittleEndian(data[8..]);
        if (app == 0 || result is < 1 or > 1024 || count is < 0 or > 4096) return null;
        return new(callbackId, app, result, count, callbackId == 1250001 ? "download" : "upload");
    }
}
