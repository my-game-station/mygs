using System.Net;
using System.Net.Sockets;

internal static class CloudDownloadTransportTests
{
    public static async Task<int> Run()
    {
        int passed = 0;
        async Task Check(string name, Func<Task> test) { await test(); Console.WriteLine("PASS " + name); passed++; }
        foreach (string value in new[] { "8.8.8.8", "1.1.1.1", "52.94.0.10", "2606:4700:4700::1111", "2001:4860:4860::8888", "64:ff9b::808:808" })
            await Check("public Cloud address " + value, () => {
                if (!CloudDownloadTransport.IsPublic(IPAddress.Parse(value))) throw new Exception("Public address refused");
                return Task.CompletedTask;
            });
        foreach (string value in new[] { "0.0.0.0", "10.0.0.1", "100.100.100.200", "127.0.0.1", "169.254.169.254", "172.16.0.1", "192.168.1.1", "192.0.2.1", "198.18.0.1", "198.51.100.1", "203.0.113.1", "224.0.0.1", "255.255.255.255", "::", "::1", "::ffff:127.0.0.1", "fe80::1", "fec0::1", "fd00::1", "ff02::1", "2001:db8::1", "2002:7f00:1::1", "2001::1", "64:ff9b::7f00:1", "3fff::1", "2001:4860:4860::8888%1" })
            await Check("private or special Cloud address refused " + value, () => {
                if (CloudDownloadTransport.IsPublic(IPAddress.Parse(value))) throw new Exception("Nonpublic address accepted");
                return Task.CompletedTask;
            });
        await Check("Cloud socket connects to one validated DNS snapshot", async () => {
            int resolves = 0, connects = 0; IPAddress address = IPAddress.Parse("8.8.8.8");
            using Stream result = await CloudDownloadTransport.Connect("cm-authorized.example", 443,
                (_, _) => { resolves++; return Task.FromResult(new[] { address }); },
                (actual, port, _) => { connects++; if (!actual.Equals(address) || port != 443) throw new Exception("Address changed"); return ValueTask.FromResult<Stream>(new MemoryStream()); }, CancellationToken.None);
            if (resolves != 1 || connects != 1) throw new Exception("Unexpected DNS or connect count");
        });
        await Check("mixed public and private DNS cannot reach a socket", async () => {
            int connects = 0;
            try {
                using Stream result = await CloudDownloadTransport.Connect("cm-authorized.example", 443,
                    (_, _) => Task.FromResult(new[] { IPAddress.Parse("8.8.8.8"), IPAddress.Loopback }),
                    (_, _, _) => { connects++; return ValueTask.FromResult<Stream>(new MemoryStream()); }, CancellationToken.None);
            } catch (HttpRequestException) { if (connects == 0) return; }
            throw new Exception("Private address reached connect");
        });
        await Check("non-HTTPS port is refused before DNS", async () => {
            int resolves = 0;
            try {
                using Stream result = await CloudDownloadTransport.Connect("cm-authorized.example", 80,
                    (_, _) => { resolves++; return Task.FromResult(new[] { IPAddress.Parse("8.8.8.8") }); },
                    (_, _, _) => ValueTask.FromResult<Stream>(new MemoryStream()), CancellationToken.None);
            } catch (HttpRequestException) { if (resolves == 0) return; }
            throw new Exception("Invalid port reached DNS");
        });
        await Check("public address fallback does not re-resolve DNS", async () => {
            int resolves = 0, connects = 0;
            using Stream result = await CloudDownloadTransport.Connect("cm-authorized.example", 443,
                (_, _) => { resolves++; return Task.FromResult(new[] { IPAddress.Parse("8.8.8.8"), IPAddress.Parse("1.1.1.1") }); },
                (_, _, _) => { if (++connects == 1) throw new SocketException((int)SocketError.HostUnreachable); return ValueTask.FromResult<Stream>(new MemoryStream()); }, CancellationToken.None);
            if (resolves != 1 || connects != 2) throw new Exception("Unexpected fallback");
        });
        await Check("cancelled Cloud connection never resolves DNS", async () => {
            int resolves = 0;
            try {
                using Stream result = await CloudDownloadTransport.Connect("cm-authorized.example", 443,
                    (_, _) => { resolves++; return Task.FromResult(new[] { IPAddress.Parse("8.8.8.8") }); },
                    (_, _, _) => ValueTask.FromResult<Stream>(new MemoryStream()), new CancellationToken(true));
            } catch (OperationCanceledException) { if (resolves == 0) return; }
            throw new Exception("Cancelled connection reached DNS");
        });
        return passed;
    }
}
