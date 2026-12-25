using System.Buffers.Binary;
using System.Security.Cryptography;
using System.Text;
using System.Text.RegularExpressions;

/// <summary>
/// Reads, without loading it, which method each vtable slot of Valve's 64-bit steamclient.so holds,
/// and checks the slots MyGS and OpenSteamworks call. Valve's IPC proxies (IClientXxxMap) name the
/// method they marshal with a string, so a slot's name is the first identifier string its code loads
/// (the approach of local/valve-latest/analysis/vtnames.py, which reproduces OpenSteamworks' own dumped
/// tables on build 1745623383). A slot with no such string is accepted only between two named slots that
/// are where the expected table puts them. The engine and controller are not IPC proxies: they are
/// checked against the anchors of the last build verified by hand.
/// </summary>
internal static class SteamClientProbe
{
    internal sealed record Report(bool Passed, string? Interface, string? Method, string? Found,
        string[] SteamClientVersions, IReadOnlyDictionary<string, int> CompatSlots,
        IReadOnlyDictionary<string, ulong> Vtables)
    {
        public string Failure => $"{Interface}.{Method} {Found}";
    }

    /// Every interface method MyGS or OpenSteamworks 1.2.2 calls (traced over the IL with
    /// tools/trace-osw-calls; regenerate it when OpenSteamworks changes), except the compatibility
    /// methods MyGS calls itself at the slots the probe finds.
    internal static readonly string[] Required =
    [
        "IClientAppManager.BIsAppUpToDate", "IClientAppManager.BIsDownloadingEnabled",
        "IClientAppManager.BIsWaitingForInstalledApps", "IClientAppManager.GetAppAutoUpdateDelayedUntilTime",
        "IClientAppManager.GetAppDependencies", "IClientAppManager.GetAppDownloadQueueIndex",
        "IClientAppManager.GetAppInstallDir", "IClientAppManager.GetAppInstallState",
        "IClientAppManager.GetAppsInFolder", "IClientAppManager.GetDownloadingAppID",
        "IClientAppManager.GetDownloadStats", "IClientAppManager.GetNumInstalledApps",
        "IClientAppManager.GetNumLibraryFolders", "IClientAppManager.GetUpdateInfo",
        "IClientAppManager.SetDownloadingEnabled",
        "IClientApps.GetAppData", "IClientApps.GetAppDataSection", "IClientApps.GetMultipleAppDataSections",
        "IClientConfigStore.GetBinary", "IClientConfigStore.GetBool", "IClientConfigStore.GetFloat",
        "IClientConfigStore.GetInt", "IClientConfigStore.GetString", "IClientConfigStore.GetUint64",
        "IClientController.RunFrame",
        "IClientRemoteStorage.GetQuota", "IClientRemoteStorage.GetRemoteStorageSyncState",
        "IClientRemoteStorage.HaveLatestFilesLocally", "IClientRemoteStorage.IsAppSyncInProgress",
        "IClientRemoteStorage.IsCloudEnabledForAccount", "IClientRemoteStorage.IsCloudEnabledForApp",
        "IClientRemoteStorage.ResolvePath", "IClientRemoteStorage.ResolveSyncConflict",
        "IClientRemoteStorage.SynchronizeApp",
        "IClientSharedConnection.AllocateSharedConnection", "IClientSharedConnection.BPopReceivedMessage",
        "IClientSharedConnection.RegisterEMsgHandler", "IClientSharedConnection.RegisterServiceMethodHandler",
        "IClientSharedConnection.ReleaseSharedConnection", "IClientSharedConnection.SendMessage",
        "IClientSharedConnection.SendMessageAndAwaitResponse",
        "IClientUser.BConnected", "IClientUser.BGetAppPlaytimeMap", "IClientUser.BGetAppsLastPlayedMap",
        "IClientUser.BHasCachedCredentials", "IClientUser.BIsOtherSessionPlaying", "IClientUser.BIsSubscribedApp",
        "IClientUser.BLoggedOn", "IClientUser.EConnect", "IClientUser.GetAppLastPlayedTime", "IClientUser.GetSteamID",
        "IClientUser.GetSubscribedApps", "IClientUser.LogOff", "IClientUser.LogOn", "IClientUser.LogOnOffline",
        "IClientUser.SetAccountNameForCachedCredentialLogin", "IClientUser.SetLoginToken",
        "IClientUtils.BIsGlobalInstance", "IClientUtils.GetInstallPath", "IClientUtils.GetOfflineMode",
        "IClientUtils.SetClientUIProcess", "IClientUtils.SetCurrentUIMode", "IClientUtils.SetLauncherType",
        "IClientUtils.SetOfflineMode", "IClientUtils.SetSpew",
        "IClientEngine.BReleaseSteamPipe", "IClientEngine.BShutdownIfAllPipesClosed", "IClientEngine.ConCommandInit",
        "IClientEngine.ConnectToGlobalUser", "IClientEngine.CreateGlobalUser", "IClientEngine.CreateSteamPipe",
        "IClientEngine.ReleaseUser", "IClientEngine.RunFrame",
        // OpenSteamworks' SteamClient constructor asks the engine for every interface.
        .. Interfaces("IClientEngine.GetIClient", "AppDisableUpdate", "AppManager", "Apps", "Audio", "Billing",
            "Compat", "ConfigStore", "Controller", "ControllerSerialized", "DepotBuilder", "Friends",
            "GameCoordinator", "GameNotifications", "GameStats", "HTMLSurface", "HTTP", "Inventory", "Matchmaking",
            "MatchmakingServers", "Music", "NetworkDeviceManager", "Networking", "NetworkingMessages",
            "NetworkingSockets", "NetworkingSocketsSerialized", "NetworkingUtils", "NetworkingUtilsSerialized",
            "ParentalSettings", "Parties", "ProductBuilder", "RemoteClientManager", "RemotePlay", "RemoteStorage",
            "Screenshots", "Shader", "SharedConnection", "Shortcuts", "StreamClient", "StreamLauncher",
            "SystemAudioManager", "SystemDisplayManager", "SystemDockManager", "SystemManager", "SystemPerfManager",
            "Timeline", "UGC", "UnifiedMessages", "User", "UserStats", "Utils", "Video", "VR"),
    ];

    /// The compatibility methods MyGS calls itself, with the shape of each IPC proxy on build 1745623383:
    /// the byte length up to its first return and the SHA-256 of those bytes with call targets,
    /// RIP-relative displacements and the two 32-bit method ids masked (Shape). The same shape means the
    /// same argument serialization; any other shape leaves that method unused.
    internal static readonly IReadOnlyDictionary<string, (int Length, string Sha256)> CompatShapes =
        new Dictionary<string, (int, string)>
        {
            ["BIsCompatLayerEnabled"] = (274, "bcddb6fe1f66a3d22448bd0f49e2b9ebcd52516355c0e5114e1636e7a014d2c3"),
            ["SpecifyCompatTool"] = (365, "ea39d17fbaee4bc301d04299136156e7f379bc0b917cf02842ace5a6f1fac9bf"),
            ["BIsCompatibilityToolEnabled"] = (300, "8bfb65aee3c0cb3bfe3d37ae24950aa85be178b118c26e3b7ab1b33a007dd398"),
            ["GetCompatToolName"] = (300, "da6db222cc8d5e1413e07bdec4da3275533d5676b2ca6021cac1ce3f7252beb5"),
            ["GetCompatToolMappingPriority"] = (300, "d3b5ac838d40c1cadc15cc31b129200946bb2d8ac3acc8852c4532ea8f9d3974"),
        };

    /// Classes that implement an interface without an IPC proxy, with the named slots of the last
    /// build verified by hand (1745623383). "?" is a slot with no name string.
    internal static readonly IReadOnlyDictionary<string, (string Class, string[] Anchors, bool Complete)> Implementations =
        new Dictionary<string, (string, string[], bool)>
        {
            // CSteamClient's primary vtable is IClientEngine exactly: its length is an anchor too.
            ["IClientEngine"] = ("CSteamClient", Anchored(86, (0, "Steam3Master"), (2, "steam_master_ipc_name_override"),
                (4, "Steam3Master"), (11, "SetNotificationPosition"), (28, "SetNotificationPosition"),
                (29, "SetNotificationInset"), (30, "ValveHookScreenshots"), (31, "ValveIsScreenshotsHooked"),
                (32, "SteamOS"), (45, "BOverlayNeedsPresent")), true),
            // CSteamController begins with IClientController's five slots and adds its own after them.
            ["IClientController"] = ("CSteamController", Anchored(5, (2, "Master")), false),
        };

    private static IEnumerable<string> Interfaces(string prefix, params string[] names) => names.Select(name => prefix + name);
    private static string[] Anchored(int length, params (int Slot, string Name)[] anchors)
    {
        string[] table = Enumerable.Repeat("?", length).ToArray();
        foreach ((int slot, string name) in anchors) table[slot] = name;
        return table;
    }

    /// Probes a library file. `expected` gives each interface's slot order as OpenSteamworks declares it.
    public static Report Probe(string library, IReadOnlyDictionary<string, string[]> expected)
    {
        ElfImage image = ElfImage.Read(library);
        Dictionary<string, string[]> actual = new(StringComparer.Ordinal);
        Dictionary<string, ulong> vtables = new(StringComparer.Ordinal);
        foreach (string name in expected.Keys)
        {
            if (Implementations.TryGetValue(name, out var implementation))
            {
                if (image.PrimaryVtable(implementation.Class) is (ulong address, ulong[] slots))
                { actual[name] = slots.Select(image.NameOf).ToArray(); vtables[name] = address; }
            }
            else if (image.LongestVtable(name + "Map") is (ulong address, ulong[] slots))
            { actual[name] = slots.Select(image.NameOf).ToArray(); vtables[name] = address; }
        }
        Report report = Compare(actual, expected, Required);
        Dictionary<string, int> compat = [];
        if (actual.TryGetValue("IClientCompat", out string[]? table)
            && image.LongestVtable("IClientCompatMap") is (_, ulong[] functions))
            foreach ((string method, (int length, string sha256)) in CompatShapes)
            {
                int[] found = Enumerable.Range(0, table.Length).Where(slot => table[slot] == method).ToArray();
                if (found.Length == 1 && image.Code(functions[found[0]], length) is byte[] code
                    && Convert.ToHexStringLower(SHA256.HashData(Shape(code))) == sha256)
                    compat[method] = found[0];
            }
        return report with { SteamClientVersions = image.SteamClientVersions(), CompatSlots = compat, Vtables = vtables };
    }

    /// The pure check: every required method sits where `expected` puts it in `actual`.
    public static Report Compare(IReadOnlyDictionary<string, string[]> actual, IReadOnlyDictionary<string, string[]> expected,
        IEnumerable<string> required)
    {
        foreach (string entry in required)
        {
            string iface = entry[..entry.IndexOf('.')], method = entry[(entry.IndexOf('.') + 1)..];
            Report Refuse(string found) => new(false, iface, method, found, [], new Dictionary<string, int>(), new Dictionary<string, ulong>());
            if (!expected.TryGetValue(iface, out string[]? declared)) return Refuse("is not declared by OpenSteamworks");
            int slot = Array.IndexOf(declared, method);
            if (slot < 0) return Refuse("is not declared by OpenSteamworks");
            if (!actual.TryGetValue(iface, out string[]? table)) return Refuse("has no vtable in this build");
            // Proxy names follow OpenSteamworks (Valve may append slots); a class without a proxy follows its hand-verified anchors.
            (string[] reference, bool complete) = Implementations.TryGetValue(iface, out var known)
                ? (known.Anchors, known.Complete) : (declared, false);
            // Every hand-verified anchor must be in place, not only the nearest ones.
            if (known.Anchors != null)
                foreach (int anchor in Enumerable.Range(0, reference.Length).Where(index => reference[index] != "?"))
                    if (anchor >= table.Length || table[anchor] != reference[anchor])
                        return Refuse($"slot {anchor} holds {(anchor < table.Length ? table[anchor] : "nothing")}, expected {reference[anchor]}");
            string? problem = SlotProblem(table, reference, complete, slot);
            if (problem != null) return Refuse(problem);
        }
        return new(true, null, null, null, [], new Dictionary<string, int>(), new Dictionary<string, ulong>());
    }

    private static string? SlotProblem(string[] table, string[] reference, bool complete, int slot)
    {
        if (complete && table.Length != reference.Length) return $"vtable has {table.Length} slots, expected {reference.Length}";
        int limit = Math.Min(table.Length, reference.Length);
        if (slot >= limit) return $"slot {slot} is missing";
        // A slot named in both tables is evidence; a name only one side knows is not.
        bool Named(int index) => table[index] != "?" && reference[index] != "?";
        if (Named(slot)) return table[slot] == reference[slot] ? null : $"slot {slot} holds {table[slot]}";
        // An unnamed slot: the nearest named slots on both sides must be where expected.
        int previous = Enumerable.Range(0, slot).Reverse().FirstOrDefault(Named, -1);
        int next = Enumerable.Range(slot + 1, limit - slot - 1).FirstOrDefault(Named, -1);
        if (previous < 0 && next < 0) return $"slot {slot} is unnamed with no named slot beside it";
        foreach (int anchor in new[] { previous, next })
            if (anchor >= 0 && table[anchor] != reference[anchor])
                return $"slot {slot} is unnamed and slot {anchor} holds {table[anchor]}";
        return null;
    }

    /// Code with its build-dependent operands zeroed: call and jump targets, RIP-relative displacements,
    /// and 32-bit immediates stored to the stack (Valve's IPC method ids).
    internal static byte[] Shape(ReadOnlySpan<byte> code)
    {
        byte[] c = code.ToArray();
        for (int i = 0; i < c.Length;)
        {
            byte b = c[i];
            if (b is 0xe8 or 0xe9 && i + 5 <= c.Length) { c.AsSpan(i + 1, 4).Clear(); i += 5; }
            else if (b == 0xc7 && i + 8 <= c.Length && c[i + 1] == 0x44 && c[i + 2] == 0x24) { c.AsSpan(i + 4, 4).Clear(); i += 8; }
            else if (b is 0x48 or 0x4c && i + 7 <= c.Length && c[i + 1] is 0x8d or 0x8b or 0x89 or 0x3b or 0x39 && (c[i + 2] & 0xc7) == 0x05)
            { c.AsSpan(i + 3, 4).Clear(); i += 7; }
            else if (b is 0x8b or 0x89 or 0x8d && i + 6 <= c.Length && (c[i + 1] & 0xc7) == 0x05) { c.AsSpan(i + 2, 4).Clear(); i += 6; }
            else i++;
        }
        return c;
    }

    /// The expected tables from OpenSteamworks' generated vtable structs, in declaration (slot) order.
    public static IReadOnlyDictionary<string, string[]> OpenSteamworksTables(System.Reflection.Assembly assembly)
    {
        Dictionary<string, string[]> tables = new(StringComparer.Ordinal);
        foreach (string iface in Required.Select(entry => entry[..entry.IndexOf('.')]).Append("IClientCompat").Distinct())
        {
            Type? type = assembly.GetType("OpenSteamworks.Generated." + iface + "_VT");
            if (type == null) continue;
            tables[iface] = type.GetFields(System.Reflection.BindingFlags.Instance | System.Reflection.BindingFlags.Public
                    | System.Reflection.BindingFlags.NonPublic).OrderBy(field => field.MetadataToken)
                .Select(field => field.Name.EndsWith("VTPtr", StringComparison.Ordinal) ? field.Name[..^5] : field.Name).ToArray();
        }
        return tables;
    }

    /// A minimal reader for an x86-64 ELF shared object: loadable segments and R_X86_64_RELATIVE relocations.
    internal sealed class ElfImage
    {
        private readonly byte[] data;
        private readonly (ulong Address, ulong Offset, ulong Size)[] segments;
        private readonly ulong[] relocated; private readonly ulong[] relocationValues;   // sorted by address
        private readonly ulong[] referenced; private readonly ulong[] referencedFrom;     // sorted by value
        private static readonly Regex Identifier = new("^[A-Za-z_][A-Za-z0-9_]{1,100}$", RegexOptions.CultureInvariant);

        private ElfImage(byte[] data, (ulong, ulong, ulong)[] segments, List<(ulong Address, ulong Value)> relocations)
        {
            this.data = data; this.segments = segments;
            relocations.Sort((a, b) => a.Address.CompareTo(b.Address));
            relocated = relocations.Select(r => r.Address).ToArray(); relocationValues = relocations.Select(r => r.Value).ToArray();
            relocations.Sort((a, b) => a.Value.CompareTo(b.Value));
            referenced = relocations.Select(r => r.Value).ToArray(); referencedFrom = relocations.Select(r => r.Address).ToArray();
        }

        public static ElfImage Read(string path)
        {
            byte[] data;
            using (FileStream file = new(path, FileMode.Open, FileAccess.Read, FileShare.Read))
            {
                if (file.Length is < 64 or > 256 * 1024 * 1024) throw new InvalidDataException("library size");
                data = new byte[file.Length]; file.ReadExactly(data);
            }
            ReadOnlySpan<byte> d = data;
            if (!d[..4].SequenceEqual("\u007fELF"u8) || d[4] != 2 || d[5] != 1 || BinaryPrimitives.ReadUInt16LittleEndian(d[18..]) != 62)
                throw new InvalidDataException("not an x86-64 ELF");
            ulong U64(ulong at) => at + 8 <= (ulong)data.Length ? BinaryPrimitives.ReadUInt64LittleEndian(data.AsSpan((int)at)) : throw new InvalidDataException("truncated");
            ulong phoff = U64(0x20), shoff = U64(0x28);
            int phentsize = BinaryPrimitives.ReadUInt16LittleEndian(d[0x36..]), phnum = BinaryPrimitives.ReadUInt16LittleEndian(d[0x38..]);
            int shentsize = BinaryPrimitives.ReadUInt16LittleEndian(d[0x3a..]), shnum = BinaryPrimitives.ReadUInt16LittleEndian(d[0x3c..]);
            List<(ulong, ulong, ulong)> segments = [];
            for (int i = 0; i < phnum; i++)
            {
                ulong at = phoff + (ulong)(i * phentsize);
                if (U64(at) is var word && (uint)word == 1) segments.Add((U64(at + 16), U64(at + 8), U64(at + 32)));
            }
            List<(ulong, ulong)> relocations = [];
            for (int i = 0; i < shnum; i++)
            {
                ulong at = shoff + (ulong)(i * shentsize);
                if ((uint)(U64(at) >> 32) != 4) continue;   // sh_type SHT_RELA
                ulong offset = U64(at + 24), size = U64(at + 32);
                if (offset + size > (ulong)data.Length) throw new InvalidDataException("relocations");
                for (ulong entry = offset; entry + 24 <= offset + size; entry += 24)
                    if ((uint)U64(entry + 8) == 8) relocations.Add((U64(entry), U64(entry + 16)));   // R_X86_64_RELATIVE
            }
            if (segments.Count == 0 || relocations.Count == 0) throw new InvalidDataException("no relocations");
            return new(data, segments.ToArray(), relocations);
        }

        private long Offset(ulong address)
        {
            foreach ((ulong start, ulong offset, ulong size) in segments)
                if (address >= start && address < start + size) return (long)(offset + address - start);
            return -1;
        }
        private ulong Address(long offset)
        {
            foreach ((ulong start, ulong fileOffset, ulong size) in segments)
                if ((ulong)offset >= fileOffset && (ulong)offset < fileOffset + size) return start + (ulong)offset - fileOffset;
            return 0;
        }
        private ulong? Relocation(ulong address)
        {
            int index = Array.BinarySearch(relocated, address);
            return index >= 0 ? relocationValues[index] : null;
        }
        private IEnumerable<ulong> ReferencesTo(ulong value)
        {
            int index = Array.BinarySearch(referenced, value);
            if (index < 0) yield break;
            while (index > 0 && referenced[index - 1] == value) index--;
            for (; index < referenced.Length && referenced[index] == value; index++) yield return referencedFrom[index];
        }

        /// Each vtable of `cls`: the address of its first function slot and the function addresses.
        private IEnumerable<(ulong Address, ulong[] Slots, long OffsetToTop)> Vtables(string cls)
        {
            byte[] name = Encoding.ASCII.GetBytes("\0" + cls.Length + cls + "\0");
            int position = data.AsSpan().IndexOf(name);
            if (position < 0) yield break;
            ulong text = Address(position + 1);
            foreach (ulong nameField in ReferencesTo(text))
                foreach (ulong typeinfoSlot in ReferencesTo(nameField - 8))
                {
                    List<ulong> slots = [];
                    for (ulong slot = typeinfoSlot + 8; Relocation(slot) is ulong function; slot += 8) slots.Add(function);
                    long top = Offset(typeinfoSlot - 8);
                    yield return (typeinfoSlot + 8, slots.ToArray(), top < 0 ? -1 : BinaryPrimitives.ReadInt64LittleEndian(data.AsSpan((int)top)));
                }
        }

        public (ulong, ulong[])? LongestVtable(string cls)
            => Vtables(cls).OrderByDescending(table => table.Slots.Length).Select(table => ((ulong, ulong[])?)(table.Address, table.Slots)).FirstOrDefault();
        public (ulong, ulong[])? PrimaryVtable(string cls)
            => Vtables(cls).Where(table => table.OffsetToTop == 0).OrderByDescending(table => table.Slots.Length)
                .Select(table => ((ulong, ulong[])?)(table.Address, table.Slots)).FirstOrDefault();

        public byte[]? Code(ulong function, int length)
        {
            long offset = Offset(function);
            return offset < 0 || offset + length > data.Length ? null : data.AsSpan((int)offset, length).ToArray();
        }

        /// The first identifier string the function's code loads with a RIP-relative LEA, or "?".
        public string NameOf(ulong function)
        {
            long offset = Offset(function);
            if (offset < 0) return "?";
            ReadOnlySpan<byte> code = data.AsSpan((int)offset, (int)Math.Min(400, data.Length - offset));
            for (int i = 0; i + 7 <= code.Length; i++)
            {
                if (code[i] is not (0x48 or 0x4c) || code[i + 1] != 0x8d || (code[i + 2] & 0xc7) != 0x05) continue;
                ulong target = function + (ulong)i + 7 + (ulong)(long)BinaryPrimitives.ReadInt32LittleEndian(code[(i + 3)..]);
                long text = Offset(target);
                if (text < 0) continue;
                ReadOnlySpan<byte> bytes = data.AsSpan((int)text, (int)Math.Min(128, data.Length - text));
                int end = bytes.IndexOf((byte)0);
                string candidate = Encoding.ASCII.GetString(end < 0 ? bytes : bytes[..end]);
                if (Identifier.IsMatch(candidate) && !candidate.StartsWith("IClient", StringComparison.Ordinal)
                    && !candidate.StartsWith("IRegistry", StringComparison.Ordinal)) return candidate;
            }
            return "?";
        }

        /// The SteamClient interface versions the library names, such as SteamClient023.
        public string[] SteamClientVersions()
        {
            SortedSet<string> versions = new(StringComparer.Ordinal);
            ReadOnlySpan<byte> marker = "\0SteamClient0"u8;
            for (int at = 0, found; (found = data.AsSpan(at).IndexOf(marker)) >= 0; at += found + 1)
            {
                int start = at + found + 1;
                if (start + 15 <= data.Length && char.IsAsciiDigit((char)data[start + 12]) && char.IsAsciiDigit((char)data[start + 13])
                    && data[start + 14] == 0) versions.Add(Encoding.ASCII.GetString(data, start, 14));
            }
            return versions.ToArray();
        }
    }
}
