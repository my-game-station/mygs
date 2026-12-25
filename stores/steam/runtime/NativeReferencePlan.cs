using System.Globalization;
using System.Diagnostics.CodeAnalysis;
using System.Text.Json;

internal sealed record NativeReferenceSaveRoot(string Source, string Target);
internal sealed record NativeReferenceIdentity(string Path, ulong Device, ulong Inode);
internal sealed record NativeCompatTool(uint AppId, string Path, string ScriptSha256, string ManifestSha256);
internal sealed record NativeSoftwareReference(uint AppId, string SourcePath, string CorePath);
internal sealed record NativeReferencePlan(uint AppId, string SteamId, string Home, string SteamRoot,
    string ContentPath, string? CompatDataPath, string CoreContentPath, string? CoreCompatDataPath,
    IReadOnlyList<NativeReferenceSaveRoot> SaveRoots, string Fingerprint, IReadOnlyList<NativeReferenceIdentity>? Identities = null,
    NativeCompatTool? CompatTool = null, IReadOnlyList<NativeSoftwareReference>? Software = null)
{
    private sealed record Mount(ulong Id, string Path, bool ReadOnly);

    public static NativeReferencePlan Load(string path, string root, string home)
    {
        try
        {
            if (!OperatingSystem.IsLinux()) throw new CloudFailure("cloud_setup_unavailable");
            CloudPaths.CheckNoLinks(path);
            if (new FileInfo(path).Length > 1024 * 1024 ||
                (File.GetUnixFileMode(path) & (UnixFileMode.GroupRead | UnixFileMode.GroupWrite |
                UnixFileMode.OtherRead | UnixFileMode.OtherWrite)) != 0) Fail();
            using FileStream input = CloudPaths.OpenSave(path);
            NativeReferencePlan plan = JsonSerializer.Deserialize<NativeReferencePlan>(input,
                new JsonSerializerOptions { PropertyNamingPolicy = JsonNamingPolicy.CamelCase })
                ?? throw new CloudFailure("cloud_setup_unavailable");
            if (plan.SteamRoot != root || plan.Home != home || plan.Fingerprint.Length != 64
                || !plan.Fingerprint.All(Uri.IsHexDigit) || plan.AppId == 0 || plan.SteamId.Length != 17
                || !ulong.TryParse(plan.SteamId, NumberStyles.None, CultureInfo.InvariantCulture, out _)
                || path != Path.Combine(root, ".mygs-references", plan.Fingerprint, "plan.json")) Fail();
            plan.Verify();
            return plan;
        }
        catch { throw new CloudFailure("cloud_setup_unavailable"); }
    }

    public string? ValidateBinding(CloudBinding binding)
    {
        if (binding.AppId != AppId || binding.SteamId != SteamId || binding.Backend != "standalone")
            return "account_mismatch";
        if (!CloudPaths.SameDirectoryObject(binding.Home, Home)) return "home_mapping_unverified";
        if (!CloudPaths.SameDirectoryObject(binding.ContentPath, ContentPath)) return "content_mapping_unverified";
        if ((binding.CompatDataPath == null) != (CompatDataPath == null)
            || binding.Platform != (CompatDataPath == null ? "linux_native" : "proton")
            || CompatDataPath != null && !CloudPaths.SameDirectoryObject(binding.CompatDataPath!, CompatDataPath))
            return CloudMapping.MappingRefused(binding.AppId, "reference_prefix_mismatch").Reason;
        try { Verify(); return null; }
        catch { return "cloud_setup_unavailable"; }
    }

    // Mount flags come from the kernel. A path alias alone never proves write confinement.
    public void Verify(string? mountInfo = null)
    {
        if (SaveRoots == null || SaveRoots.Count > 128 || Identities == null || Identities.Count is 0 or > 1024
            || (CompatDataPath == null) != (CoreCompatDataPath == null)) Fail();
        string? toolRoot = CompatTool == null ? null : System.IO.Path.GetDirectoryName(CompatTool.Path);
        var software = Software ?? [];
        if (software.Count > 32 || software.Select(item => item.AppId).Distinct().Count() != software.Count
            || software.Any(item => item.AppId == 0 || item.AppId == AppId)) Fail();
        if (CompatTool != null && !software.Any(item => item.AppId == CompatTool.AppId && item.SourcePath == toolRoot)) Fail();
        if (CompatTool != null)
        {
            if (CompatTool.AppId == 0 || toolRoot == null || System.IO.Path.GetFileName(CompatTool.Path) != "proton") Fail();
            VerifyToolFile(CompatTool.Path, CompatTool.ScriptSha256, 16 * 1024 * 1024);
            VerifyToolFile(System.IO.Path.Combine(toolRoot!, "toolmanifest.vdf"), CompatTool.ManifestSha256, 1024 * 1024);
        }
        foreach (string required in new[] { Home, SteamRoot, ContentPath }
            .Concat(CompatDataPath == null ? [] : new[] { CompatDataPath }).Concat(SaveRoots.Select(save => save.Source))
            .Concat(toolRoot == null ? [] : new[] { toolRoot }).Concat(software.Select(item => item.SourcePath)))
            if (Identities.Count(identity => identity.Path == required) != 1) Fail();
        foreach (NativeReferenceIdentity expected in Identities)
        {
            CloudDirectoryIdentity actual = CloudPaths.DirectoryIdentity(expected.Path);
            if (actual.Device != expected.Device || actual.Inode != expected.Inode) Fail();
        }
        foreach (string path in new[] { Home, SteamRoot, ContentPath, CoreContentPath }
            .Concat(CompatDataPath == null ? [] : new[] { CompatDataPath, CoreCompatDataPath! }))
            CloudPaths.CheckNoLinks(path);
        List<Mount> mounts = ReadMounts(mountInfo ?? File.ReadAllText("/proc/self/mountinfo"));
        void Require(string path, bool readOnly, bool exact)
        {
            // Pin the visible object first. Hidden older child mounts in mountinfo cannot
            // authorize a writable ancestor overmount. Unsupported STATX_MNT_ID fails closed.
            ulong visible = CloudPaths.DirectoryIdentity(path).MountId;
            Mount? mount = mounts.SingleOrDefault(m => m.Id == visible);
            if (mount == null || mount.ReadOnly != readOnly || exact && mount.Path != path) Fail();
        }
        Require(ContentPath, true, false); Require(CoreContentPath, true, true);
        if (toolRoot != null) Require(toolRoot, true, true);
        Require(Home, true, false);
        foreach (NativeSoftwareReference item in software)
        {
            CloudPaths.CheckNoLinks(item.SourcePath); CloudPaths.CheckNoLinks(item.CorePath);
            Require(item.SourcePath, true, true); Require(item.CorePath, true, true);
            if (!CloudPaths.SameDirectoryObject(item.SourcePath, item.CorePath)) Fail();
        }
        if (!CloudPaths.SameDirectoryObject(ContentPath, CoreContentPath)) Fail();
        List<string> protectedRoots = [ContentPath, CoreContentPath, Home];
        if (toolRoot != null) protectedRoots.Add(toolRoot);
        protectedRoots.AddRange(software.SelectMany(item => new[] { item.SourcePath, item.CorePath }));
        HashSet<string> allowedWrites = new(StringComparer.Ordinal) { Path.Combine(Home, ".steam") };
        if (CompatDataPath != null)
        {
            Require(CompatDataPath, true, false); Require(CoreCompatDataPath!, true, true);
            if (!CloudPaths.SameDirectoryObject(CompatDataPath, CoreCompatDataPath!)) Fail();
            protectedRoots.Add(CompatDataPath); protectedRoots.Add(CoreCompatDataPath!);
        }
        // A later ancestor RW bind would hide even a genuine earlier RO submount.
        string[] contentAndPrefix = new[] { ContentPath, CoreContentPath }
            .Concat(CompatDataPath == null ? [] : new[] { CompatDataPath, CoreCompatDataPath! })
            .Concat(toolRoot == null ? [] : new[] { toolRoot }).ToArray();
        foreach (NativeReferenceSaveRoot save in SaveRoots)
        {
            if (contentAndPrefix.Any(protectedRoot => Within(protectedRoot, save.Source) || Within(protectedRoot, save.Target))) Fail();
            if (software.SelectMany(item => new[] { item.SourcePath, item.CorePath }).Any(root =>
                Within(save.Source, root) || Within(save.Target, root) || Within(root, save.Source) || Within(root, save.Target))) Fail();
            CloudPaths.CheckNoLinks(save.Source); CloudPaths.CheckNoLinks(save.Target);
            if (save.Source == ContentPath || save.Target == CoreContentPath
                || save.Source == CompatDataPath || save.Target == CoreCompatDataPath
                || !CloudPaths.SameDirectoryObject(save.Source, save.Target)) Fail();
            Require(save.Source, false, true); Require(save.Target, false, true);
            allowedWrites.Add(save.Source); allowedWrites.Add(save.Target);
        }
        foreach (Mount mount in mounts.Where(m => !m.ReadOnly && protectedRoots.Any(root => Within(m.Path, root))))
            if (CloudPaths.DirectoryIdentity(mount.Path).MountId == mount.Id && !allowedWrites.Contains(mount.Path)) Fail();
    }

    private static bool Within(string path, string root)
        => path == root || root == "/" || path.StartsWith(root.TrimEnd('/') + "/", StringComparison.Ordinal);
    private static void VerifyToolFile(string path, string hash, int limit)
    {
        if (hash.Length != 64 || !hash.All(Uri.IsHexDigit)) Fail();
        using FileStream input = CloudPaths.OpenSave(path);
        if (input.Length is <= 0 || input.Length > limit
            || !Convert.ToHexString(System.Security.Cryptography.SHA256.HashData(input)).Equals(hash, StringComparison.OrdinalIgnoreCase)) Fail();
    }
    private static List<Mount> ReadMounts(string text)
    {
        if (text.Length > 16 * 1024 * 1024) Fail();
        List<Mount> result = [];
        foreach (string line in text.Split('\n', StringSplitOptions.RemoveEmptyEntries))
        {
            string[] parts = line.Split(' ');
            if (parts.Length < 10 || Array.IndexOf(parts, "-") < 6) Fail();
            string path = parts[4].Replace("\\040", " ", StringComparison.Ordinal)
                .Replace("\\011", "\t", StringComparison.Ordinal).Replace("\\012", "\n", StringComparison.Ordinal)
                .Replace("\\134", "\\", StringComparison.Ordinal);
            string[] flags = parts[5].Split(',');
            if (!Path.IsPathFullyQualified(path) || flags.Contains("ro") == flags.Contains("rw")) Fail();
            if (!ulong.TryParse(parts[0], NumberStyles.None, CultureInfo.InvariantCulture, out ulong id)) Fail();
            result.Add(new(id, path.TrimEnd('/') is "" ? "/" : path.TrimEnd('/'), flags.Contains("ro")));
        }
        return result;
    }
    // The line number names the failed check in the host log; it carries no path or secret.
    [DoesNotReturn]
    private static void Fail([System.Runtime.CompilerServices.CallerLineNumber] int line = 0)
    {
        Console.Error.WriteLine($"reference plan check failed at NativeReferencePlan.cs:{line}");
        throw new CloudFailure("cloud_setup_unavailable");
    }
}
