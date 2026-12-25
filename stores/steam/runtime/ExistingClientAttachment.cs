using System.Diagnostics;
using System.Globalization;
using System.Runtime.InteropServices;
using System.Text;
using System.Text.RegularExpressions;

/// <summary>A read-only identity check for an existing native core. Never creates or stops a Steam process.</summary>
internal sealed class ExistingClientAttachment
{
    // Any Valve build may be attached: the probe of the library this helper loads decides, not a
    // build number or file hash. The owner's mapped library must belong to the same installation.
    private static readonly string[] ClientLibraries = ["linux64/steamclient.so", "linux32/steamclient.so", "ubuntu12_32/steamclient.so"];
    public string Root { get; }
    public string Home { get; }
    public int ClientPid { get; }
    public string ManifestVersion { get; }
    private readonly long started;
    private ExistingClientAttachment(string root, string home, int pid, long started, string manifest)
    { Root = root; Home = home; ClientPid = pid; this.started = started; ManifestVersion = manifest; }

    public static ExistingClientAttachment Inspect(string root, string home)
    {
        root = CanonicalDirectory(root); home = CanonicalDirectory(home);
        string manifest = CheckManifest(ReadSmallFile(Path.Combine(root, "package", "steam_client_ubuntu12.manifest"), 65_536));
        if (CanonicalDirectory(Environment.GetEnvironmentVariable("HOME") ?? "") != home
            || Environment.GetEnvironmentVariable("MYGS_STEAM_CORE_BOOTSTRAPPED") != null
            || (Environment.GetEnvironmentVariable("LD_PRELOAD") ?? "").Contains("libmygs-steam-bootstrap", StringComparison.Ordinal))
            throw new CloudFailure("official_client_attach_environment_invalid");
        bool mapped = new[] { "root", "steam" }.Any(name =>
        {
            try { return CanonicalDirectory(Path.Combine(home, ".steam", name)) == root; }
            catch { return false; }
        });
        if (!mapped) throw new CloudFailure("official_client_mapping_unverified");
        VerifyLibrary(root, "linux64/steamclient.so");
        string pidText;
        try { pidText = ReadSmallFile(Path.Combine(home, ".steam", "steam.pid"), 32).Trim(); }
        catch { throw new CloudFailure("official_client_not_running"); }
        if (!int.TryParse(pidText, NumberStyles.None, CultureInfo.InvariantCulture, out int pid) || pid <= 1 || pid == Environment.ProcessId)
            throw new CloudFailure("official_client_not_running");
        long started = ProcessIdentity(pid);
        string maps = ReadSmallFile("/proc/" + pid + "/maps", 4 * 1024 * 1024);
        var loaded = maps.Split('\n').Select(line => line.Split(' ', 6, StringSplitOptions.RemoveEmptyEntries))
            .Where(parts => parts.Length == 6).Select(parts => parts[5].Replace("\\040", " ", StringComparison.Ordinal)).ToHashSet(StringComparer.Ordinal);
        string? ownerLibrary = ClientLibraries.FirstOrDefault(path => loaded.Contains(Path.Combine(root, path)));
        if (ownerLibrary == null) throw new CloudFailure("official_client_mapping_unverified");
        VerifyLibrary(root, ownerLibrary);
        Dictionary<string, string> environment = ReadOwnerEnvironment(pid);
        if (!environment.TryGetValue("HOME", out string? ownerHome) || CanonicalDirectory(ownerHome) != home)
            throw new CloudFailure("official_client_mapping_unverified");
        CheckXdg(home, environment, name => Environment.GetEnvironmentVariable(name));
        return new(root, home, pid, started, manifest);
    }

    public void CheckStillCurrent()
    {
        try
        {
            if (ProcessIdentity(ClientPid) != started || ReadSmallFile(Path.Combine(Home, ".steam", "steam.pid"), 32).Trim()
                != ClientPid.ToString(CultureInfo.InvariantCulture)) throw new CloudFailure("official_client_replaced");
            if (CheckManifest(ReadSmallFile(Path.Combine(Root, "package", "steam_client_ubuntu12.manifest"), 65_536)) != ManifestVersion)
                throw new CloudFailure("official_client_replaced");
        }
        catch { throw new CloudFailure("official_client_replaced"); }
    }

    /// The installation's one build number. It only identifies the build; the probe decides support.
    internal static string CheckManifest(string manifest)
    {
        MatchCollection matches = Regex.Matches(manifest, "\"version\"\\s*\"([1-9][0-9]{0,18})\"", RegexOptions.CultureInvariant);
        if (matches.Count != 1) throw new CloudFailure("official_client_version_unsupported");
        return matches[0].Groups[1].Value;
    }

    internal static void CheckOperation(string? operation)
    {
        if (operation is "login" or "logoff") throw new CloudFailure("attached_client_auth_owned_by_steam");
    }

    internal static void CheckXdg(string home, IReadOnlyDictionary<string, string> owner, Func<string, string?> caller)
    {
        foreach ((string name, string suffix) in new[] { ("XDG_CONFIG_HOME", ".config"), ("XDG_DATA_HOME", ".local/share") })
        {
            string expected = Path.Combine(home, suffix);
            string actual = owner.TryGetValue(name, out string? value) && !string.IsNullOrEmpty(value) ? value : expected;
            string inherited = caller(name) is string supplied && !string.IsNullOrEmpty(supplied) ? supplied : expected;
            if (!Path.IsPathFullyQualified(actual) || !Path.IsPathFullyQualified(inherited)
                || Path.GetFullPath(actual) != expected || Path.GetFullPath(inherited) != expected)
                throw new CloudFailure("official_client_xdg_mapping_unverified");
        }
    }

    private static void VerifyLibrary(string root, string relative)
    {
        try
        {
            using FileStream library = CloudPaths.OpenSave(CloudPaths.Under(root, relative));
            if (library.Length is 0 or > 128 * 1024 * 1024) throw new CloudFailure("official_client_library_unverified");
        }
        catch { throw new CloudFailure("official_client_library_unverified"); }
    }

    public static string CanonicalDirectory(string path)
    {
        if (!Path.IsPathFullyQualified(path) || path.Length > 4096 || !Directory.Exists(path))
            throw new CloudFailure("official_client_mapping_unverified");
        nint resolved = realpath(path, nint.Zero);
        if (resolved == nint.Zero) throw new CloudFailure("official_client_mapping_unverified");
        try { return Marshal.PtrToStringUTF8(resolved) ?? throw new CloudFailure("official_client_mapping_unverified"); }
        finally { free(resolved); }
    }

    private static long ProcessIdentity(int pid)
    {
        try
        {
            if (statx(-100, "/proc/" + pid, 0, 8, out Statx stat) != 0 || stat.Uid != geteuid())
                throw new CloudFailure("official_client_not_running");
            using Process process = Process.GetProcessById(pid);
            if (process.HasExited) throw new CloudFailure("official_client_not_running");
            return process.StartTime.ToUniversalTime().Ticks;
        }
        catch { throw new CloudFailure("official_client_not_running"); }
    }

    private static Dictionary<string, string> ReadOwnerEnvironment(int pid)
    {
        // Retain only mapping values. Never return, log or forward the complete environment.
        string data = ReadSmallFile("/proc/" + pid + "/environ", 1024 * 1024);
        HashSet<string> names = ["HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME"];
        Dictionary<string, string> result = new(StringComparer.Ordinal);
        foreach (string item in data.Split('\0'))
        {
            int split = item.IndexOf('=');
            if (split > 0 && names.Contains(item[..split])) result[item[..split]] = item[(split + 1)..];
        }
        return result;
    }

    private static string ReadSmallFile(string path, int limit)
    {
        using FileStream file = CloudPaths.OpenSave(path);
        using MemoryStream output = new();
        byte[] buffer = new byte[4096]; int count;
        while ((count = file.Read(buffer)) != 0)
        {
            if (output.Length + count > limit) throw new CloudFailure("official_client_mapping_unverified");
            output.Write(buffer, 0, count);
        }
        return Encoding.UTF8.GetString(output.GetBuffer(), 0, (int)output.Length);
    }

    [StructLayout(LayoutKind.Explicit, Size = 256)] private struct Statx { [FieldOffset(20)] public uint Uid; }
    [DllImport("libc", SetLastError = true)] private static extern int statx(int fd, string path, int flags, uint mask, out Statx status);
    [DllImport("libc")] private static extern uint geteuid();
    [DllImport("libc", SetLastError = true)] private static extern nint realpath(string path, nint resolved);
    [DllImport("libc")] private static extern void free(nint pointer);
}
