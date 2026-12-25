using System.Security.Cryptography;
using System.Runtime.InteropServices;
using System.Text;
using System.Text.Json;

internal static class ArchiveTests
{
    public static async Task<int> Run()
    {
        int passed = 0;
        string temp = Path.Combine(Path.GetTempPath(), "mygs-cloud-tests-" + Guid.NewGuid().ToString("N"));
        Directory.CreateDirectory(temp);
        CloudBinding binding = new(123, "76561198000000000", Path.Combine(temp, "game"), Path.Combine(temp, "home"), "linux_native", null);
        Directory.CreateDirectory(binding.ContentPath); Directory.CreateDirectory(binding.Home);
        async Task Check(string name, Func<Task> test) { await test(); Console.WriteLine("PASS " + name); passed++; }
        try
        {
            await Check("durable archive preserves both contents and deletion metadata without touching originals", async () =>
            {
                MemoryReader local = new("local.save", "local progress"), remote = new("../../remote.save", "remote progress");
                remote.Deleted = "deleted.save";
                string root = Path.Combine(temp, "archive");
                using ICloudPreservedConflict proof = await CloudArchive.Preserve(root, binding, local, remote, default);
                Assert(await proof.Verify(default));
                string completed = Directory.GetDirectories(root, "conflict-*").Single();
                Assert(proof.ManifestPath == Path.Combine(completed, "manifest.json")
                    && proof.LocalFiles?.Files.Count == 1 && proof.RemoteFiles?.Files.Count == 2);
                string[] bytes = Directory.GetFiles(completed, "*.save").Select(File.ReadAllText).Order().ToArray();
                Assert(bytes.SequenceEqual(new[] { "local progress", "remote progress" }));
                using JsonDocument manifest = JsonDocument.Parse(File.ReadAllText(Path.Combine(completed, "manifest.json")));
                Assert(manifest.RootElement.GetProperty("files").GetArrayLength() == 3);
                Assert(!File.Exists(Path.Combine(temp, "remote.save")));
                Assert((File.GetUnixFileMode(completed) & (UnixFileMode.GroupRead | UnixFileMode.OtherRead)) == 0);
                remote.Text = "newer remote progress";
                Assert(!await proof.Verify(default));
            });
            await Check("an identical snapshot is not stored twice and recent snapshots all stay", async () =>
            {
                string root = Path.Combine(temp, "dedup");
                MemoryReader local = new("local.save", "same"), remote = new("remote.save", "same remote");
                using (ICloudPreservedConflict first = await CloudArchive.Preserve(root, binding, local, remote, default))
                using (ICloudPreservedConflict again = await CloudArchive.Preserve(root, binding, local, remote, default))
                {
                    Assert(Directory.GetDirectories(root, "conflict-*").Length == 1);
                    Assert(first.ManifestPath == again.ManifestPath && await again.Verify(default));
                }
                foreach (string text in new[] { "two", "three", "four", "five" })
                {
                    local.Text = text;
                    using ICloudPreservedConflict proof = await CloudArchive.Preserve(root, binding, local, remote, default);
                    Assert(File.Exists(proof.ManifestPath));
                }
                string[] kept = Directory.GetDirectories(root, "conflict-123-*");
                Assert(kept.Length == 5);
                CloudBinding other = binding with { AppId = 456 };
                using (await CloudArchive.Preserve(root, other, local, remote, default)) { }
                Assert(Directory.GetDirectories(root, "conflict-123-*").Length == 5
                    && Directory.GetDirectories(root, "conflict-456-*").Length == 1);
            });
            await Check("snapshots younger than 30 days stay; older ones beyond the newest 3 go; a cap bounds a game", () =>
            {
                string root = Path.Combine(temp, "retention");
                DateTime now = new(2026, 11, 28, 0, 0, 0, DateTimeKind.Utc);
                string Make(int daysAgo, int n)
                {
                    string path = Path.Combine(root, "conflict-123-" + (now - TimeSpan.FromDays(daysAgo)).Ticks.ToString("D19")
                        + "-" + n.ToString("D8"));
                    Directory.CreateDirectory(path);
                    return path;
                }
                string[] old = Enumerable.Range(0, 4).Select(i => Make(40 + i, i)).ToArray();
                string[] young = Enumerable.Range(0, 2).Select(i => Make(29 - i, 10 + i)).ToArray();
                string other = Path.Combine(root, "conflict-456-" + (now - TimeSpan.FromDays(90)).Ticks.ToString("D19") + "-00000000");
                Directory.CreateDirectory(other);
                CloudArchive.Prune(root, "conflict-123-", now);
                // Both young ones and the newest old one are the newest 3; the other old ones go.
                Assert(young.All(Directory.Exists) && Directory.Exists(old[0]) && !old.Skip(1).Any(Directory.Exists));
                Assert(Directory.Exists(other));
                // Many changed sessions within 30 days still keep at most the cap.
                for (int i = 0; i < CloudArchive.MaxSnapshots + 5; i++) Make(1, 100 + i);
                CloudArchive.Prune(root, "conflict-123-", now);
                Assert(Directory.GetDirectories(root, "conflict-123-*").Length == CloudArchive.MaxSnapshots);
                Assert(!young.Any(Directory.Exists));
                // A snapshot the host's journal still names stays, however old.
                string referenced = Make(90, 1);
                File.WriteAllText(Path.Combine(root, "keep-123.json"), "[\"" + Path.GetFileName(referenced) + "\"]");
                CloudArchive.Prune(root, "conflict-123-", now);
                Assert(Directory.Exists(referenced));
                // An unreadable list keeps every snapshot.
                File.WriteAllText(Path.Combine(root, "keep-123.json"), "not json");
                for (int i = 0; i < 5; i++) Make(1, 200 + i);
                int before = Directory.GetDirectories(root, "conflict-123-*").Length;
                CloudArchive.Prune(root, "conflict-123-", now);
                Assert(Directory.GetDirectories(root, "conflict-123-*").Length == before);
                return Task.CompletedTask;
            });
            await Check("hash mismatch leaves no committed manifest or usable proof", async () =>
            {
                MemoryReader local = new("a", "one"), remote = new("b", "two") { CopyText = "bad" };
                string root = Path.Combine(temp, "bad-hash");
                await Failure("conflict_snapshot_changed", () => CloudArchive.Preserve(root, binding, local, remote, default));
                Assert(Directory.GetDirectories(root, "conflict-*").Length == 0);
            });
            await Check("local changes during final remote verification cannot authorize resolution", async () =>
            {
                MemoryReader local = new("a", "one"), remote = new("b", "two");
                using ICloudPreservedConflict proof = await CloudArchive.Preserve(Path.Combine(temp, "network-race"), binding, local, remote, default);
                remote.OnList = () => local.Text = "new unarchived progress";
                Assert(!await proof.Verify(default));
            });
            await Check("oversized streamed response is stopped before archive commit", async () =>
            {
                string root = Path.Combine(temp, "oversize");
                await Failure("conflict_snapshot_too_large", () => CloudArchive.Preserve(root, binding,
                    new MemoryReader("a", "one"), new MemoryReader("b", "two") { CopyText = "too long" }, default));
                Assert(Directory.GetDirectories(root, "conflict-*").Length == 0);
            });
            await Check("file additions during capture invalidate the whole snapshot", async () =>
            {
                MemoryReader remote = new("b", "two") { ChangeAfterCopy = true };
                await Failure("conflict_snapshot_changed", () => CloudArchive.Preserve(Path.Combine(temp, "changed"), binding,
                    new MemoryReader("a", "one"), remote, default));
            });
            await Check("duplicate identities and advertised bounds fail before disk creation", async () =>
            {
                string root = Path.Combine(temp, "duplicates");
                await Failure("conflict_snapshot_invalid", () => CloudArchive.Preserve(root, binding,
                    new MemoryReader("a", "one") { Duplicate = true }, new MemoryReader("b", "two"), default));
                Assert(!Directory.Exists(root));
                await Failure("conflict_snapshot_invalid", () => CloudArchive.Preserve(root, binding,
                    new MemoryReader("a", "one") { AdvertisedSize = CloudArchive.MaxFileBytes + 1 }, new MemoryReader("b", "two"), default));
            });
            await Check("local inventory includes local-only nested files and rehashes changes", async () =>
            {
                string root = Path.Combine(temp, "saves"); Directory.CreateDirectory(Path.Combine(root, "nested"));
                await File.WriteAllTextAsync(Path.Combine(root, "local.sav"), "new progress");
                await File.WriteAllTextAsync(Path.Combine(root, "nested", "other.sav"), "other progress");
                await File.WriteAllTextAsync(Path.Combine(root, "ignored.txt"), "ignore");
                await File.WriteAllTextAsync(Path.Combine(root, "UPPER.SAV"), "case variant progress");
                LocalCloudReader reader = new([new("auto", root, "*.sav", true)]);
                File.SetLastWriteTimeUtc(Path.Combine(root, "local.sav"), DateTimeOffset.FromUnixTimeSeconds(1700000100).UtcDateTime);
                File.SetLastWriteTimeUtc(Path.Combine(root, "nested", "other.sav"), DateTimeOffset.FromUnixTimeSeconds(1700000300).UtcDateTime);
                File.SetLastWriteTimeUtc(Path.Combine(root, "UPPER.SAV"), DateTimeOffset.FromUnixTimeSeconds(1700000200).UtcDateTime);
                Assert((await new LocalCloudReader([new("auto", Path.Combine(temp, "absent"), "*.sav", true)]).List(default)).Saved == null);
                CloudFileSet before = await reader.List(default); Assert(before.Files.Count == 3);
                Assert(before.Saved == 1700000300);
                using MemoryStream copy = new(); await reader.Copy(before.Files[0], copy, default);
                Assert(copy.Length == before.Files[0].Size);
                await File.WriteAllTextAsync(Path.Combine(root, "local.sav"), "updated progress");
                CloudFileSet after = await reader.List(default); Assert(!before.Files.SequenceEqual(after.Files));
            });
            await Check("symlink files and parents cannot escape local snapshot roots", async () =>
            {
                string outside = Path.Combine(temp, "outside.save"); await File.WriteAllTextAsync(outside, "private");
                string root = Path.Combine(temp, "linked"); Directory.CreateDirectory(root);
                File.CreateSymbolicLink(Path.Combine(root, "save"), outside);
                await Failure("cloud_path_unverified", () => new LocalCloudReader([new("auto", root, "*", true)]).List(default));
                string link = Path.Combine(temp, "parent-link"); Directory.CreateSymbolicLink(link, root);
                await Failure("cloud_path_unverified", () => new LocalCloudReader([new("auto", link, "*", true)]).List(default));
                await Failure("cloud_path_unverified", () => { using var ignored = CloudPaths.OpenSave(Path.Combine(root, "save")); return Task.CompletedTask; });
            });
            await Check("an override for the running platform moves files on disk, not their Cloud names", () =>
            {
                // Tricky Towers (437920): Windows LocalLow saves live under Unity's XDG data folder.
                var proton = binding with { Platform = "proton", CompatDataPath = Path.Combine(temp, "prefix") };
                CloudRootOverride[] overrides = [
                    new("MacOS", "=", "WinAppDataLocalLow", "MacAppSupport"),
                    new("Linux", "=", "WinAppDataLocalLow", "LinuxXdgDataHome", "",
                        [("WeirdBeard/Tricky Towers", "unity3d/WeirdBeard/Tricky Towers")])];
                Assert(CloudMapping.ActiveOverrides(binding, overrides).Keys.SequenceEqual(["WinAppDataLocalLow"]));
                Assert(CloudMapping.ActiveOverrides(proton, overrides).Count == 0);
                var rules = CloudMapping.NativeRules(binding, Path.Combine(temp, "core"),
                    [new("WinAppDataLocalLow", "WeirdBeard/Tricky Towers", "save*.xml", "", [])], overrides);
                var save = rules.Single(rule => rule.Name.StartsWith("auto-", StringComparison.Ordinal));
                Assert(save.Root == Path.Combine(binding.Home, ".local/share/unity3d/WeirdBeard/Tricky Towers"));
                Assert(save.StorageRoot == "WinAppDataLocalLow" && save.Relative == "WeirdBeard/Tricky Towers");
                Assert(new CloudRootOverride("Linux", "=", "A", "B", "games", [("Studio", "studio")]).Apply("Studio/Game")
                    == "games/studio/Game");
                foreach (CloudRootOverride bad in new CloudRootOverride[] {
                    new("Linux", "!=", "WinAppDataLocal", "LinuxHome"),
                    new("UnknownOS", "=", "WinAppDataLocal", "LinuxHome"),
                    new("Linux", "=", "WinAppDataLocal", "Nowhere") })
                {
                    try { CloudMapping.ActiveOverrides(binding, [bad]); Assert(false); }
                    catch (CloudFailure failure) when (failure.Reason is "cloud_root_override_unverified" or "cloud_root_unverified") { }
                }
                return Task.CompletedTask;
            });
            await Check("Portal 2 sibling screenshots are preserved with local save files", async () =>
            {
                var rules = CloudMapping.NativeRules(binding, Path.Combine(temp, "core"),
                    [new("gameinstall", "portal2/SAVE/{64BitSteamID}", "*.sav", "", [], "tga")], []);
                string saves = Path.Combine(binding.ContentPath, "portal2/SAVE", binding.SteamId);
                Directory.CreateDirectory(saves);
                await File.WriteAllTextAsync(Path.Combine(saves, "checkpoint.sav"), "progress");
                await File.WriteAllTextAsync(Path.Combine(saves, "checkpoint.tga"), "screenshot");
                await File.WriteAllTextAsync(Path.Combine(saves, "unrelated.txt"), "ignore");
                var snapshot = await new LocalCloudReader(rules).List(default);
                Assert(snapshot.Files.Count == 2 && snapshot.Files.Any(f => f.Name.EndsWith("checkpoint.tga")));
                await Failure("cloud_rule_unverified", () => {
                    CloudMapping.NativeRules(binding, Path.Combine(temp, "core"),
                        [new("GameInstall", "save", "*.sav", "", [], "../*")], []); return Task.CompletedTask; });
            });
            await Check("Portal 2 lowercase gameinstall metadata resolves to the registered content root", () =>
            {
                var rules = CloudMapping.NativeRules(binding, Path.Combine(temp, "core"),
                    [new("gameinstall", "portal2/SAVE/{64BitSteamID}", "*.sav", "", [])], []);
                Assert(rules[1].Root == Path.Combine(binding.ContentPath, "portal2/SAVE", binding.SteamId)
                    && rules[1].StorageRoot == "GameInstall");
                return Task.CompletedTask;
            });
            await Check("mapping binds native Home, XDG and content roots and expands only documented IDs", () =>
            {
                var rules = CloudMapping.NativeRules(binding, Path.Combine(temp, "core"),
                    [new("LinuxHome", "saves/{64BitSteamID}", "*.*", "1", ["Linux"]),
                     new("LinuxXdgConfigHome", "game", "*.sav", "0", []),
                     new("GameInstall", "save", "*", "1", []),
                     new("WinAppDataLocal", "ignored", "*", "1", ["Windows"])], []);
                Assert(rules.Count == 4 && rules[1].Root == Path.Combine(binding.Home, "saves", binding.SteamId)
                    && rules[1].Pattern == "*" && rules[2].Root == Path.Combine(binding.Home, ".config", "game")
                    && rules[3].Root == Path.Combine(binding.ContentPath, "save"));
                return Task.CompletedTask;
            });
            await Check("only the selected Proton Application Data alias normalizes to its proven roaming object", async () =>
            {
                string prefix = Path.Combine(temp, "legacy-alias-prefix");
                string user = Path.Combine(prefix, "pfx/drive_c/users/steamuser");
                string canonical = Path.Combine(user, "AppData/Roaming");
                Directory.CreateDirectory(Path.Combine(canonical, "Cuphead"));
                string alias = Path.Combine(user, "Application Data");
                Directory.CreateSymbolicLink(alias, "./AppData/Roaming");
                string raw = Path.Combine(alias, "Cuphead");
                Assert(CloudPaths.NormalizeProtonSelfAlias(raw, prefix) == Path.Combine(canonical, "Cuphead"));
                CloudPaths.CheckNoLinks(CloudPaths.NormalizeProtonSelfAlias(raw, prefix));
                Directory.Delete(alias);
                Directory.CreateSymbolicLink(alias, canonical);
                await Failure("cloud_path_unverified", () => { CloudPaths.NormalizeProtonSelfAlias(raw, prefix); return Task.CompletedTask; });
                Directory.Delete(alias);
                Directory.CreateSymbolicLink(alias, "../../foreign");
                await Failure("cloud_path_unverified", () => { CloudPaths.NormalizeProtonSelfAlias(raw, prefix); return Task.CompletedTask; });
                File.Delete(alias);
                Directory.CreateDirectory(alias);
                await Failure("cloud_path_unverified", () => { CloudPaths.NormalizeProtonSelfAlias(raw, prefix); return Task.CompletedTask; });
                Directory.Delete(alias);
                Directory.CreateSymbolicLink(alias, "./AppData/Roaming");
                Directory.Move(canonical, canonical + "-retained");
                Directory.CreateSymbolicLink(canonical, canonical + "-retained");
                await Failure("cloud_path_unverified", () => { CloudPaths.NormalizeProtonSelfAlias(raw, prefix); return Task.CompletedTask; });
            });
            await Check("Wine's legacy Local Settings and My Documents aliases normalize only to their proven objects", async () =>
            {
                // The pinned core resolved Split Fiction's WinAppDataLocal through the legacy name.
                string prefix = Path.Combine(temp, "legacy-local-prefix");
                Directory.CreateDirectory(prefix);
                Directory.CreateSymbolicLink(Path.Combine(prefix, "pfx"), ".");
                string user = Path.Combine(prefix, "drive_c/users/steamuser");
                string local = Path.Combine(user, "AppData/Local");
                string documents = Path.Combine(user, "Documents");
                Directory.CreateDirectory(Path.Combine(local, "SplitFiction"));
                Directory.CreateDirectory(Path.Combine(documents, "Game"));
                string settings = Path.Combine(user, "Local Settings");
                Directory.CreateDirectory(settings);
                string localAlias = Path.Combine(settings, "Application Data");
                Directory.CreateSymbolicLink(localAlias, "../AppData/Local");
                string myDocuments = Path.Combine(user, "My Documents");
                Directory.CreateSymbolicLink(myDocuments, "./Documents");
                string raw = Path.Combine(prefix, "pfx/drive_c/users/steamuser/Local Settings/Application Data/SplitFiction");
                Assert(CloudPaths.NormalizeProtonSelfAlias(raw, prefix) == Path.Combine(local, "SplitFiction"));
                CloudPaths.CheckNoLinks(CloudPaths.NormalizeProtonSelfAlias(raw, prefix));
                Assert(CloudPaths.NormalizeProtonSelfAlias(Path.Combine(myDocuments, "Game"), prefix) == Path.Combine(documents, "Game"));
                Assert(CloudPaths.NormalizeProtonSelfAlias(localAlias, prefix) == local);
                // A foreign target, or a linked Local Settings, is refused.
                Directory.Delete(localAlias);
                Directory.CreateSymbolicLink(localAlias, "../../foreign");
                await Failure("cloud_path_unverified", () => { CloudPaths.NormalizeProtonSelfAlias(raw, prefix); return Task.CompletedTask; });
                File.Delete(localAlias);
                Directory.CreateSymbolicLink(localAlias, local);
                await Failure("cloud_path_unverified", () => { CloudPaths.NormalizeProtonSelfAlias(raw, prefix); return Task.CompletedTask; });
                Directory.Delete(localAlias);
                Directory.Move(settings, settings + "-real");
                Directory.CreateSymbolicLink(localAlias.Replace("/Application Data", ""), "./Local Settings-real");
                Directory.CreateSymbolicLink(Path.Combine(settings + "-real", "Application Data"), "../AppData/Local");
                await Failure("cloud_path_unverified", () => { CloudPaths.NormalizeProtonSelfAlias(raw, prefix); return Task.CompletedTask; });
            });
            await Check("only the intentional Proton pfx self-alias can map selected save roots", async () =>
            {
                string prefix = Path.Combine(temp, "self-prefix"); Directory.CreateDirectory(prefix);
                Directory.CreateSymbolicLink(Path.Combine(prefix, "pfx"), ".");
                var proton = binding with { Platform = "proton", CompatDataPath = prefix };
                var rules = CloudMapping.NativeRules(proton, Path.Combine(temp, "core"),
                    [new("WinAppDataRoaming", "Cuphead", "*.sav", "", [])], []);
                Assert(rules[1].Root == Path.Combine(prefix, "drive_c/users/steamuser/AppData/Roaming/Cuphead"));
                string escaped = Path.Combine(temp, "escaped-prefix"); Directory.CreateDirectory(escaped);
                Directory.CreateSymbolicLink(Path.Combine(escaped, "pfx"), "../self-prefix");
                await Failure("cloud_path_unverified", () => {
                    CloudMapping.NativeRules(proton with { CompatDataPath = escaped }, Path.Combine(temp, "core"),
                        [new("WinAppDataRoaming", "Cuphead", "*.sav", "", [])], []); return Task.CompletedTask; });
            });
            await Check("Proton save roots stay inside the selected prefix and use Windows platform rules", () =>
            {
                var proton = binding with { Platform = "proton", CompatDataPath = Path.Combine(temp, "prefix") };
                var rules = CloudMapping.NativeRules(proton, Path.Combine(temp, "core"),
                    [new("WinAppDataRoaming", "Cuphead", "*.sav", "1", ["Windows"]),
                     new("LinuxHome", "ignored", "*", "1", ["Linux"])], []);
                Assert(rules.Count == 2 && rules[1].Root == Path.Combine(temp, "prefix/pfx/drive_c/users/steamuser/AppData/Roaming/Cuphead"));
                return Task.CompletedTask;
            });
            await Check("network diagnostics retain the fixed HTTP category without private exception text", () =>
            {
                var cause = new System.Net.Http.HttpRequestException(System.Net.Http.HttpRequestError.SecureConnectionError,
                    "PRIVATE_URL_CANARY", new System.Net.Sockets.SocketException((int)System.Net.Sockets.SocketError.ConnectionRefused));
                Assert(new CloudDiagnosticFailure("remote_copy", cause).Kind == "http_tls");
                Assert(ProtocolSafety.FailureType(new System.Security.Authentication.AuthenticationException("PRIVATE_TLS_CANARY")) == "tls");
                return Task.CompletedTask;
            });
            await Check("CM-authorized DNS uses TLS without brittle provider suffix guesses", async () =>
            {
                foreach (string host in new[] { "steamcloud-uswest2.s3.amazonaws.com",
                    "steamcloud-singapore.storage.googleapis.com", "steamcloud-kul.s3.dualstack.ap-southeast-5.amazonaws.com",
                    "steamcloud-kul.oss-ap-southeast-3.aliyuncs.com", "future-cm-provider.example.invalid" })
                {
                    Uri uri = NativeCloudDownload.Uri(false, host, "/fixture?signature=fixture");
                    Assert(uri.Scheme == "https" && uri.Port == 443 && uri.Host == host);
                    Assert(NativeCloudDownload.IsAuthorityHeader("Host", host, uri));
                }
                Uri target = NativeCloudDownload.Uri(true, "cloud.example.invalid", "/fixture");
                await Failure("cloud_download_invalid", () => {
                    NativeCloudDownload.IsAuthorityHeader("Host", "different.invalid", target); return Task.CompletedTask; });
                foreach (string host in new[] { "127.0.0.1", "[::1]", "localhost", "host..invalid", "user@host.invalid", "host.invalid:80" })
                    await Failure("cloud_download_malformed_host", () => {
                        NativeCloudDownload.Uri(true, host, "/fixture"); return Task.CompletedTask; });
                await Failure("cloud_download_malformed_path", () => {
                    NativeCloudDownload.Uri(true, "cloud.example.invalid", "relative"); return Task.CompletedTask; });
            });
            await Check("known absent native Cloud declaration differs from failed metadata or quota lookup", () =>
            {
                Assert(CloudCapabilityDecision.Decide(true, false, false, true, false)?.Reason == "cloud_unsupported");
                Assert(CloudCapabilityDecision.Decide(true, false, false, false, false)?.State == "unavailable");
                Assert(CloudCapabilityDecision.Decide(true, false, false, true, true)?.State == "unavailable");
                Assert(CloudCapabilityDecision.Decide(false, true, false, true, true)?.Reason == "cloud_preference_disabled");
                Assert(CloudCapabilityDecision.Decide(true, true, false, true, false) == null);
                return Task.CompletedTask;
            });
            await Check("pinned quota binding preserves 64-bit output and failed queries stay unknown", () =>
            {
                nint table = Marshal.AllocHGlobal(68 * nint.Size), instance = Marshal.AllocHGlobal(nint.Size);
                bool success = true;
                NativeCloudPathResolver.GetQuota callback = (nint self, uint app, out ulong total, out ulong available) => {
                    Assert(self == instance && app == 123);
                    total = success ? 12_345_678_901_234UL : 0; available = 6_000_000_000UL; return success;
                };
                try {
                    Marshal.WriteIntPtr(table, 20 * nint.Size, Marshal.GetFunctionPointerForDelegate(callback));
                    Marshal.WriteIntPtr(instance, table);
                    var quota = new NativeCloudPathResolver(instance).Quota(123);
                    Assert(quota?.Total == 12_345_678_901_234UL && quota?.Available == 6_000_000_000UL);
                    success = false;
                    Assert(new NativeCloudPathResolver(instance).Quota(123) == null);
                } finally { GC.KeepAlive(callback); Marshal.FreeHGlobal(instance); Marshal.FreeHGlobal(table); }
                return Task.CompletedTask;
            });
            await Check("pinned ResolvePath binding passes app root relative and bounds its UTF8 reply", () =>
            {
                nint table = Marshal.AllocHGlobal(68 * nint.Size), instance = Marshal.AllocHGlobal(nint.Size);
                NativeCloudPathResolver.ResolvePath callback = (self, app, root, relative, output, capacity) => {
                    Assert(self == instance && app == 123 && root == 4 && relative == "Cuphead" && capacity == 4096);
                    byte[] value = Encoding.UTF8.GetBytes("/selected/prefix/Cuphead\0");
                    Marshal.Copy(value, 0, output, value.Length); return true;
                };
                try {
                    Marshal.WriteIntPtr(table, 67 * nint.Size, Marshal.GetFunctionPointerForDelegate(callback));
                    Marshal.WriteIntPtr(instance, table);
                    Assert(new NativeCloudPathResolver(instance).Resolve(123, 4, "Cuphead") == "/selected/prefix/Cuphead");
                } finally { GC.KeepAlive(callback); Marshal.FreeHGlobal(instance); Marshal.FreeHGlobal(table); }
                return Task.CompletedTask;
            });
            await Check("directory identity refuses distinct folders and symlink-only aliases", () =>
            {
                string first = Path.Combine(temp, "identity-a"), second = Path.Combine(temp, "identity-b");
                Directory.CreateDirectory(first); Directory.CreateDirectory(second);
                Assert(CloudPaths.SameDirectoryObject(first, first));
                Assert(!CloudPaths.SameDirectoryObject(first, second));
                string alias = Path.Combine(temp, "identity-link"); Directory.CreateSymbolicLink(alias, first);
                Assert(!CloudPaths.SameDirectoryObject(first, alias));
                return Task.CompletedTask;
            });
            await Check("baseline comparison maps API and AutoCloud names without dropping local-only saves", () =>
            {
                var rules = CloudMapping.NativeRules(binding, Path.Combine(temp, "core"),
                    [new("GameInstall", "save", "*.sav", "", [])], []);
                string hash = new('A', 40);
                CloudFileSet local = new("local", [new("api/settings.vdf", 1, hash), new("auto-0/progress.sav", 2, hash)]);
                CloudFileSet remote = new("7", [new("settings.vdf", 1, hash), new("%gameinstall%save/progress.sav", 2, hash)]);
                Assert(CloudMapping.EquivalentFiles(rules, local, remote));
                Assert(!CloudMapping.EquivalentFiles(rules, local, remote with { Files = [new("settings.vdf", 1, hash)] }));
                Assert(!CloudMapping.EquivalentFiles(rules, local, remote with { Files = [new("settings.vdf", 1, hash), new("%GameInstall%save/progress.sav", 3, hash)] }));
                return Task.CompletedTask;
            });
            await Check("a remote file whose target holds a local file the listing left out is flagged", () =>
            {
                CloudBinding game = binding with { ContentPath = Path.Combine(temp, "unlisted-game") };
                Directory.CreateDirectory(game.ContentPath);
                var rules = CloudMapping.NativeRules(game, Path.Combine(temp, "unlisted-core"),
                    [new("GameInstall", "save", "*.sav", "", [])], []);
                string hash = new('A', 40), root = rules.Single(r => r.Name == "auto-0").Root;
                CloudFileSet local = new("local", [new("auto-0/progress.sav", 2, hash)]);
                CloudFileSet remote = new("7", [new("%GameInstall%save/progress.sav", 2, hash), new("%GameInstall%save/old.dat", 3, hash)]);
                Assert(!CloudMapping.UnlistedTargets(rules, local, remote));
                Directory.CreateDirectory(root);
                File.WriteAllText(Path.Combine(root, "old.dat"), "old");
                Assert(CloudMapping.UnlistedTargets(rules, local, remote));
                // A listed file is in every backup already.
                Assert(!CloudMapping.UnlistedTargets(rules, local with { Files = [.. local.Files, new("auto-0/old.dat", 3, hash)] }, remote));
                // A remote file deleted in Cloud writes nothing.
                Assert(!CloudMapping.UnlistedTargets(rules, local, remote with { Files = [new("%GameInstall%save/old.dat", 0, "", true)] }));
                return Task.CompletedTask;
            });
            await Check("core paths must prove every selected save root before transfers", async () =>
            {
                var rules = CloudMapping.NativeRules(binding, Path.Combine(temp, "core"),
                    [new("LinuxHome", "game", "*", "1", [])], []);
                CloudMapping.VerifyCorePaths(binding, rules, (root, relative) => root == "Default"
                    ? Path.Combine(temp, "core/userdata/39734272/123/remote") : Path.Combine(binding.Home, "game"));
                await Failure("prefix_mapping_unverified", () => {
                    CloudMapping.VerifyCorePaths(binding, rules, (root, relative) => root == "Default"
                        ? rules[0].Root : Path.Combine(temp, "wrong-prefix/game")); return Task.CompletedTask; });
                await Failure("prefix_mapping_unverified", () => {
                    CloudMapping.VerifyCorePaths(binding, rules, (root, relative) => null); return Task.CompletedTask; });
            });
            await Check("guessed Proton, root overrides, traversal and broad Home mappings are refused", async () =>
            {
                var install = Path.Combine(temp, "core");
                await Failure("prefix_mapping_unverified", () => { CloudMapping.NativeRules(binding with { Platform = "proton", CompatDataPath = null }, install, [], []); return Task.CompletedTask; });
                await Failure("cloud_root_override_unverified", () => { CloudMapping.NativeRules(binding, install, [], [new("Linux", "!=", "WinAppDataLocal", "LinuxHome")]); return Task.CompletedTask; });
                await Failure("cloud_path_unverified", () => { CloudMapping.NativeRules(binding, install, [new("LinuxHome", "../private", "*", "1", [])], []); return Task.CompletedTask; });
                await Failure("cloud_rule_unverified", () => { CloudMapping.NativeRules(binding, install, [new("LinuxHome", "", "*", "1", [])], []); return Task.CompletedTask; });
                await Failure("cloud_root_unverified", () => { CloudMapping.NativeRules(binding, install, [new("WinAppDataLocal", "game", "*", "1", [])], []); return Task.CompletedTask; });
            });
            await Check("nonprivate or symlink archive destinations cannot receive save bytes", async () =>
            {
                string root = Path.Combine(temp, "public"); Directory.CreateDirectory(root);
                File.SetUnixFileMode(root, UnixFileMode.UserRead | UnixFileMode.UserWrite | UnixFileMode.UserExecute | UnixFileMode.OtherRead);
                await Failure("conflict_archive_not_private", () => CloudArchive.Preserve(root, binding, new MemoryReader("a", "one"), new MemoryReader("b", "two"), default));
                string link = Path.Combine(temp, "archive-link"); Directory.CreateSymbolicLink(link, root);
                await Failure("cloud_path_unverified", () => CloudArchive.Preserve(link, binding, new MemoryReader("a", "one"), new MemoryReader("b", "two"), default));
            });
        }
        finally { Directory.Delete(temp, recursive: true); }
        return passed;
    }

    private static void Assert(bool value) { if (!value) throw new Exception("Archive assertion failed"); }
    private static async Task Failure(string reason, Func<Task> call)
    {
        try { await call(); } catch (CloudFailure failure) when (failure.Reason == reason) { return; }
        throw new Exception("Expected refusal: " + reason);
    }

    private sealed class MemoryReader(string name, string text) : ICloudVersionReader
    {
        public string Text = text;
        public string? CopyText, Deleted;
        public bool Duplicate, ChangeAfterCopy;
        public Action? OnList;
        public long? AdvertisedSize;
        public Task<CloudFileSet> List(CancellationToken token)
        {
            token.ThrowIfCancellationRequested();
            OnList?.Invoke();
            byte[] data = Encoding.UTF8.GetBytes(Text);
            List<CloudFile> files = [new(name, AdvertisedSize ?? data.Length, Convert.ToHexString(SHA1.HashData(data)))];
            if (Duplicate) files.Add(files[0]);
            if (Deleted != null) files.Add(new(Deleted, 0, "", true));
            return Task.FromResult(new CloudFileSet("version", files));
        }
        public async Task Copy(CloudFile file, Stream destination, CancellationToken token)
        {
            await destination.WriteAsync(Encoding.UTF8.GetBytes(CopyText ?? Text), token);
            if (ChangeAfterCopy) Deleted = "changed-during-copy";
        }
    }
}
