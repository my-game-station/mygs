using System.Security.Cryptography;
using System.Text.Json;

// Runs before loading the native core. The private supervisor pins these manifest bytes
// to its archived versions; this verifies that local progress survived helper restart.
internal static class StartupBaseline
{
    private const int MaxManifestBytes = 32 * 1024 * 1024;
    private sealed record Entry(string Side, string Name, long Size, string Sha1, bool Deleted);
    private sealed record Manifest(int Format, uint AppId, string SteamId, string Backend, string Platform,
        string Home, string ContentPath, string? CompatDataPath, IReadOnlyDictionary<string, string> LocalRoots,
        IReadOnlyList<CloudLocalRule> LocalRules, string LocalVersion, string RemoteVersion, IReadOnlyList<Entry> Files);

    public static void Verify(string manifestPath, string manifestSha256, CloudBinding expectedBinding, string expectedRemoteVersion)
    {
        // Names the failed check in the host log; a fixed word, never a path, id or file name.
        string check = "arguments";
        try
        {
            if (!OperatingSystem.IsLinux()) throw new CloudFailure("cloud_setup_unavailable");
            if (manifestSha256.Length != 64 || !manifestSha256.All(Uri.IsHexDigit)
                || string.IsNullOrEmpty(expectedRemoteVersion)) Fail();
            check = "manifest_file";
            using FileStream input = CloudPaths.OpenSave(manifestPath);
            if (input.Length is <= 0 or > MaxManifestBytes
                || (File.GetUnixFileMode(manifestPath) & (UnixFileMode.GroupRead | UnixFileMode.GroupWrite | UnixFileMode.GroupExecute
                    | UnixFileMode.OtherRead | UnixFileMode.OtherWrite | UnixFileMode.OtherExecute)) != 0) Fail();
            byte[] bytes = new byte[(int)input.Length];
            input.ReadExactly(bytes);
            check = "manifest_digest";
            if (input.ReadByte() != -1 || !Convert.ToHexString(SHA256.HashData(bytes)).Equals(manifestSha256, StringComparison.OrdinalIgnoreCase)) Fail();
            check = "manifest_format";
            Manifest manifest = JsonSerializer.Deserialize<Manifest>(bytes,
                new JsonSerializerOptions { PropertyNameCaseInsensitive = true, MaxDepth = 32 })
                ?? throw new CloudFailure("cloud_setup_unavailable");
            check = "binding";
            if (manifest.Format != 1 || manifest.AppId != expectedBinding.AppId || manifest.SteamId != expectedBinding.SteamId
                || manifest.Backend != expectedBinding.Backend || manifest.Platform != expectedBinding.Platform
                || manifest.Home != expectedBinding.Home || manifest.ContentPath != expectedBinding.ContentPath
                || manifest.CompatDataPath != expectedBinding.CompatDataPath) Fail();
            check = "remote_version";
            if (manifest.RemoteVersion != expectedRemoteVersion) Fail();
            check = "rules";
            if (manifest.LocalVersion != "local" || manifest.LocalRules == null || manifest.LocalRules.Count is 0 or > 257
                || manifest.LocalRoots == null || manifest.LocalRoots.Count != manifest.LocalRules.Count || manifest.Files == null) Fail();
            HashSet<string> names = new(StringComparer.Ordinal);
            foreach (CloudLocalRule rule in manifest.LocalRules)
            {
                if (rule == null || string.IsNullOrEmpty(rule.Name) || rule.Name.Contains('/') || !names.Add(rule.Name)
                    || !manifest.LocalRoots.TryGetValue(rule.Name, out string? root) || root != rule.Root
                    || string.IsNullOrEmpty(rule.Pattern) || rule.Pattern.Length > 256 || rule.Pattern.IndexOfAny(['/', '\\', ':']) >= 0
                    || rule.Pattern.Any(char.IsControl)) Fail();
                CloudPaths.CheckNoLinks(rule.Root);
            }
            check = "files";
            if (manifest.Files.Any(file => file.Side is not ("local" or "remote"))) Fail();
            CloudFileSet Side(string side, string version) => new(version, manifest.Files.Where(file => file.Side == side)
                .Select(file => new CloudFile(file.Name, file.Size, file.Sha1, file.Deleted)).ToArray());
            CloudFileSet local = Side("local", "local"), remote = Side("remote", manifest.RemoteVersion);
            CloudArchive.Validate(local); CloudArchive.Validate(remote);
            // Differing sides are preserved in this archive and decided by the host after sign-in;
            // what must hold is that local progress did not change since it was archived.
            if (local.Files.Any(file => file.Deleted) || local.Files.Sum(file => file.Size) + remote.Files.Sum(file => file.Size) > CloudArchive.MaxArchiveBytes) Fail();
            check = "local_unreadable";
            CloudFileSet current = new LocalCloudReader(manifest.LocalRules).List(CancellationToken.None).GetAwaiter().GetResult();
            CloudArchive.Validate(current);
            IEnumerable<CloudFile> Ordered(CloudFileSet files) => files.Files
                .Select(file => file with { Sha1 = file.Sha1.ToUpperInvariant() }).OrderBy(file => file.Name, StringComparer.Ordinal);
            check = "local_changed";
            if (!Ordered(local).SequenceEqual(Ordered(current))) Fail();
        }
        catch
        {
            Console.Error.WriteLine("startup baseline check failed: " + check);
            throw new CloudFailure("cloud_setup_unavailable");
        }
    }

    [System.Diagnostics.CodeAnalysis.DoesNotReturn]
    private static void Fail() => throw new CloudFailure("cloud_setup_unavailable");
}
