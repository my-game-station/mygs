using System.Runtime.InteropServices;
using System.Text;

// MIT OpenSteamworks 1.2.2 cpp/include/steamclient/IClientRemoteStorage.h documents this
// signature. The generated C# interface leaves it unknown. Only the startup-pinned
// Valve core's remote-storage object may be passed here. This operation is read-only.
internal sealed class NativeCloudPathResolver(nint instance)
{
    [UnmanagedFunctionPointer(CallingConvention.Cdecl)]
    [return: MarshalAs(UnmanagedType.I1)]
    internal delegate bool ResolvePath(nint self, uint app, int root,
        [MarshalAs(UnmanagedType.LPUTF8Str)] string relative, nint destination, uint capacity);

    [UnmanagedFunctionPointer(CallingConvention.Cdecl)]
    [return: MarshalAs(UnmanagedType.I1)]
    internal delegate bool GetQuota(nint self, uint app, out ulong total, out ulong available);

    public (ulong Total, ulong Available)? Quota(uint app)
    {
        if (instance == 0) return null;
        nint table = Marshal.ReadIntPtr(instance);
        if (table == 0) return null;
        nint entry = Marshal.ReadIntPtr(table, 20 * nint.Size);
        if (entry == 0) return null;
        GetQuota call = Marshal.GetDelegateForFunctionPointer<GetQuota>(entry);
        return call(instance, app, out ulong total, out ulong available) ? (total, available) : null;
    }

    public string? Resolve(uint app, int root, string relative)
    {
        if (instance == 0 || relative.Contains('\0')) return null;
        nint table = Marshal.ReadIntPtr(instance);
        if (table == 0) return null;
        nint entry = Marshal.ReadIntPtr(table, 67 * nint.Size);
        if (entry == 0) return null;
        ResolvePath call = Marshal.GetDelegateForFunctionPointer<ResolvePath>(entry);
        const int capacity = 4096;
        nint buffer = Marshal.AllocHGlobal(capacity);
        try
        {
            // Poison the whole buffer so an unterminated native result cannot be accepted.
            byte[] data = Enumerable.Repeat((byte)0xff, capacity).ToArray();
            Marshal.Copy(data, 0, buffer, capacity);
            if (!call(instance, app, root, relative, buffer, capacity)) return null;
            Marshal.Copy(buffer, data, 0, capacity);
            int end = Array.IndexOf(data, (byte)0);
            if (end <= 0) return null;
            try { return new UTF8Encoding(false, true).GetString(data, 0, end); }
            catch (DecoderFallbackException) { return null; }
        }
        finally { Marshal.FreeHGlobal(buffer); }
    }
}
