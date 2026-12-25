using System.Globalization;
using System.Runtime.InteropServices;
using System.Text;
using OpenSteamworks;
using OpenSteamworks.Callbacks;
using OpenSteamworks.Callbacks.Structs;
using OpenSteamworks.Data;
using OpenSteamworks.Data.Enums;

// Method signatures and callback IDs are from OpenSteamworks 1.2.2, MIT.
// The flags select API storage and configured Auto-Cloud roots in the verified view.
internal sealed class NativeCloudCore(ISteamClient client, string managedHome, string steamRoot, string? archiveRoot = null,
    Action? checkAttachment = null, NativeReferencePlan? reference = null, IReadOnlyDictionary<string, int>? compatSlots = null)
    : ICloudBaselineCore, ICloudCapabilityCore
{
    private NativeCompat Compat => new(client.IClientCompat is CppSourceGen.ICppClass native ? native.ObjectPtr : 0,
        compatSlots ?? new Dictionary<string, int>());

    private string? requestedCompatTool;
    private string? compatSelectionFailure;
    private bool placeholderSettling;
    private uint lastSyncApp;
    private string? lastSyncDirection;
    private long lastSyncStarted;
    private bool lastSyncAccepted;
    private CloudSnapshot? lastSyncBefore;
    private int typedDownloads, typedUploads;
    private readonly List<CloudCompletionCallback.Observation> decodedCompletions = [];

    private void BeginSync(uint app, string direction)
    {
        CloudCallbackDiagnostics.Clear();
        lastSyncApp = app; lastSyncDirection = direction;
        lastSyncStarted = System.Diagnostics.Stopwatch.GetTimestamp();
        lastSyncBefore = Snapshot(app); lastSyncAccepted = false;
        typedDownloads = 0; typedUploads = 0;
        lock (decodedCompletions) decodedCompletions.Clear();
    }

    public void WriteSyncEvidence(CloudBinding binding, CloudStatus result)
    {
        if (!OperatingSystem.IsLinux()) return;
        try
        {
            string root = archiveRoot ?? Path.Combine(Directory.GetParent(managedHome)!.FullName, "cloud-conflicts");
            CloudPaths.CreatePrivateDirectory(root);
            string path = Path.Combine(root, "last-sdk-sync-" + binding.AppId + ".json");
            CloudPaths.CheckNoLinks(path);
            string pending = Path.Combine(root, ".sync-evidence-" + Guid.NewGuid().ToString("N"));
            CloudCompletionCallback.Observation[] decoded;
            lock (decodedCompletions) decoded = decodedCompletions.ToArray();
            var evidence = new { appId = binding.AppId, state = result.State, reason = result.Reason,
                attempted = lastSyncApp == binding.AppId && lastSyncStarted != 0,
                direction = lastSyncDirection, accepted = lastSyncAccepted,
                elapsedMs = lastSyncStarted == 0 ? 0 : System.Diagnostics.Stopwatch.GetElapsedTime(lastSyncStarted).TotalMilliseconds,
                before = lastSyncBefore, after = Snapshot(binding.AppId),
                typedDownloads = Volatile.Read(ref typedDownloads), typedUploads = Volatile.Read(ref typedUploads),
                callbacks = CloudCallbackDiagnostics.Snapshot(), decodedCompletions = decoded };
            using (FileStream output = new(pending, new FileStreamOptions { Mode = FileMode.CreateNew,
                Access = FileAccess.Write, Share = FileShare.None, UnixCreateMode = UnixFileMode.UserRead | UnixFileMode.UserWrite }))
            {
                System.Text.Json.JsonSerializer.Serialize(output, evidence);
                output.Flush(true);
            }
            File.Move(pending, path, overwrite: true);
        }
        catch { /* Diagnostics never replace a confirmed transfer result. */ }
    }

    // The selected runtime is a verified external tool reference, not an SDK install.
    // Map only this app in our protected private core; never change the official client.
    public void PrepareCompatibility()
    {
        if (reference?.CompatDataPath == null) return;
        compatSelectionFailure = "selected_tool_unverified";
        try
        {
            CloudBinding binding = new(reference.AppId, reference.SteamId, reference.ContentPath,
                reference.Home, "proton", reference.CompatDataPath);
            if (ValidateIdentity(binding) != null) return;
            reference.Verify();
            // No Steam-app tool (a MyGS-managed runtime): select the program-less tool Program
            // registered (CompatPlaceholder), never Steam's default, which this core lacks.
            // ValidateBinding still requires every save root to resolve into the prefix.
            requestedCompatTool = reference.CompatTool == null ? CompatPlaceholder.Name : SteamTool(reference.CompatTool);
            if (requestedCompatTool == null) return;
            NativeCompat compat = Compat;
            // Write nothing unless every method used here was confirmed by the probe.
            if (!compat.CanSelect) { compatSelectionFailure = "compat_interface_unverified"; return; }
            bool selected = compat.ToolName(reference.AppId) != requestedCompatTool || !compat.ToolEnabled(reference.AppId);
            if (selected)
                compat.SpecifyTool(reference.AppId, requestedCompatTool, (int)ECompatToolPriority.AppForced);
            if (client.IClientAppManager.BIsDownloadingEnabled())
            {
                client.IClientAppManager.SetDownloadingEnabled(false);
                compatSelectionFailure = "download_policy_changed";
                return;
            }
            // Steam applies an app's first selection a moment later (BioShock Remastered,
            // 19 Dec 2026): a new selection is asked again for up to two seconds.
            compatSelectionFailure = CloudPaths.Settles(() => Compat.ToolEnabled(reference.AppId)
                && Compat.ToolName(reference.AppId) == requestedCompatTool,
                selected ? 8 : 0, () => Thread.Sleep(250)) ? null : "selected_tool_not_confirmed";
            placeholderSettling = compatSelectionFailure == null && requestedCompatTool == CompatPlaceholder.Name;
        }
        catch (CloudFailure failure) { compatSelectionFailure = failure.Reason; }
        catch (Exception failure) { compatSelectionFailure = ProtocolSafety.FailureType(failure); }
    }

    // The Steam-app tool's name in Steam's own list, once its installation and dependencies are
    // proven in this core; null with compatSelectionFailure set otherwise.
    private string? SteamTool(NativeCompatTool tool)
    {
        string? Fail(string reason) { compatSelectionFailure = reason; return null; }
        IReadOnlyList<NativeSoftwareReference> software = reference!.Software ?? [];
        foreach (NativeSoftwareReference item in software)
        {
            if ((client.IClientAppManager.GetAppInstallState((AppId_t)item.AppId) & EAppState.FullyInstalled) == 0)
                return Fail("software_reference_not_installed");
            StringBuilder path = new(4096);
            int size = client.IClientAppManager.GetAppInstallDir((AppId_t)item.AppId, path, path.Capacity);
            if (size <= 0 || size >= path.Capacity || !SameDirectory(item.SourcePath, path.ToString()))
                return Fail("software_reference_path_unverified");
        }
        if (!software.Any(item => item.AppId == tool.AppId)) return Fail("software_reference_missing");
        HashSet<uint> admitted = software.Select(item => item.AppId).ToHashSet();
        foreach (uint target in admitted.Append(reference.AppId))
        {
            int count = client.IClientAppManager.GetAppDependencies((AppId_t)target, null, 0);
            if (count is < 0 or > 128) return Fail("software_dependencies_unverified");
            AppId_t[] dependencies = new AppId_t[count];
            int actual = count == 0 ? 0 : client.IClientAppManager.GetAppDependencies((AppId_t)target, dependencies, count);
            if (actual < 0 || actual > count || dependencies.Take(actual).Any(id => !admitted.Contains((uint)id)))
                return Fail("software_dependency_missing");
        }
        // Steam's own tool list (app 891390, extended/compat_tools) names the selected tool.
        List<string> matches = NativeCloudFiles.CompatTools(client)
            .Where(listed => listed.AppId == tool.AppId).Select(listed => listed.Name).ToList();
        return matches.Count == 1 ? matches[0] : Fail("selected_tool_metadata_unavailable");
    }
    private string? ValidateIdentity(CloudBinding binding)
    {
        if (binding.Backend != (checkAttachment == null ? "standalone" : "hybrid")) return "backend_mismatch";
        try { checkAttachment?.Invoke(); }
        catch (CloudFailure failure) { return failure.Reason; }
        if (binding.AppId == 0 || string.IsNullOrEmpty(binding.SteamId)) return "invalid_binding";
        if (!client.UserHelper.Online) return "account_unavailable";
        uint ignoredAccount = 0;
        if (client.IClientUser.BIsOtherSessionPlaying(ref ignoredAccount)) return "playing_elsewhere";
        if (client.UserHelper.SteamID.SteamID64.ToString(CultureInfo.InvariantCulture) != binding.SteamId)
            return "account_mismatch";
        if (!SameDirectory(binding.Home, managedHome)) return "home_mapping_unverified";
        return null;
    }

    public CloudStatus? Capability(CloudBinding binding)
    {
        string? identity = ValidateIdentity(binding);
        if (identity != null) return new("unavailable", identity);
        AppId_t app = (AppId_t)binding.AppId;
        if (!client.IClientUser.BIsSubscribedApp(app)) return new("unavailable", "app_license_unverified");
        StringBuilder name = new(4096);
        int length = client.IClientApps.GetAppData(app, "common/name", name, name.Capacity);
        if (length <= 0 || length >= name.Capacity || name.Length == 0) return new("unavailable", "cloud_capability_unavailable");
        var storage = client.IClientRemoteStorage;
        bool enabled = storage.IsCloudEnabledForAccount() && storage.IsCloudEnabledForApp(app);
        var quota = storage is CppSourceGen.ICppClass native
            ? new NativeCloudPathResolver(native.ObjectPtr).Quota(binding.AppId) : null;
        StringBuilder category = new(32);
        int categoryLength = client.IClientApps.GetAppData(app, "common/category/category_23", category, category.Capacity);
        string categoryValue = category.ToString().Trim();
        bool categoryKnown = categoryLength >= 0 && categoryValue is "" or "0" or "1" or "true" or "false";
        bool categoryDeclared = categoryValue is "1" or "true";
        var declaration = NativeCloudFiles.CloudDeclaration(client, binding.AppId);
        return CloudCapabilityDecision.Decide(enabled, quota != null, quota?.Total == 0,
            categoryKnown && declaration.Known, categoryDeclared || declaration.Declared);
    }

    public object CapabilityEvidence(CloudBinding binding)
    {
        string? invalid = ValidateIdentity(binding);
        if (invalid != null) return new { available = false, reason = invalid };
        AppId_t app = (AppId_t)binding.AppId;
        StringBuilder category = new(32);
        int categoryLength = client.IClientApps.GetAppData(app, "common/category/category_23", category, category.Capacity);
        var storage = client.IClientRemoteStorage;
        var quota = storage is CppSourceGen.ICppClass native
            ? new NativeCloudPathResolver(native.ObjectPtr).Quota(binding.AppId) : null;
        return new { available = true, licensed = client.IClientUser.BIsSubscribedApp(app),
            enabled = storage.IsCloudEnabledForAccount() && storage.IsCloudEnabledForApp(app),
            quotaKnown = quota != null, quotaZero = quota?.Total == 0,
            category23 = categoryLength > 0 && category.ToString() != "0",
            ufs = NativeCloudFiles.UfsEvidence(client, binding.AppId) };
    }

    public string? ValidateBinding(CloudBinding binding)
    {
        string? identity = ValidateIdentity(binding);
        if (identity != null) return identity;
        // Standalone transfers require the protected one-app reference view. Read-only
        // archives remain available without registration or installer authority.
        if (checkAttachment == null && reference == null) return "content_not_registered";
        if (reference != null && !CloudPaths.DownloadsOff(() => client.IClientAppManager.BIsDownloadingEnabled(),
                () => client.IClientAppManager.SetDownloadingEnabled(false)))
            return "cloud_setup_unavailable";
        string? protectedBinding = reference?.ValidateBinding(binding);
        if (protectedBinding != null) return protectedBinding;
        if (reference?.CompatDataPath != null && compatSelectionFailure != null)
        {
            // A fixed code, never a path: names which tool check failed in the host log.
            return CloudMapping.MappingRefused(binding.AppId, "tool_selection " + compatSelectionFailure).Reason;
        }
        AppId_t app = (AppId_t)binding.AppId;
        EAppState state = client.IClientAppManager.GetAppInstallState(app);
        if ((state & EAppState.AppRunning) != 0) return "game_running";
        if ((state & EAppState.FullyInstalled) == 0)
            return "content_not_registered";
        StringBuilder installed = new(4096);
        int length = client.IClientAppManager.GetAppInstallDir(app, installed, installed.Capacity);
        if (length <= 0 || length >= installed.Capacity || !SameDirectory(binding.ContentPath, installed.ToString()))
            return "content_mapping_unverified";
        try
        {
            var rules = NativeCloudFiles.LocalRules(client, binding, steamRoot);
            // Up to 5 s (20 x 250 ms) once, right after this core selected the placeholder.
            int settle = placeholderSettling ? 20 : 0;
            placeholderSettling = false;
            CloudMapping.VerifyCorePaths(binding, rules, (root, relative) => ResolvePath(binding.AppId, root, relative), settle);
        }
        catch (CloudFailure failure) { return failure.Reason; }
        return null;
    }

    // Private supervisor diagnostics: paths stay off the UI and no transfer is started.
    public object Inspect(CloudBinding binding, uint? probeToolAppId = null)
    {
        string? reason = ValidateBinding(binding);
        // Diagnostics may inspect unregistered content roots, but keep the validation
        // failure attached. This never grants synchronization authority.
        if (reason is not (null or "prefix_mapping_unverified" or "content_not_registered" or "content_mapping_unverified" or "cloud_setup_unavailable" or "cloud_path_unverified"))
            return new { reason, roots = Array.Empty<object>() };
        try
        {
            var rules = NativeCloudFiles.LocalRules(client, binding, steamRoot);
            return new { reason, content = InstallEvidence(binding, probeToolAppId), roots = rules.Select(rule => new {
                storageRoot = rule.StorageRoot, relative = rule.Relative, expected = rule.Root,
                actual = ResolveNativePath(binding.AppId, rule.StorageRoot, rule.Relative),
            }).ToArray() };
        }
        catch (CloudFailure failure) { return new { reason = failure.Reason, content = InstallEvidence(binding, probeToolAppId), roots = Array.Empty<object>() }; }
    }

    private object InstallEvidence(CloudBinding binding, uint? probeToolAppId)
    {
        object Read(Func<object> read) {
            try { return read(); }
            catch (Exception failure) { return new { unavailable = true, kind = ProtocolSafety.FailureType(failure) }; }
        }
        AppId_t app = (AppId_t)binding.AppId;
        uint? toolAppId = reference?.CompatTool?.AppId ?? probeToolAppId;
        object DirectoryFor(AppId_t target) {
            StringBuilder path = new(4096);
            int count = client.IClientAppManager.GetAppInstallDir(target, path, path.Capacity);
            return new { available = count > 0 && count < path.Capacity,
                path = count > 0 && count < path.Capacity ? path.ToString() : null };
        }
        uint[] Dependencies(AppId_t target) {
            int length = client.IClientAppManager.GetAppDependencies(target, null, 0);
            if (length is < 0 or > 128) throw new CloudFailure("cloud_rules_unavailable");
            if (length == 0) return [];
            AppId_t[] ids = new AppId_t[length];
            int count = client.IClientAppManager.GetAppDependencies(target, ids, ids.Length);
            if (count < 0 || count > ids.Length) throw new CloudFailure("cloud_rules_unavailable");
            return ids.Take(count).Select(id => (uint)id).ToArray();
        }
        return new {
            stateFlags = Read(() => (uint)client.IClientAppManager.GetAppInstallState(app)),
            registeredDirectory = Read(() => {
                StringBuilder path = new(4096);
                int count = client.IClientAppManager.GetAppInstallDir(app, path, path.Capacity);
                return new { available = count > 0 && count < path.Capacity,
                    path = count > 0 && count < path.Capacity ? path.ToString() : null,
                    matchesBinding = count > 0 && count < path.Capacity && SameDirectory(binding.ContentPath, path.ToString()) };
            }),
            waitingForInstalledApps = Read(() => client.IClientAppManager.BIsWaitingForInstalledApps()),
            installedApps = Read(() => client.IClientAppManager.GetNumInstalledApps()),
            libraries = Read(() => client.IClientAppManager.GetNumLibraryFolders()),
            reportedRoot = Read(() => client.IClientUtils.GetInstallPath()),
            downloadingEnabled = Read(() => client.IClientAppManager.BIsDownloadingEnabled()),
            referenceBindingCheck = Read(() => reference == null ? "not_protected" : reference.ValidateBinding(binding) ?? "valid"),
            gameDependencies = Read(() => Dependencies(app)),
            toolAppId,
            toolDependencies = toolAppId == null ? null : Read(() => Dependencies((AppId_t)toolAppId.Value)),
            toolStateFlags = toolAppId == null ? null : Read(() => (uint)client.IClientAppManager.GetAppInstallState((AppId_t)toolAppId.Value)),
            toolDirectory = toolAppId == null ? null : Read(() => DirectoryFor((AppId_t)toolAppId.Value)),
            compat = new {
                selectedAppId = reference?.CompatTool?.AppId,
                requestedTool = requestedCompatTool,
                selectionFailure = compatSelectionFailure,
                layerEnabled = Read(() => Compat.LayerEnabled()),
                enabled = Read(() => Compat.ToolEnabled(binding.AppId)),
                tool = Read(() => Compat.ToolName(binding.AppId)),
                priority = Read(() => Compat.Priority(binding.AppId)),
                available = Read(() => NativeCloudFiles.CompatTools(client).Select(tool => tool.Name).ToArray()),
            },
            projectedManifest = reference != null && File.Exists(Path.Combine(steamRoot, "steamapps", "appmanifest_" + binding.AppId + ".acf")),
            projectedContent = reference != null && Directory.Exists(reference.CoreContentPath),
        };
    }

    private string? ResolveNativePath(uint app, string root, string relative)
    {
        if (client.IClientRemoteStorage is not CppSourceGen.ICppClass native
            || !Enum.TryParse("k_ERemoteStorageFileRoot" + root, out ERemoteStorageFileRoot storageRoot))
            return null;
        return new NativeCloudPathResolver(native.ObjectPtr).Resolve(app, (int)storageRoot, relative);
    }

    private string? ResolvePath(uint app, string root, string relative)
    {
        string? path = ResolveNativePath(app, root, relative);
        return path == null ? null : CloudPaths.NormalizeProtonSelfAlias(path, reference?.CoreCompatDataPath);
    }

    public CloudSnapshot Snapshot(uint appId)
    {
        AppId_t app = (AppId_t)appId;
        var storage = client.IClientRemoteStorage;
        return new(storage.IsCloudEnabledForAccount() && storage.IsCloudEnabledForApp(app),
            storage.IsAppSyncInProgress(app), storage.GetRemoteStorageSyncState(app).ToString(),
            storage.HaveLatestFilesLocally(app));
    }

    public bool Synchronize(uint appId, string direction)
    {
        BeginSync(appId, direction);
        return lastSyncAccepted = client.IClientRemoteStorage.SynchronizeApp((AppId_t)appId,
            direction == "download" ? ERemoteStorageSyncType.Down : ERemoteStorageSyncType.Up,
            direction == "download" ? ERemoteStorageSyncFlags.AutoCloud_Launch : ERemoteStorageSyncFlags.AutoCloud_Exit);
    }

    public async Task<ICloudPreservedConflict> PreserveConflict(CloudBinding binding, CancellationToken token)
    {
        string? invalid = ValidateBinding(binding);
        if (invalid != null) throw new CloudFailure(invalid);
        return await PreserveVersions(binding, token);
    }

    private async Task<ICloudPreservedConflict> PreserveVersions(CloudBinding binding, CancellationToken token,
        IReadOnlyList<CloudLocalRule>? mapped = null)
    {
        var local = new LocalCloudReader(mapped ?? NativeCloudFiles.LocalRules(client, binding, steamRoot));
        NativeCloudFiles remote = new(client, binding, checkAttachment);
        try
        {
            string root = archiveRoot ?? Path.Combine(Directory.GetParent(managedHome)!.FullName, "cloud-conflicts");
            ICloudPreservedConflict proof = await CloudArchive.Preserve(root, binding,
                new DiagnosticReader(local, "local_snapshot", "local_copy"),
                new DiagnosticReader(remote, "remote_list", "remote_copy"), token);
            return new Preserved(proof, remote);
        }
        catch (CloudDiagnosticFailure) { remote.Dispose(); throw; }
        catch (Exception failure) { remote.Dispose(); throw new CloudDiagnosticFailure("archive_storage", failure); }
    }

    private sealed class DiagnosticReader(ICloudVersionReader inner, string listPhase, string copyPhase) : ICloudVersionReader
    {
        public IReadOnlyDictionary<string, string> Roots => inner.Roots;
        public IReadOnlyList<CloudLocalRule>? Rules => inner.Rules;
        public async Task<CloudFileSet> List(CancellationToken token) {
            try { return await inner.List(token); }
            catch (Exception failure) { throw new CloudDiagnosticFailure(listPhase, failure); }
        }
        public async Task Copy(CloudFile file, Stream destination, CancellationToken token) {
            try { await inner.Copy(file, destination, token); }
            catch (Exception failure) { throw new CloudDiagnosticFailure(copyPhase, failure); }
        }
    }

    public async Task<CloudBaselineCapture> CaptureBaseline(CloudBinding binding, CancellationToken token)
        => await CaptureVersions(binding, true, token);

    private async Task<CloudBaselineCapture> CaptureVersions(CloudBinding binding, bool requireAuthority, CancellationToken token)
    {
        try {
            string? invalid = requireAuthority ? ValidateBinding(binding) : ValidateIdentity(binding);
            if (invalid != null) throw new CloudFailure(invalid);
        } catch (Exception failure) { throw new CloudDiagnosticFailure("archive_identity", failure); }
        try {
            if ((client.IClientAppManager.GetAppInstallState((AppId_t)binding.AppId) & EAppState.AppRunning) != 0)
                throw new CloudFailure("game_running");
        } catch (Exception failure) { throw new CloudDiagnosticFailure("install_state", failure); }
        IReadOnlyList<CloudLocalRule> rules;
        try { rules = NativeCloudFiles.LocalRules(client, binding, steamRoot); }
        catch (Exception failure) { throw new CloudDiagnosticFailure("local_rules", failure); }
        ICloudPreservedConflict proof = await PreserveVersions(binding, token, rules);
        try
        {
            if (!await proof.Verify(token) || proof.LocalFiles == null || proof.RemoteFiles == null)
                throw new CloudFailure("conflict_snapshot_changed");
            return new(proof, proof.RemoteFiles.Version,
                CloudMapping.EquivalentFiles(rules, proof.LocalFiles, proof.RemoteFiles),
                proof.LocalFiles.Files.All(file => file.Deleted));
        }
        catch { proof.Dispose(); throw; }
    }

    // Independent authenticated read-only copies; this operation cannot grant transfer authority.
    public async Task<object> ArchiveVersions(CloudBinding binding, CancellationToken token)
    {
        using CancellationTokenSource bounded = CancellationTokenSource.CreateLinkedTokenSource(token);
        bounded.CancelAfter(TimeSpan.FromSeconds(45));
        CloudBaselineCapture capture = await CaptureVersions(binding, false, bounded.Token);
        using ICloudPreservedConflict proof = capture.Preserved;
        bool verified = await proof.Verify(bounded.Token);
        return new { manifest = proof.ManifestPath, verified, filesEquivalent = capture.FilesEquivalent,
            localEmpty = capture.LocalEmpty, remoteVersion = capture.RemoteVersion };
    }

    public async Task<string> RemoteVersion(CloudBinding binding, CancellationToken token)
    {
        string? invalid = ValidateBinding(binding);
        if (invalid != null) throw new CloudFailure(invalid);
        using NativeCloudFiles remote = new(client, binding, checkAttachment);
        return (await remote.List(token)).Version;
    }

    // `cloud.compare`: lists both sides under the same authority as a transfer; writes nothing.
    public async Task<CloudComparison> Compare(CloudBinding binding, CancellationToken token)
    {
        string? invalid = ValidateBinding(binding);
        if (invalid != null) throw new CloudFailure(invalid);
        IReadOnlyList<CloudLocalRule> rules = NativeCloudFiles.LocalRules(client, binding, steamRoot);
        CloudFileSet local = await new LocalCloudReader(rules).List(token);
        using NativeCloudFiles remote = new(client, binding, checkAttachment);
        CloudFileSet remoteFiles = await remote.List(token);
        return CloudComparison.Build(rules, local, remoteFiles) with { LocalUnlisted = CloudMapping.UnlistedTargets(rules, local, remoteFiles) };
    }

    public async Task<IReadOnlyList<ComparedFile>> LocalFiles(CloudBinding binding, CancellationToken token)
    {
        string? invalid = ValidateBinding(binding);
        if (invalid != null) throw new CloudFailure(invalid);
        IReadOnlyList<CloudLocalRule> rules = NativeCloudFiles.LocalRules(client, binding, steamRoot);
        return CloudComparison.Build(rules, await new LocalCloudReader(rules).List(token), new("", [])).Local;
    }

    public bool ResolveConflict(uint appId, bool acceptLocal)
    {
        BeginSync(appId, acceptLocal ? "upload" : "download");
        return lastSyncAccepted = client.IClientRemoteStorage.ResolveSyncConflict((AppId_t)appId, acceptLocal);
    }

    private sealed class Preserved(ICloudPreservedConflict proof, IDisposable remote) : ICloudPreservedConflict
    {
        public string? ManifestPath => proof.ManifestPath;
        public CloudFileSet? LocalFiles => proof.LocalFiles;
        public CloudFileSet? RemoteFiles => proof.RemoteFiles;
        public Task<bool> Verify(CancellationToken token) => proof.Verify(token);
        public void Dispose() { proof.Dispose(); remote.Dispose(); }
    }

    public IDisposable Subscribe(Action<CloudCompletion> completed)
    {
        List<ICallbackHandler> subscriptions = [];
        void Observed(int id, ReadOnlySpan<byte> data)
        {
            CloudCompletionCallback.Observation? result = CloudCompletionCallback.Decode(id, data);
            if (result == null) return;
            lock (decodedCompletions) { if (decodedCompletions.Count < 64) decodedCompletions.Add(result); }
            completed(new(result.AppId, result.Direction, result.Succeeded));
        }
        try
        {
            // Managed 1.2.2 attributes use 1260001/2; retain counts only. Valve's client emits
            // 1250001/2 with a 12-byte payload; only a payload that decodes can acknowledge.
            subscriptions.Add(client.CallbackManager.Register<RemoteStorageAppSyncedClient_t>(
                (ICallbackHandler _, in RemoteStorageAppSyncedClient_t _) => Interlocked.Increment(ref typedDownloads)));
            subscriptions.Add(client.CallbackManager.Register<RemoteStorageAppSyncedServer_t>(
                (ICallbackHandler _, in RemoteStorageAppSyncedServer_t _) => Interlocked.Increment(ref typedUploads)));
            subscriptions.Add(client.CallbackManager.Register(1250001, (_, data) => Observed(1250001, data)));
            subscriptions.Add(client.CallbackManager.Register(1250002, (_, data) => Observed(1250002, data)));
            return new Subscription(subscriptions.ToArray());
        }
        catch { foreach (ICallbackHandler item in subscriptions) item.Dispose(); throw; }
    }

    private sealed class Subscription(IDisposable[] items) : IDisposable
    {
        public void Dispose() { foreach (IDisposable item in items) item.Dispose(); }
    }

    private static bool SameDirectory(string? first, string? second)
        => first != null && second != null && CloudPaths.SameDirectoryObject(first, second);
}
