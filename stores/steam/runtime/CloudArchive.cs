using System.Security.Cryptography;
using System.Text.Json;

internal sealed class CloudFailure(string reason, string? providerHost = null) : Exception(reason)
{
    public string Reason { get; } = reason;
    public string? ProviderHost { get; } = providerHost;
}

internal sealed class CloudDiagnosticFailure(string phase, Exception cause) : Exception(phase)
{
    public string Phase { get; } = phase;
    public string Kind { get; } = ProtocolSafety.FailureType(cause);
    // The fixed reason code of a Cloud refusal underneath, never a path.
    public string? Reason { get; } = cause switch {
        CloudDiagnosticFailure diagnostic => diagnostic.Reason,
        CloudFailure cloud => cloud.Reason,
        _ => null,
    };
    public string? ProviderHost { get; } = cause switch {
        CloudDiagnosticFailure diagnostic => diagnostic.ProviderHost,
        CloudFailure cloud => cloud.ProviderHost,
        _ => null,
    };
}

internal sealed record CloudFile(string Name, long Size, string Sha1, bool Deleted = false);
// Saved: unix seconds of the newest file on that side, null when unknown. Shown to the owner only; never compared.
internal sealed record CloudFileSet(string Version, IReadOnlyList<CloudFile> Files, long? Saved = null);
internal interface ICloudVersionReader
{
    IReadOnlyDictionary<string, string> Roots => new Dictionary<string, string>();
    IReadOnlyList<CloudLocalRule>? Rules => null;
    Task<CloudFileSet> List(CancellationToken token);
    Task Copy(CloudFile file, Stream destination, CancellationToken token);
}

internal interface ICloudPreservedConflict : IDisposable
{
    Task<bool> Verify(CancellationToken token);
    string? ManifestPath => null;
    CloudFileSet? LocalFiles => null;
    CloudFileSet? RemoteFiles => null;
}

internal interface ICloudConflictCore : ICloudCore
{
    Task<ICloudPreservedConflict> PreserveConflict(CloudBinding binding, CancellationToken token);
    bool ResolveConflict(uint appId, bool acceptLocal);
}

/// <summary>Read-only snapshots of both versions. Only the native core may apply the choice.</summary>
internal static class CloudArchive
{
    internal const int MaxFiles = 4096;
    internal const long MaxFileBytes = 256L * 1024 * 1024;
    internal const long MaxArchiveBytes = 1024L * 1024 * 1024;
    private sealed record Entry(string Side, string Name, long Size, string Sha1, bool Deleted, string? Blob);

    public static async Task<ICloudPreservedConflict> Preserve(string archiveRoot, CloudBinding binding,
        ICloudVersionReader local, ICloudVersionReader remote, CancellationToken token)
    {
        if (!OperatingSystem.IsLinux()) throw new CloudFailure("unsupported_platform");
        // No caller-controlled file name is used as an archive path.
        CloudFileSet localFiles = await local.List(token), remoteFiles = await remote.List(token);
        Validate(localFiles); Validate(remoteFiles);
        if (localFiles.Files.Sum(f => f.Size) + remoteFiles.Files.Sum(f => f.Size) > MaxArchiveBytes)
            throw new CloudFailure("conflict_snapshot_too_large");
        CloudPaths.CreatePrivateDirectory(archiveRoot);
        // Snapshots of one game are named in capture order; one equal to the newest is not stored again.
        string prefix = "conflict-" + binding.AppId + "-";
        string contentHash = ContentHash(binding, local, localFiles, remoteFiles);
        string? newest = Snapshots(archiveRoot, prefix).LastOrDefault();
        if (newest != null && SameContent(Path.Combine(newest, "manifest.json"), contentHash))
        {
            Preserved existing = new(local, remote, localFiles, remoteFiles) { ManifestPath = Path.Combine(newest, "manifest.json") };
            if (!await existing.Verify(token)) throw new CloudFailure("conflict_snapshot_changed");
            return existing;
        }
        string pending = Path.Combine(archiveRoot, ".pending-" + Guid.NewGuid().ToString("N"));
        CloudPaths.CreatePrivateDirectory(pending);
        List<Entry> entries = [];
        foreach (var (side, reader, files) in new[] { ("local", local, localFiles), ("remote", remote, remoteFiles) })
        {
            foreach (CloudFile file in files.Files.OrderBy(f => f.Name, StringComparer.Ordinal))
            {
                token.ThrowIfCancellationRequested();
                string? blob = file.Deleted ? null : entries.Count.ToString("D5") + ".save";
                if (blob != null)
                {
                    await using FileStream output = new(Path.Combine(pending, blob), new FileStreamOptions
                    {
                        Mode = FileMode.CreateNew, Access = FileAccess.ReadWrite, Share = FileShare.None,
                        Options = FileOptions.Asynchronous, UnixCreateMode = UnixFileMode.UserRead | UnixFileMode.UserWrite,
                    });
                    using LimitedWriteStream limited = new(output, file.Size);
                    await reader.Copy(file, limited, token);
                    if (output.Length != file.Size) throw new CloudFailure("conflict_snapshot_changed");
                    output.Position = 0;
                    string actual = Convert.ToHexString(await SHA1.HashDataAsync(output, token));
                    if (!actual.Equals(file.Sha1, StringComparison.OrdinalIgnoreCase))
                        throw new CloudFailure("conflict_snapshot_changed");
                    output.Flush(flushToDisk: true);
                }
                entries.Add(new(side, file.Name, file.Size, file.Sha1, file.Deleted, blob));
            }
        }
        // Detect additions, removals and modifications while either side was being copied.
        Preserved proof = new(local, remote, localFiles, remoteFiles);
        if (!await proof.Verify(token)) throw new CloudFailure("conflict_snapshot_changed");
        string manifest = JsonSerializer.Serialize(new
        {
            format = 1, appId = binding.AppId, steamId = binding.SteamId, backend = binding.Backend,
            platform = binding.Platform, home = binding.Home, contentPath = binding.ContentPath,
            compatDataPath = binding.CompatDataPath, localRoots = local.Roots, localRules = local.Rules,
            localVersion = localFiles.Version, remoteVersion = remoteFiles.Version,
            capturedAt = DateTimeOffset.UtcNow, files = entries, contentHash,
        });
        await using (FileStream output = new(Path.Combine(pending, "manifest.json"), new FileStreamOptions
        {
            Mode = FileMode.CreateNew, Access = FileAccess.Write, Share = FileShare.None,
            UnixCreateMode = UnixFileMode.UserRead | UnixFileMode.UserWrite,
        }))
        {
            await output.WriteAsync(System.Text.Encoding.UTF8.GetBytes(manifest), token);
            output.Flush(flushToDisk: true);
        }
        CloudPaths.FlushDirectory(pending);
        string completed = Path.Combine(archiveRoot, prefix + DateTime.UtcNow.Ticks.ToString("D19")
            + "-" + Guid.NewGuid().ToString("N")[..8]);
        Directory.Move(pending, completed);
        CloudPaths.FlushDirectory(archiveRoot);
        Prune(archiveRoot, prefix, DateTime.UtcNow);
        // Incomplete snapshots are retained as .pending directories after failure. No save bytes are deleted.
        proof.ManifestPath = Path.Combine(completed, "manifest.json");
        return proof;
    }

    internal const int Keep = 3;
    // A copy a silent decision replaced stays a month however often the game is played,
    // within a per-game cap that bounds disk use (about one changed session a day).
    internal static readonly TimeSpan KeepYoung = TimeSpan.FromDays(30);
    internal const int MaxSnapshots = 30;

    // The newest Keep always stay, younger than KeepYoung stay up to MaxSnapshots, the rest go.
    // A snapshot the host's journal still names (keep-<app>.json, written by the host) always
    // stays: an interrupted download is restored from it. An unreadable list keeps every one.
    internal static void Prune(string root, string prefix, DateTime now)
    {
        HashSet<string>? referenced = Referenced(Path.Combine(root, "keep-" + prefix["conflict-".Length..].TrimEnd('-') + ".json"));
        if (referenced == null) return;
        string[] snapshots = Snapshots(root, prefix);
        for (int i = 0; i < snapshots.Length; i++)
        {
            int newer = snapshots.Length - 1 - i;
            if (referenced.Contains(Path.GetFileName(snapshots[i]))) continue;
            if (newer < Keep || (newer < MaxSnapshots && now - Captured(snapshots[i], prefix) < KeepYoung)) continue;
            try { Directory.Delete(snapshots[i], recursive: true); }
            catch (Exception failure) when (failure is IOException or UnauthorizedAccessException) { }
        }
    }

    // The snapshot names in the host's list; empty when there is none, null when unreadable.
    private static HashSet<string>? Referenced(string path)
    {
        try
        {
            using FileStream input = CloudPaths.OpenSave(path);
            return JsonSerializer.Deserialize<string[]>(input)?.ToHashSet(StringComparer.Ordinal);
        }
        catch (CloudFailure) when (!Path.Exists(path)) { return []; }
        catch (Exception failure) when (failure is IOException or JsonException or CloudFailure or UnauthorizedAccessException) { return null; }
    }

    // The capture time in the name; a name without one never counts as old.
    private static DateTime Captured(string path, string prefix)
    {
        string name = Path.GetFileName(path);
        return name.Length >= prefix.Length + 19 && long.TryParse(name.AsSpan(prefix.Length, 19), out long ticks)
            && ticks >= 0 && ticks <= DateTime.MaxValue.Ticks ? new DateTime(ticks, DateTimeKind.Utc) : DateTime.MaxValue;
    }

    private static string[] Snapshots(string root, string prefix) => Directory.GetDirectories(root, prefix + "*")
        .Where(path => !new FileInfo(path).Attributes.HasFlag(FileAttributes.ReparsePoint))
        .Order(StringComparer.Ordinal).ToArray();

    // Identity of a snapshot: the launch mapping, both versions and every file; not the capture time.
    private static string ContentHash(CloudBinding binding, ICloudVersionReader local,
        CloudFileSet localFiles, CloudFileSet remoteFiles)
    {
        IEnumerable<object> Files(string side, CloudFileSet set) => set.Files.OrderBy(f => f.Name, StringComparer.Ordinal)
            .Select(f => new { side, f.Name, f.Size, Sha1 = f.Sha1.ToUpperInvariant(), f.Deleted });
        return Convert.ToHexString(SHA256.HashData(JsonSerializer.SerializeToUtf8Bytes(new {
            binding, roots = local.Roots.OrderBy(r => r.Key, StringComparer.Ordinal).ToArray(), rules = local.Rules,
            localVersion = localFiles.Version, remoteVersion = remoteFiles.Version,
            files = Files("local", localFiles).Concat(Files("remote", remoteFiles)).ToArray() })));
    }

    private static bool SameContent(string manifest, string contentHash)
    {
        try
        {
            using FileStream input = CloudPaths.OpenSave(manifest);
            using JsonDocument document = JsonDocument.Parse(input);
            return document.RootElement.TryGetProperty("contentHash", out JsonElement hash) && hash.GetString() == contentHash;
        }
        catch (Exception failure) when (failure is IOException or JsonException or CloudFailure or UnauthorizedAccessException) { return false; }
    }

    internal static void Validate(CloudFileSet files)
    {
        if (files.Files.Count > MaxFiles || files.Version.Length > 256) throw new CloudFailure("conflict_snapshot_too_large");
        HashSet<string> names = new(StringComparer.Ordinal);
        long total = 0;
        foreach (CloudFile file in files.Files)
        {
            if (string.IsNullOrEmpty(file.Name) || file.Name.Length > 4096 || file.Name.Any(char.IsControl)
                || !names.Add(file.Name) || file.Size < 0 || file.Size > MaxFileBytes
                || (file.Deleted ? file.Size != 0 : file.Sha1.Length != 40 || !file.Sha1.All(Uri.IsHexDigit)))
                throw new CloudFailure("conflict_snapshot_invalid");
            total = checked(total + file.Size);
            if (total > MaxArchiveBytes) throw new CloudFailure("conflict_snapshot_too_large");
        }
    }

    private sealed class Preserved(ICloudVersionReader local, ICloudVersionReader remote,
        CloudFileSet localFiles, CloudFileSet remoteFiles) : ICloudPreservedConflict
    {
        public string? ManifestPath { get; set; }
        public CloudFileSet LocalFiles => localFiles;
        public CloudFileSet RemoteFiles => remoteFiles;
        public async Task<bool> Verify(CancellationToken token)
            // Check the network first so its wait cannot hide a later local change.
            => Same(remoteFiles, await remote.List(token)) && Same(localFiles, await local.List(token));
        private static bool Same(CloudFileSet a, CloudFileSet b)
        {
            Validate(b);
            return a.Version == b.Version && a.Files.OrderBy(f => f.Name, StringComparer.Ordinal)
                .SequenceEqual(b.Files.OrderBy(f => f.Name, StringComparer.Ordinal));
        }
        public void Dispose() { }
    }

    private sealed class LimitedWriteStream(Stream target, long limit) : Stream
    {
        private long count;
        private void Reserve(int length)
        {
            if (length > limit - count) throw new CloudFailure("conflict_snapshot_too_large");
            count += length;
        }
        public override void Write(byte[] buffer, int offset, int count) { Reserve(count); target.Write(buffer, offset, count); }
        public override async ValueTask WriteAsync(ReadOnlyMemory<byte> buffer, CancellationToken token = default)
        { Reserve(buffer.Length); await target.WriteAsync(buffer, token); }
        public override Task WriteAsync(byte[] buffer, int offset, int count, CancellationToken token)
            => WriteAsync(buffer.AsMemory(offset, count), token).AsTask();
        public override bool CanRead => false;
        public override bool CanSeek => false;
        public override bool CanWrite => true;
        public override long Length => count;
        public override long Position { get => count; set => throw new NotSupportedException(); }
        public override void Flush() => target.Flush();
        public override int Read(byte[] buffer, int offset, int count) => throw new NotSupportedException();
        public override long Seek(long offset, SeekOrigin origin) => throw new NotSupportedException();
        public override void SetLength(long value) => throw new NotSupportedException();
    }
}
