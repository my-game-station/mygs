using System.Net;
using System.Net.Sockets;

// The authenticated Steam CM authorizes the object and hostname. Pin the actual
// connection to one validated DNS snapshot, so rebinding cannot reach private services.
// SocketsHttpHandler retains the original DNS hostname for TLS verification/SNI.
internal static class CloudDownloadTransport
{
    public static ValueTask<Stream> Connect(SocketsHttpConnectionContext context, CancellationToken token)
        => Connect(context.DnsEndPoint.Host, context.DnsEndPoint.Port,
            (host, cancellation) => Dns.GetHostAddressesAsync(host, cancellation), ConnectSocket, token);

    internal static async ValueTask<Stream> Connect(string host, int port,
        Func<string, CancellationToken, Task<IPAddress[]>> resolve,
        Func<IPAddress, int, CancellationToken, ValueTask<Stream>> connect, CancellationToken token)
    {
        token.ThrowIfCancellationRequested();
        if (port != 443) throw Refused();
        IPAddress[] addresses = (await resolve(host, token))
            .Select(address => address.IsIPv4MappedToIPv6 ? address.MapToIPv4() : address).Distinct().ToArray();
        if (addresses.Length is 0 or > 64 || addresses.Any(address => !IsPublic(address))) throw Refused();
        Exception? last = null;
        foreach (IPAddress address in addresses)
        {
            token.ThrowIfCancellationRequested();
            try { return await connect(address, port, token); }
            catch (Exception failure) when (failure is SocketException or IOException) { last = failure; }
        }
        throw new HttpRequestException(HttpRequestError.ConnectionError, "Cloud endpoint connection failed", last);
    }

    private static async ValueTask<Stream> ConnectSocket(IPAddress address, int port, CancellationToken token)
    {
        Socket socket = new(address.AddressFamily, SocketType.Stream, ProtocolType.Tcp);
        try
        {
            await socket.ConnectAsync(new IPEndPoint(address, port), token);
            return new NetworkStream(socket, ownsSocket: true);
        }
        catch { socket.Dispose(); throw; }
    }

    private static HttpRequestException Refused()
        => new(HttpRequestError.ConnectionError, "Cloud endpoint must use public HTTPS addresses");

    internal static bool IsPublic(IPAddress address)
    {
        if (address.IsIPv4MappedToIPv6) address = address.MapToIPv4();
        byte[] b = address.GetAddressBytes();
        if (address.AddressFamily == AddressFamily.InterNetwork)
        {
            return b[0] is not (0 or 10 or 127) && b[0] < 224
                && !(b[0] == 100 && b[1] is >= 64 and <= 127)
                && !(b[0] == 169 && b[1] == 254)
                && !(b[0] == 172 && b[1] is >= 16 and <= 31)
                && !(b[0] == 192 && (b[1] == 168 || b[1] == 0 && b[2] is 0 or 2 || b[1] == 88 && b[2] == 99))
                && !(b[0] == 198 && (b[1] is 18 or 19 || b[1] == 51 && b[2] == 100))
                && !(b[0] == 203 && b[1] == 0 && b[2] == 113);
        }
        if (address.AddressFamily != AddressFamily.InterNetworkV6 || address.ScopeId != 0) return false;
        // The well-known NAT64 prefix is safe only when its embedded IPv4 is public.
        if (b[0] == 0 && b[1] == 0x64 && b[2] == 0xff && b[3] == 0x9b && b.Skip(4).Take(8).All(value => value == 0))
            return IsPublic(new IPAddress(b.AsSpan(12, 4)));
        return (b[0] & 0xe0) == 0x20
            && !(b[0] == 0x20 && b[1] == 1 && b[2] < 2) // IETF protocol assignments, including Teredo.
            && !(b[0] == 0x20 && b[1] == 1 && b[2] == 0x0d && b[3] == 0xb8)
            && !(b[0] == 0x20 && b[1] == 2) // 6to4 can encode private IPv4 destinations.
            && !(b[0] == 0x3f && b[1] == 0xff); // Documentation addresses.
    }
}
