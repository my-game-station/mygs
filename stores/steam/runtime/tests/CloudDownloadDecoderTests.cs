using System.IO.Compression;
using System.Text;

internal static class CloudDownloadDecoderTests
{
    public static async Task<int> Run()
    {
        int passed = 0;
        byte[] payload = Encoding.UTF8.GetBytes(new string('s', 8192));
        async Task Check(string name, Func<Task> test) { await test(); Console.WriteLine("PASS " + name); passed++; }
        byte[] Zip(int entries, string name = "save.dat")
        {
            using MemoryStream wire = new();
            using (ZipArchive archive = new(wire, ZipArchiveMode.Create, true))
                for (int i = 0; i < entries; i++) { using Stream entry = archive.CreateEntry(name + i).Open(); entry.Write(payload); }
            return wire.ToArray();
        }
        byte[] Compress(bool gzip)
        {
            using MemoryStream wire = new();
            using (Stream encoder = gzip ? new GZipStream(wire, CompressionLevel.Optimal, true)
                : new ZLibStream(wire, CompressionLevel.Optimal, true)) encoder.Write(payload);
            return wire.ToArray();
        }
        async Task Decoded(byte[] data, string format, long? rawSize = null)
        {
            using MemoryStream input = new(data), output = new();
            string actual = await CloudDownloadDecoder.Copy(input, output, data.Length, rawSize ?? payload.Length, CancellationToken.None);
            if (actual != format || !output.ToArray().SequenceEqual(payload)) throw new Exception("Decoded payload mismatch");
        }
        async Task Refused(byte[] data, long rawSize, long? wireSize = null)
        {
            using MemoryStream input = new(data), output = new();
            try { await CloudDownloadDecoder.Copy(input, output, wireSize ?? data.Length, rawSize, CancellationToken.None); }
            catch (InvalidDataException) { return; }
            throw new Exception("Expected invalid compressed payload refusal");
        }
        await Check("raw Cloud payload is unchanged", () => Decoded(payload, "raw"));
        await Check("Steam single-entry ZIP is decoded", () => Decoded(Zip(1), "zip"));
        await Check("ZIP entry names are never filesystem extraction paths", () => Decoded(Zip(1, "../../owner-save"), "zip"));
        await Check("gzip remains supported", () => Decoded(Compress(true), "gzip"));
        await Check("zlib remains supported", () => Decoded(Compress(false), "zlib"));
        await Check("multiple ZIP entries are refused", () => Refused(Zip(2), payload.Length));
        await Check("empty ZIP is refused", () => Refused(Zip(0), payload.Length));
        await Check("ZIP expansion beyond expected size is refused", () => Refused(Zip(1), 32));
        await Check("ZIP raw size mismatch is refused", () => Refused(Zip(1), payload.Length + 1));
        await Check("unknown compressed format is refused", () => Refused([1, 2, 3, 4], payload.Length));
        await Check("wire size mismatch is refused", () => Refused(Zip(1), payload.Length, 1));
        await Check("truncated ZIP is refused", () => Refused(Zip(1)[..12], payload.Length));
        await Check("cancelled decode remains cancelled", async () => {
            using MemoryStream input = new(payload), output = new();
            try { await CloudDownloadDecoder.Copy(input, output, payload.Length, payload.Length, new CancellationToken(true)); }
            catch (OperationCanceledException) { return; }
            throw new Exception("Expected cancellation");
        });
        return passed;
    }
}
