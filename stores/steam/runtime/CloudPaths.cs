using System.Runtime.InteropServices;
using System.Security.Cryptography;
using Microsoft.Win32.SafeHandles;

internal sealed record CloudLocalRule(string Name, string Root, string Pattern, bool Recursive, string StorageRoot = "Default", string Relative = "");
internal sealed record CloudSaveRule(string Root, string Path, string Pattern, string Recursive, IReadOnlyList<string> Platforms, string Siblings = "");
internal sealed record CloudRootOverride(string Os, string Comparison, string Root = "", string UseInstead = "",
    string AddPath = "", IReadOnlyList<(string Find, string Replace)>? Transforms = null)
{
    // Steam's path transforms replace a leading part of the rule's path; AddPath goes in front.
    public string Apply(string path)
    {
        foreach (var (find, replace) in Transforms ?? [])
        {
            if (path == find) path = replace;
            else if (path.StartsWith(find + "/", StringComparison.Ordinal)) path = replace + path[find.Length..];
        }
        return AddPath.Length == 0 ? path : AddPath.TrimEnd('/') + "/" + path;
    }
}

internal static class CloudMapping
{
    // The overrides for the platform the game runs as (Windows under Proton, else Linux), by
    // the root they move. Another platform's are skipped; anything else is refused.
    public static IReadOnlyDictionary<string, CloudRootOverride> ActiveOverrides(CloudBinding binding,
        IReadOnlyList<CloudRootOverride> overrides)
    {
        string platform = binding.Platform == "proton" ? "windows" : "linux";
        Dictionary<string, CloudRootOverride> active = new(StringComparer.Ordinal);
        foreach (CloudRootOverride rule in overrides)
        {
            string os = rule.Os.ToLowerInvariant();
            if (rule.Comparison != "=" || os is not ("windows" or "linux" or "macos"))
                throw new CloudFailure("cloud_root_override_unverified");
            if (os != platform) continue;
            CanonicalRoot(rule.UseInstead);
            if (!active.TryAdd(CanonicalRoot(rule.Root), rule)) throw new CloudFailure("cloud_root_override_unverified");
        }
        return active;
    }

    private static string CanonicalRoot(string root)
        => new[] { "GameInstall", "LinuxHome", "LinuxXdgDataHome", "LinuxXdgConfigHome",
            "WinMyDocuments", "WinAppDataLocal", "WinAppDataRoaming", "WinAppDataLocalLow",
            "WinSavedGames", "WinProgramData" }
            .FirstOrDefault(name => name.Equals(root, StringComparison.OrdinalIgnoreCase))
            ?? throw new CloudFailure("cloud_root_unverified");

    internal static string Normalize(string name)
    {
        int end = name.StartsWith('%') ? name.IndexOf('%', 1) : -1;
        return end > 1 ? "%" + name[1..end].ToLowerInvariant() + "%" + name[(end + 1)..] : name;
    }

    // The Cloud name of a local file; null when no rule maps it.
    internal static string? CloudName(IReadOnlyList<CloudLocalRule> rules, CloudFile file)
    {
        int slash = file.Name.IndexOf('/');
        CloudLocalRule? rule = slash < 0 ? null : rules.SingleOrDefault(rule => rule.Name == file.Name[..slash]);
        if (rule == null) return null;
        string relative = file.Name[(slash + 1)..];
        return Normalize(rule.StorageRoot == "Default" ? relative
            : "%" + rule.StorageRoot + "%" + (rule.Relative.Length == 0 ? "" : rule.Relative + "/") + relative);
    }

    // A remote file whose place under a rule's root holds a local file the listing left out
    // (the game's rules changed): a download would replace it and no backup would keep it.
    // A name no rule places is unknown here, as before.
    public static bool UnlistedTargets(IReadOnlyList<CloudLocalRule> rules, CloudFileSet local, CloudFileSet remote)
    {
        HashSet<string> listed = local.Files.Where(file => !file.Deleted)
            .Select(file => CloudName(rules, file)).OfType<string>().ToHashSet(StringComparer.Ordinal);
        foreach (CloudFile file in remote.Files.Where(file => !file.Deleted))
        {
            string name = Normalize(file.Name);
            if (listed.Contains(name)) continue;
            foreach (CloudLocalRule rule in rules)
            {
                string prefix = rule.StorageRoot == "Default" ? ""
                    : Normalize("%" + rule.StorageRoot + "%" + (rule.Relative.Length == 0 ? "" : rule.Relative + "/"));
                if ((prefix.Length == 0 && name.StartsWith('%')) || !name.StartsWith(prefix, StringComparison.Ordinal)
                    || name.Length == prefix.Length) continue;
                try { if (File.Exists(CloudPaths.Under(rule.Root, name[prefix.Length..]))) return true; }
                catch (CloudFailure) { }
            }
        }
        return false;
    }

    // Cloud names retain their root marker. Unknown name formats never establish equality.
    public static bool EquivalentFiles(IReadOnlyList<CloudLocalRule> rules, CloudFileSet local, CloudFileSet remote)
    {
        Dictionary<string, (long Size, string Hash)> expected = new(StringComparer.Ordinal);
        foreach (CloudFile file in local.Files.Where(file => !file.Deleted))
        {
            string? name = CloudName(rules, file);
            if (name == null || !expected.TryAdd(name, (file.Size, file.Sha1.ToUpperInvariant()))) return false;
        }
        var actual = remote.Files.Where(file => !file.Deleted).ToArray();
        return expected.Count == actual.Length && actual.All(file => expected.TryGetValue(Normalize(file.Name), out var value)
            && value.Size == file.Size && value.Hash.Equals(file.Sha1, StringComparison.OrdinalIgnoreCase));
    }

    // One fixed, path-free line per prefix_mapping_unverified refusal, tagged with its app, so the
    // host can name the failed check without reading another app's line.
    public static CloudFailure MappingRefused(uint app, string check, string reason = "prefix_mapping_unverified")
    {
        Console.Error.WriteLine($"cloud mapping of app {app} refused: {check}");
        return new(reason);
    }

    // ResolvePath is supplied by the pinned native core. Conventional paths are expectations, never proof.
    // Right after this core selects the placeholder tool, Steam switches the app's platform
    // asynchronously: an unresolved or elsewhere root is asked again (settleAttempts waits) before
    // the refusal. Waiting only delays; every root is still proven before it is accepted.
    public static void VerifyCorePaths(CloudBinding binding, IReadOnlyList<CloudLocalRule> rules,
        Func<string, string, string?> resolve, int settleAttempts = 0, Action? wait = null)
    {
        for (int attempt = 0; ; attempt++)
        {
            (string Check, string Reason)? failed = Unproven(rules, resolve);
            if (failed == null) return;
            if (failed.Value.Reason != "prefix_mapping_unverified" || attempt >= settleAttempts)
                throw MappingRefused(binding.AppId, failed.Value.Check, failed.Value.Reason);
            (wait ?? (() => Thread.Sleep(250)))();
        }
    }

    private static (string Check, string Reason)? Unproven(IReadOnlyList<CloudLocalRule> rules, Func<string, string, string?> resolve)
    {
        foreach (CloudLocalRule rule in rules)
        {
            // The storage root name and a fixed kind name the failed root; no path.
            string root = "root " + rule.StorageRoot + " ";
            string? actual;
            try { actual = resolve(rule.StorageRoot, rule.Relative); }
            catch (CloudFailure failure) { return (root + "resolved_alias", failure.Reason); }
            if (string.IsNullOrEmpty(actual) || !Path.IsPathFullyQualified(actual))
                return (root + "unresolved", "prefix_mapping_unverified");
            try { CloudPaths.CheckNoLinks(actual); }
            catch (CloudFailure failure) { return (root + "linked", failure.Reason); }
            if (Path.TrimEndingDirectorySeparator(Path.GetFullPath(actual))
                != Path.TrimEndingDirectorySeparator(Path.GetFullPath(rule.Root))
                && !CloudPaths.SameDirectoryObject(actual, rule.Root))
                return (root + "elsewhere", "prefix_mapping_unverified");
        }
        return null;
    }

    public static IReadOnlyList<CloudLocalRule> NativeRules(CloudBinding binding, string install,
        IReadOnlyList<CloudSaveRule> saves, IReadOnlyList<CloudRootOverride> overrides)
    {
        if (binding.Platform is not ("linux_native" or "proton")
            || (binding.Platform == "proton") != (binding.CompatDataPath != null))
            throw MappingRefused(binding.AppId, "platform_mismatch");
        if (binding.CompatDataPath != null) CloudPaths.CheckNoLinks(binding.CompatDataPath);
        var active = ActiveOverrides(binding, overrides);
        if (saves.Count > 128) throw new CloudFailure("cloud_rules_unavailable");
        string account = (ulong.Parse(binding.SteamId, System.Globalization.CultureInfo.InvariantCulture) & uint.MaxValue)
            .ToString(System.Globalization.CultureInfo.InvariantCulture);
        List<CloudLocalRule> rules = [new("api", CloudPaths.Under(install,
            "userdata/" + account + "/" + binding.AppId.ToString(System.Globalization.CultureInfo.InvariantCulture) + "/remote"), "*", true)];
        foreach (CloudSaveRule rule in saves)
        {
            string[] platforms = rule.Platforms.Select(p => p.ToLowerInvariant()).ToArray();
            if (platforms.Any(p => p is not ("all" or "linux" or "windows" or "macos")))
                throw new CloudFailure("cloud_platform_unverified");
            string platform = binding.Platform == "proton" ? "windows" : "linux";
            if (platforms.Length > 0 && !platforms.Any(p => p == "all" || p == platform)) continue;
            string rootName = CanonicalRoot(rule.Root);
            // An override moves the files on disk; their Cloud names keep the rule's own root.
            active.TryGetValue(rootName, out CloudRootOverride? moved);
            string localRoot = moved == null ? rootName : CanonicalRoot(moved.UseInstead);
            string? windows = binding.CompatDataPath == null ? null : CloudPaths.ProtonDrive(binding.CompatDataPath);
            string root = localRoot switch
            {
                "GameInstall" => binding.ContentPath,
                "LinuxHome" => binding.Home,
                "LinuxXdgDataHome" => CloudPaths.Under(binding.Home, ".local/share"),
                "LinuxXdgConfigHome" => CloudPaths.Under(binding.Home, ".config"),
                "WinMyDocuments" when windows != null => CloudPaths.Under(windows, "users/steamuser/Documents"),
                "WinAppDataLocal" when windows != null => CloudPaths.Under(windows, "users/steamuser/AppData/Local"),
                "WinAppDataRoaming" when windows != null => CloudPaths.Under(windows, "users/steamuser/AppData/Roaming"),
                "WinAppDataLocalLow" when windows != null => CloudPaths.Under(windows, "users/steamuser/AppData/LocalLow"),
                "WinSavedGames" when windows != null => CloudPaths.Under(windows, "users/steamuser/Saved Games"),
                "WinProgramData" when windows != null => CloudPaths.Under(windows, "ProgramData"),
                _ => throw new CloudFailure("cloud_root_unverified"),
            };
            string relative = rule.Path.Replace("{64BitSteamID}", binding.SteamId, StringComparison.Ordinal)
                .Replace("{Steam3AccountID}", account, StringComparison.Ordinal).TrimEnd('/');
            if (relative.IndexOfAny(['{', '}', '*', '?']) >= 0 || (rootName != "GameInstall" && relative.Length == 0)
                || rule.Pattern.Length is 0 or > 256 || rule.Pattern.IndexOfAny(['/', '\\', ':']) >= 0 || rule.Pattern.Any(char.IsControl)
                || rule.Recursive is not ("" or "0" or "1")) throw new CloudFailure("cloud_rule_unverified");
            string local = moved == null ? relative : moved.Apply(relative).TrimEnd('/');
            if (local.IndexOfAny(['{', '}', '*', '?']) >= 0 || (localRoot != "GameInstall" && local.Length == 0))
                throw new CloudFailure("cloud_rule_unverified");
            rules.Add(new("auto-" + (rules.Count - 1), CloudPaths.Under(root, local),
                rule.Pattern == "*.*" ? "*" : rule.Pattern, rule.Recursive == "1", rootName, relative));
            if (rule.Siblings.Length > 0)
            {
                // Preserve a conservative superset of the configured sibling extension.
                // The native core owns which sibling files actually synchronize.
                if (rule.Siblings.Length > 16 || !rule.Siblings.All(char.IsAsciiLetterOrDigit))
                    throw new CloudFailure("cloud_rule_unverified");
                rules.Add(new("sibling-" + (rules.Count - 1), CloudPaths.Under(root, local),
                    "*." + rule.Siblings, rule.Recursive == "1", rootName, relative));
            }
        }
        return rules;
    }
}

internal sealed record CloudDirectoryIdentity(ulong Device, ulong Inode, ulong MountId);

internal static class CloudPaths
{
    // MyGS intentionally supports only the exact pfx -> '.' compatibility alias.
    // Resolve it explicitly before ordinary no-link traversal; no other prefix link is accepted.
    // Whether `confirmed` holds now or after up to `attempts` waits.
    public static bool Settles(Func<bool> confirmed, int attempts, Action wait)
    {
        for (int attempt = 0; ; attempt++)
        {
            if (confirmed()) return true;
            if (attempt >= attempts) return false;
            wait();
        }
    }

    // Steam's update scheduler can switch downloads back on mid-session (a "Priority First"
    // update of app 241100, 20 Dec 2026): switch them off again, and only downloads that
    // stay on refuse the protected view.
    public static bool DownloadsOff(Func<bool> enabled, Action disable)
    {
        if (!enabled()) return true;
        disable();
        return !enabled();
    }

    public static string ProtonDrive(string prefix)
    {
        CheckNoLinks(prefix);
        string pfx = Path.Combine(prefix, "pfx");
        return new DirectoryInfo(pfx).LinkTarget == "."
            ? Under(prefix, "drive_c") : Under(prefix, "pfx/drive_c");
    }

    // Legacy name under users/steamuser, its modern directory, and the exact relative link
    // targets Wine and Proton create for it.
    private static readonly (string Legacy, string Modern, string[] Targets)[] LegacyUserAliases =
    [
        ("Application Data", "AppData/Roaming", ["./AppData/Roaming", "AppData/Roaming"]),
        ("Local Settings/Application Data", "AppData/Local", ["../AppData/Local"]),
        ("My Documents", "Documents", ["./Documents", "Documents"]),
    ];

    public static string NormalizeProtonSelfAlias(string path, string? prefix)
    {
        if (prefix == null) return path;
        CheckNoLinks(prefix);
        string pfx = Path.Combine(prefix, "pfx");
        if (new DirectoryInfo(pfx).LinkTarget == "." && path.StartsWith(pfx + "/", StringComparison.Ordinal))
            path = Path.Combine(prefix, path[(pfx.Length + 1)..]);
        // The pinned core uses Wine's legacy names for WinAppDataRoaming, WinAppDataLocal and
        // WinMyDocuments. Admit only these selected-prefix relative links, never arbitrary realpath traversal.
        string user = Path.Combine(ProtonDrive(prefix), "users/steamuser");
        foreach ((string legacy, string modern, string[] targets) in LegacyUserAliases)
        {
            string alias = Path.Combine(user, legacy);
            if (path != alias && !path.StartsWith(alias + "/", StringComparison.Ordinal)) continue;
            CheckNoLinks(Path.GetDirectoryName(alias)!);
            string? target = new DirectoryInfo(alias).LinkTarget;
            if (target == null || !targets.Contains(target))
                throw new CloudFailure("cloud_path_unverified");
            string canonical = Under(user, modern);
            CloudDirectoryIdentity expected = DirectoryIdentity(canonical);
            if (statx(-100, alias, 0, 0x17ff, out Statx actual) != 0 || (actual.Mode & 0xf000) != 0x4000
                || actual.Inode != expected.Inode || Device(actual) != expected.Device
                || new DirectoryInfo(alias).LinkTarget != target)
                throw new CloudFailure("cloud_path_unverified");
            return Under(canonical, path == alias ? "" : path[(alias.Length + 1)..]);
        }
        return path;
    }

    private static ulong Device(Statx status)
    {
        ulong major = status.DeviceMajor, minor = status.DeviceMinor;
        return (minor & 0xff) | ((major & 0xfff) << 8)
            | ((minor & ~0xffUL) << 12) | ((major & ~0xfffUL) << 32);
    }

    public static CloudDirectoryIdentity DirectoryIdentity(string path)
    {
        OpenHow how = new() { Flags = 0x200000 | 0x80000 | 0x20000, Resolve = 0x04 }; // PATH, CLOEXEC, NOFOLLOW; NO_SYMLINKS
        long fd = syscall(437, -100, path, ref how, (nuint)Marshal.SizeOf<OpenHow>());
        if (fd < 0) throw new CloudFailure("cloud_path_unverified");
        using SafeFileHandle handle = new((nint)fd, ownsHandle: true);
        if (statx((int)fd, "", 0x1000, 0x17ff, out Statx status) != 0
            || (status.Mask & 0x1100) != 0x1100 || (status.Mode & 0xf000) != 0x4000)
            throw new CloudFailure("cloud_path_unverified");
        return new(Device(status), status.Inode, status.MountId);
    }

    public static bool SameDirectoryObject(string first, string second)
    {
        try {
            CloudDirectoryIdentity a = DirectoryIdentity(first), b = DirectoryIdentity(second);
            return a.Device == b.Device && a.Inode == b.Inode;
        } catch (CloudFailure) { return false; }
    }

    public static string Under(string root, string relative)
    {
        if (!Path.IsPathFullyQualified(root) || relative.Length > 4096 || relative.Contains('\\')
            || relative.Any(char.IsControl) || Path.IsPathRooted(relative)
            || relative.Split('/').Any(p => p is "." or "..") || relative.Contains(':'))
            throw new CloudFailure("cloud_path_unverified");
        string result = Path.GetFullPath(Path.Combine(root, relative));
        CheckNoLinks(result);
        return result;
    }

    public static void CheckNoLinks(string path)
    {
        if (!Path.IsPathFullyQualified(path)) throw new CloudFailure("cloud_path_unverified");
        for (FileSystemInfo? item = new FileInfo(path); item != null;
            item = item is FileInfo file ? file.Directory : ((DirectoryInfo)item).Parent)
        {
            if (item.LinkTarget != null || (item.Exists && item.Attributes.HasFlag(FileAttributes.ReparsePoint)))
                throw new CloudFailure("cloud_path_unverified");
        }
    }

    public static void CreatePrivateDirectory(string path)
    {
        if (!OperatingSystem.IsLinux()) throw new CloudFailure("unsupported_platform");
        CheckNoLinks(path);
        bool existed = Directory.Exists(path);
        Directory.CreateDirectory(path, UnixFileMode.UserRead | UnixFileMode.UserWrite | UnixFileMode.UserExecute);
        if ((File.GetUnixFileMode(path) & (UnixFileMode.GroupRead | UnixFileMode.GroupWrite | UnixFileMode.GroupExecute |
            UnixFileMode.OtherRead | UnixFileMode.OtherWrite | UnixFileMode.OtherExecute)) != 0)
            throw new CloudFailure("conflict_archive_not_private");
        CheckNoLinks(path);
        if (!existed) FlushDirectory(Directory.GetParent(path)!.FullName);
    }

    // Linux openat2 pins path traversal and refuses links during the open itself, including parent races.
    // Hosts without openat2 fail closed instead of using an unsafe pathname fallback.
    public static FileStream OpenSave(string path)
    {
        OpenHow how = new() { Flags = 0x80000 | 0x20000 | 0x800, Resolve = 0x04 }; // CLOEXEC, NOFOLLOW, NONBLOCK; NO_SYMLINKS
        long fd = syscall(437, -100, path, ref how, (nuint)Marshal.SizeOf<OpenHow>());
        if (fd < 0) throw new CloudFailure("cloud_path_unverified");
        SafeFileHandle handle = new((nint)fd, ownsHandle: true);
        if (statx((int)fd, "", 0x1000, 1, out Statx status) != 0 || (status.Mode & 0xf000) != 0x8000)
        { handle.Dispose(); throw new CloudFailure("cloud_path_unverified"); }
        return new FileStream(handle, FileAccess.Read, 64 * 1024, isAsync: false);
    }

    public static void FlushDirectory(string path)
    {
        int fd = open(path, 0x80000 | 0x10000 | 0x20000); // CLOEXEC, DIRECTORY, NOFOLLOW
        if (fd < 0) throw new CloudFailure("conflict_archive_write_failed");
        try { if (fsync(fd) != 0) throw new CloudFailure("conflict_archive_write_failed"); }
        finally { close(fd); }
    }

    [StructLayout(LayoutKind.Sequential)] private struct OpenHow { public ulong Flags, Mode, Resolve; }
    [StructLayout(LayoutKind.Explicit, Size = 256)] private struct Statx {
        [FieldOffset(0)] public uint Mask;
        [FieldOffset(28)] public ushort Mode;
        [FieldOffset(32)] public ulong Inode;
        [FieldOffset(136)] public uint DeviceMajor;
        [FieldOffset(140)] public uint DeviceMinor;
        [FieldOffset(144)] public ulong MountId;
    }
    [DllImport("libc", SetLastError = true)] private static extern long syscall(long number, int dirfd, string path, ref OpenHow how, nuint size);
    [DllImport("libc", SetLastError = true)] private static extern int statx(int fd, string path, int flags, uint mask, out Statx status);
    [DllImport("libc", SetLastError = true)] private static extern int open(string path, int flags);
    [DllImport("libc", SetLastError = true)] private static extern int fsync(int fd);
    [DllImport("libc")] private static extern int close(int fd);
}

internal sealed class LocalCloudReader(IReadOnlyList<CloudLocalRule> rules) : ICloudVersionReader
{
    public IReadOnlyDictionary<string, string> Roots => rules.ToDictionary(rule => rule.Name, rule => rule.Root, StringComparer.Ordinal);
    public IReadOnlyList<CloudLocalRule>? Rules => rules;
    public async Task<CloudFileSet> List(CancellationToken token)
    {
        List<CloudFile> files = [];
        long total = 0;
        long? saved = null;
        foreach (CloudLocalRule rule in rules)
        {
            CloudPaths.CheckNoLinks(rule.Root);
            if (!Directory.Exists(rule.Root)) continue;
            Queue<string> directories = new(); directories.Enqueue(rule.Root);
            int visited = 0;
            while (directories.TryDequeue(out string? directory))
            {
                if (++visited > CloudArchive.MaxFiles) throw new CloudFailure("conflict_snapshot_too_large");
                foreach (string path in Directory.EnumerateFileSystemEntries(directory))
                {
                    token.ThrowIfCancellationRequested();
                    CloudPaths.CheckNoLinks(path);
                    if (Directory.Exists(path)) { if (rule.Recursive) directories.Enqueue(path); continue; }
                    if (!System.IO.Enumeration.FileSystemName.MatchesSimpleExpression(rule.Pattern, Path.GetFileName(path), ignoreCase: true)) continue;
                    if (files.Count >= CloudArchive.MaxFiles) throw new CloudFailure("conflict_snapshot_too_large");
                    await using FileStream source = CloudPaths.OpenSave(path);
                    long size = source.Length;
                    total += size;
                    if (size > CloudArchive.MaxFileBytes || total > CloudArchive.MaxArchiveBytes)
                        throw new CloudFailure("conflict_snapshot_too_large");
                    string hash = Convert.ToHexString(await SHA1.HashDataAsync(source, token));
                    if (source.Length != size) throw new CloudFailure("conflict_snapshot_changed");
                    files.Add(new(rule.Name + "/" + Path.GetRelativePath(rule.Root, path), size, hash));
                    long modified = new DateTimeOffset(File.GetLastWriteTimeUtc(source.SafeFileHandle)).ToUnixTimeSeconds();
                    if (modified > 0 && modified > (saved ?? 0)) saved = modified;
                }
            }
        }
        CloudFileSet result = new("local", files, saved); CloudArchive.Validate(result); return result;
    }

    public async Task Copy(CloudFile file, Stream destination, CancellationToken token)
    {
        CloudLocalRule rule = rules.Single(r => file.Name.StartsWith(r.Name + "/", StringComparison.Ordinal));
        string path = CloudPaths.Under(rule.Root, file.Name[(rule.Name.Length + 1)..]);
        await using FileStream input = CloudPaths.OpenSave(path);
        await input.CopyToAsync(destination, 64 * 1024, token);
    }
}

internal sealed record ComparedFile(string Name, long Size, string Sha1);
/// <summary>Both sides in Cloud names for the host's decision (`cloud.compare`). Listing only.</summary>
internal sealed record CloudComparison(string RemoteVersion, IReadOnlyList<ComparedFile> Local,
    IReadOnlyList<ComparedFile> Remote, CloudFileSet LocalFiles, CloudFileSet RemoteFiles)
{
    // See CloudMapping.UnlistedTargets; the host then asks instead of downloading.
    public bool LocalUnlisted { get; init; }
    // Every name, size and SHA-1 on one side is on the other, and nothing here was left out.
    public bool SidesEqual => !LocalUnlisted && Local.SequenceEqual(Remote);

    public static CloudComparison Build(IReadOnlyList<CloudLocalRule> rules, CloudFileSet local, CloudFileSet remote)
    {
        CloudArchive.Validate(local); CloudArchive.Validate(remote);
        ComparedFile[] Side(IEnumerable<(string? Name, CloudFile File)> files) => files
            .Select(f => new ComparedFile(f.Name ?? throw new CloudFailure("cloud_rule_unverified"), f.File.Size,
                f.File.Sha1.ToLowerInvariant())).OrderBy(f => f.Name, StringComparer.Ordinal).ToArray();
        return new(remote.Version,
            Side(local.Files.Where(f => !f.Deleted).Select(f => (CloudMapping.CloudName(rules, f), f))),
            Side(remote.Files.Where(f => !f.Deleted).Select(f => ((string?)CloudMapping.Normalize(f.Name), f))),
            local, remote);
    }

    // The sides an archive captured are the ones this comparison listed.
    public bool Matches(CloudFileSet? local, CloudFileSet? remote)
    {
        static bool Same(CloudFileSet a, CloudFileSet? b) => b != null && a.Version == b.Version
            && a.Files.OrderBy(f => f.Name, StringComparer.Ordinal)
                .SequenceEqual(b.Files.OrderBy(f => f.Name, StringComparer.Ordinal));
        return Same(LocalFiles, local) && Same(RemoteFiles, remote);
    }

    // A missing or implausible Cloud time is unknown, never a guess.
    public static long? Saved(ulong newest) => newest is > 0 and < 253402300800 ? (long)newest : null;

    // localSaved and remoteSaved are left out when unknown, so an older host reads the same reply as before.
    public object Wire()
    {
        Dictionary<string, object> wire = new() { ["remoteVersion"] = RemoteVersion,
            ["local"] = Local.Select(f => new { name = f.Name, size = f.Size, sha1 = f.Sha1 }),
            ["remote"] = Remote.Select(f => new { name = f.Name, size = f.Size, sha1 = f.Sha1 }) };
        if (LocalFiles.Saved is long local) wire["localSaved"] = local;
        if (RemoteFiles.Saved is long remote) wire["remoteSaved"] = remote;
        if (LocalUnlisted) wire["localUnlisted"] = true;
        return wire;
    }
}
