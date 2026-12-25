// These records cross only the private supervisor pipe. Paths never reach the UI.
internal sealed record CloudBinding(uint AppId, string SteamId, string ContentPath,
    string Home, string Platform, string? CompatDataPath, string Backend = "standalone");
internal sealed record CloudStatus(string State, string? Reason = null);
internal sealed record CloudSnapshot(bool Enabled, bool InProgress, string State, bool Latest);
internal sealed record CloudCompletion(uint AppId, string Direction, bool Succeeded);

internal interface ICloudCore
{
    string? ValidateBinding(CloudBinding binding);
    CloudSnapshot Snapshot(uint appId);
    IDisposable Subscribe(Action<CloudCompletion> completed);
    bool Synchronize(uint appId, string direction);
}

internal interface ICloudCapabilityCore
{
    // A non-null decision has independently verified identity/capability. Missing data is unavailable.
    CloudStatus? Capability(CloudBinding binding);
}

internal static class CloudCapabilityDecision
{
    // Identity, licence and ready metadata are checked by the native caller first.
    public static CloudStatus? Decide(bool enabled, bool quotaKnown, bool quotaZero,
        bool declarationKnown, bool declared)
    {
        if (declarationKnown && !declared && (!quotaKnown || quotaZero)) return new("disabled", "cloud_unsupported");
        if (!enabled) return new("disabled", "cloud_preference_disabled");
        if (!quotaKnown || quotaZero) return new("unavailable", "cloud_capability_unavailable");
        return null;
    }
}

internal sealed record CloudBaselineCapture(ICloudPreservedConflict Preserved, string RemoteVersion, bool FilesEquivalent, bool LocalEmpty);
internal interface ICloudBaselineCore : ICloudConflictCore
{
    Task<CloudBaselineCapture> CaptureBaseline(CloudBinding binding, CancellationToken token);
    Task<string> RemoteVersion(CloudBinding binding, CancellationToken token);
    Task<CloudComparison> Compare(CloudBinding binding, CancellationToken token);
    // The whole local side in Cloud names, as `Compare` lists it; no network.
    Task<IReadOnlyList<ComparedFile>> LocalFiles(CloudBinding binding, CancellationToken token);
}
/// <summary>The local side after an upload attempt; RemoteVersion only after an acknowledged upload.</summary>
internal sealed record CloudUploadListing(IReadOnlyList<ComparedFile> Files, string? RemoteVersion);

/// <summary>Serial, bounded calls to the real core; a cached state never acknowledges a transfer.</summary>
internal sealed class CloudCoordinator(ICloudCore core, TimeSpan? timeout = null)
{
    private readonly HashSet<(string, uint)> uncertain = [];
    private readonly Dictionary<CloudBinding, string> baselines = [];
    private readonly Dictionary<CloudBinding, CloudBaselineCapture> conflicts = [];
    private readonly Dictionary<CloudBinding, CloudComparison> compared = [];
    private readonly TimeSpan deadline = timeout ?? TimeSpan.FromSeconds(45);

    // A failure that escaped a Cloud operation. Its code reaches the host log through the reply;
    // its type and throwing method go to the core's stderr file. Never its text: it can hold paths.
    public static CloudStatus Escaped(string? operation, Exception failure)
    {
        Exception cause = failure.GetBaseException();
        string kind = ProtocolSafety.FailureType(cause);
        var method = new System.Diagnostics.StackTrace(cause).GetFrame(0)?.GetMethod();
        string step = cause is CloudDiagnosticFailure diagnostic
            ? $" phase {diagnostic.Phase} reason {diagnostic.Reason ?? "none"}" : "";
        Console.Error.WriteLine($"{operation} failed: {cause.GetType().Name} ({kind}){step} at "
            + (method == null ? "unknown" : method.DeclaringType?.Name + "." + method.Name));
        return new("unavailable", cause is CloudFailure cloud ? cloud.Reason : "core_cloud_" + kind);
    }

    public CloudStatus Status(CloudBinding binding)
    {
        CloudStatus? capability = (core as ICloudCapabilityCore)?.Capability(binding);
        if (capability != null) return capability;
        string? invalid = core.ValidateBinding(binding);
        if (invalid != null) return new("unavailable", invalid);
        if (uncertain.Contains((binding.SteamId, binding.AppId))) return new("failed", "sync_outcome_unknown");
        if (conflicts.ContainsKey(binding)) return new("conflict", "versions_diverged");
        CloudSnapshot snapshot=core.Snapshot(binding.AppId);
        if (core is ICloudBaselineCore && !baselines.ContainsKey(binding)
            && snapshot.Enabled && !snapshot.InProgress && snapshot.State=="synchronized" && snapshot.Latest)
            return new("unavailable","state_uninitialized");
        return Translate(snapshot);
    }

    // Lists both sides for the host's decision. The next `compared` transfer may apply a
    // one-sided change only while an archive of both sides still equals this listing.
    public async Task<CloudComparison> Compare(CloudBinding binding, CancellationToken token)
    {
        if (core is not ICloudBaselineCore baseline) throw new CloudFailure("cloud_compare_unavailable");
        using CancellationTokenSource bounded = CancellationTokenSource.CreateLinkedTokenSource(token);
        bounded.CancelAfter(deadline);
        CloudComparison result = await baseline.Compare(binding, bounded.Token);
        CheckVersion(result.RemoteVersion);
        compared[binding] = result;
        return result;
    }

    /// <summary>Set by the last Sync or Resolve when it was an upload and the local side could be listed.</summary>
    public CloudUploadListing? UploadListing { get; private set; }

    // What an upload leaves on this side, listed once the transfer has ended whatever its
    // outcome, so the host records it without a second request. Never a partial listing,
    // and none while a game may still write.
    private async Task<CloudStatus> Listed(CloudBinding binding, bool upload, Task<CloudStatus> transfer, CancellationToken token)
    {
        UploadListing = null;
        CloudStatus result = await transfer;
        if (!upload || core is not ICloudBaselineCore baseline || token.IsCancellationRequested) return result;
        try
        {
            using CancellationTokenSource bounded = CancellationTokenSource.CreateLinkedTokenSource(token);
            bounded.CancelAfter(deadline);
            if (core.ValidateBinding(binding) != null) return result;
            IReadOnlyList<ComparedFile> files = await baseline.LocalFiles(binding, bounded.Token);
            UploadListing = new(files, result.State == "up_to_date"
                && baselines.TryGetValue(binding, out string? version) ? version : null);
        }
        catch { }
        return result;
    }

    public Task<CloudStatus> Sync(CloudBinding binding, string direction, CancellationToken token, bool compared = false)
        => Listed(binding, direction == "upload", SyncUnlisted(binding, direction, token, compared), token);

    private async Task<CloudStatus> SyncUnlisted(CloudBinding binding, string direction, CancellationToken token, bool compared)
    {
        if (direction is not ("download" or "upload")) return new("unavailable", "invalid_direction");
        if (token.IsCancellationRequested) return new("failed", "sync_cancelled");
        using CancellationTokenSource bounded = CancellationTokenSource.CreateLinkedTokenSource(token);
        bounded.CancelAfter(deadline);
        CloudStatus? capability = (core as ICloudCapabilityCore)?.Capability(binding);
        if (capability != null) return capability;
        string? invalid = core.ValidateBinding(binding);
        // The host has already drained its game children before requesting upload.
        // Steam's process observation may lag that exit. Wait on the actual SDK
        // predicate inside the same operation deadline; never transfer while true.
        if (direction == "upload")
        {
            try
            {
                while (invalid == "game_running")
                {
                    await Task.Delay(TimeSpan.FromMilliseconds(50), bounded.Token);
                    invalid = core.ValidateBinding(binding);
                }
            }
            catch (OperationCanceledException)
            {
                return token.IsCancellationRequested ? new("failed", "sync_cancelled") : new("unavailable", "game_running");
            }
        }
        if (invalid != null) return new("unavailable", invalid);
        // A timed-out request has no operation ID to distinguish late callbacks from a retry.
        if (uncertain.Contains((binding.SteamId, binding.AppId))) return new("failed", "sync_outcome_unknown");
        if (conflicts.ContainsKey(binding)) return new("conflict", "versions_diverged");
        CloudSnapshot before = core.Snapshot(binding.AppId);
        if (!before.Enabled || before.State == "disabled") return new("disabled");
        if (before.InProgress || before.State == "inprogress") return new("syncing", "sync_already_running");
        if (IsConflict(before.State)) return new("conflict", "versions_diverged");
        try
        {
            if (core is ICloudBaselineCore baseline)
            {
                CloudStatus? blocked = await GuardBaseline(baseline, binding, direction, compared, bounded.Token);
                if (blocked != null) return blocked;
            }
            invalid = core.ValidateBinding(binding);
            if (invalid != null) return new("unavailable", invalid);
            before = core.Snapshot(binding.AppId);
            if (!before.Enabled || before.State == "disabled") return new("disabled");
            if (before.InProgress || before.State == "inprogress") return new("syncing", "sync_already_running");
            if (IsConflict(before.State)) return new("conflict", "versions_diverged");
            bounded.Token.ThrowIfCancellationRequested();
            return await Transfer(binding, direction, () => core.Synchronize(binding.AppId, direction),
                "sync_rejected", bounded.Token, token);
        }
        catch (CloudFailure failure) { return new("unavailable", failure.Reason); }
        catch (OperationCanceledException) { return new("failed", token.IsCancellationRequested ? "sync_cancelled" : "baseline_verification_timeout"); }
        catch (Exception failure) { Escaped("cloud.baseline", failure); return new("unavailable", "baseline_verification_failed"); }
    }

    // An independently read remote version is trusted only after a genuine SDK acknowledgement.
    // Downloads additionally inspect current local files, even if the SDK has cached synchronized.
    private async Task<CloudStatus?> GuardBaseline(ICloudBaselineCore baseline, CloudBinding binding,
        string direction, bool decided, CancellationToken token)
    {
        string version = await ReadVersion(baseline, binding, token);
        if (direction == "upload" && baselines.TryGetValue(binding, out string? known) && version == known) return null;
        // The host's comparison listed equal sides, and neither moved since: Steam's own launch
        // sync finds nothing to download, so no copy of either side is taken for it.
        if (direction == "download" && decided && compared.TryGetValue(binding, out CloudComparison? equal)
            && equal.SidesEqual && version == equal.RemoteVersion
            && equal.Local.SequenceEqual(await baseline.LocalFiles(binding, token)))
        {
            compared.Remove(binding);
            return null;
        }
        CloudBaselineCapture capture = await baseline.CaptureBaseline(binding, token);
        bool retained = false;
        try
        {
            CheckVersion(capture.RemoteVersion);
            if (!await capture.Preserved.Verify(token) || await ReadVersion(baseline, binding, token) != capture.RemoteVersion)
            {
                await RefreshConflict(baseline, binding, token);
                return new("conflict", "conflict_changed");
            }
            if (capture.FilesEquivalent || (direction == "download" && capture.LocalEmpty)) return null;
            // The host decided this direction from its last-sync record over exactly these sides.
            if (decided && compared.Remove(binding, out CloudComparison? listing)
                && listing.Matches(capture.Preserved.LocalFiles, capture.Preserved.RemoteFiles)) return null;
            StoreConflict(binding, capture); retained = true;
            return new("conflict", "versions_diverged");
        }
        finally { if (!retained) capture.Preserved.Dispose(); }
    }

    private static void CheckVersion(string version)
    {
        if (string.IsNullOrEmpty(version) || version.Length > 256 || version.Any(char.IsControl))
            throw new CloudFailure("cloud_snapshot_incomplete");
    }
    private static async Task<string> ReadVersion(ICloudBaselineCore baseline, CloudBinding binding, CancellationToken token)
    {
        string version = await baseline.RemoteVersion(binding, token); CheckVersion(version); return version;
    }
    private void StoreConflict(CloudBinding binding, CloudBaselineCapture capture)
    {
        conflicts.Remove(binding, out CloudBaselineCapture? previous);
        conflicts[binding] = capture;
        baselines.Remove(binding);
        previous?.Preserved.Dispose();
    }
    private async Task RefreshConflict(ICloudBaselineCore baseline, CloudBinding binding, CancellationToken token)
    {
        // The old archive remains durable. Capture both current sides before presenting a new choice.
        CloudBaselineCapture replacement = await baseline.CaptureBaseline(binding, token);
        try { CheckVersion(replacement.RemoteVersion); StoreConflict(binding, replacement); }
        catch { replacement.Preserved.Dispose(); throw; }
    }

    public Task<CloudStatus> Resolve(CloudBinding binding, string choice, CancellationToken token)
        => Listed(binding, choice == "local", ResolveUnlisted(binding, choice, token), token);

    private async Task<CloudStatus> ResolveUnlisted(CloudBinding binding, string choice, CancellationToken token)
    {
        if (choice is not ("local" or "remote")) return new("unavailable", "invalid_choice");
        if (token.IsCancellationRequested) return new("failed", "sync_cancelled");
        CloudStatus current = Status(binding);
        if (current.State != "conflict") return current;
        if (core is not ICloudConflictCore conflict) return new("unavailable", "conflict_preservation_unavailable");
        using CancellationTokenSource bounded = CancellationTokenSource.CreateLinkedTokenSource(token);
        bounded.CancelAfter(deadline);
        try
        {
            string direction = choice == "local" ? "upload" : "download";
            if (core is ICloudBaselineCore baseline)
            {
                if (!conflicts.TryGetValue(binding, out CloudBaselineCapture? capture))
                {
                    await RefreshConflict(baseline, binding, bounded.Token);
                    capture = conflicts[binding];
                }
                if (!await capture.Preserved.Verify(bounded.Token)
                    || await ReadVersion(baseline, binding, bounded.Token) != capture.RemoteVersion)
                {
                    await RefreshConflict(baseline, binding, bounded.Token);
                    return new("conflict", "conflict_changed");
                }
                string? invalid = core.ValidateBinding(binding);
                if (invalid != null) return new("unavailable", invalid);
                CloudSnapshot snapshot = core.Snapshot(binding.AppId);
                if (!snapshot.Enabled || snapshot.State == "disabled") return new("disabled");
                if (snapshot.InProgress || snapshot.State == "inprogress") return new("syncing", "sync_already_running");
                bounded.Token.ThrowIfCancellationRequested();
                // SDK-native conflicts keep the SDK resolver. A synthetic divergence has no native
                // conflict flag, so the owner's explicit choice selects a normal acknowledged transfer.
                return await Transfer(binding, direction,
                    IsConflict(snapshot.State) ? () => conflict.ResolveConflict(binding.AppId, choice == "local")
                        : () => core.Synchronize(binding.AppId, direction),
                    "conflict_resolution_rejected", bounded.Token, token);
            }
            using ICloudPreservedConflict preserved = await conflict.PreserveConflict(binding, bounded.Token);
            if (!await preserved.Verify(bounded.Token)) return new("unavailable", "conflict_snapshot_changed");
            string? legacyInvalid = core.ValidateBinding(binding);
            if (legacyInvalid != null) return new("unavailable", legacyInvalid);
            current = Translate(core.Snapshot(binding.AppId));
            if (current.State != "conflict") return current;
            bounded.Token.ThrowIfCancellationRequested();
            return await Transfer(binding, direction, () => conflict.ResolveConflict(binding.AppId, choice == "local"),
                "conflict_resolution_rejected", bounded.Token, token);
        }
        catch (CloudFailure failure) { return new("unavailable", failure.Reason); }
        catch (OperationCanceledException) { return new("failed", token.IsCancellationRequested ? "sync_cancelled" : "conflict_preservation_timeout"); }
        catch (Exception failure) { Escaped("cloud.resolve", failure); return new("unavailable", "conflict_preservation_failed"); }
    }

    private async Task<CloudStatus> Transfer(CloudBinding binding, string direction, Func<bool> request,
        string rejection, CancellationToken boundedToken, CancellationToken userToken)
    {
        TaskCompletionSource<CloudCompletion> terminal = new(TaskCreationOptions.RunContinuationsAsynchronously);
        bool started = false;
        var key = (binding.SteamId, binding.AppId);
        try
        {
            using IDisposable subscription = core.Subscribe(completion =>
            {
                if (Volatile.Read(ref started) && completion.AppId == binding.AppId && completion.Direction == direction)
                    terminal.TrySetResult(completion);
            });
            boundedToken.ThrowIfCancellationRequested();
            Volatile.Write(ref started, true);
            if (!request()) return new("failed", rejection);
            CloudCompletion result = await terminal.Task.WaitAsync(boundedToken);
            string? invalid = core.ValidateBinding(binding);
            if (invalid != null) return new("unavailable", invalid);
            CloudSnapshot after = core.Snapshot(binding.AppId);
            if (IsConflict(after.State)) return new("conflict", "versions_diverged");
            if (!result.Succeeded) return new("failed", "sync_failed");
            if (!after.Enabled || after.InProgress || after.State != "synchronized" || !after.Latest)
                return new("failed", "sync_not_confirmed");
            if (core is ICloudBaselineCore baseline)
            {
                string version = await ReadVersion(baseline, binding, boundedToken);
                invalid = core.ValidateBinding(binding);
                if (invalid != null) return new("unavailable", invalid);
                after = core.Snapshot(binding.AppId);
                if (!after.Enabled || after.InProgress || after.State != "synchronized" || !after.Latest)
                    return new("failed", "sync_not_confirmed");
                baselines[binding] = version;
                if (conflicts.Remove(binding, out CloudBaselineCapture? preserved)) preserved.Preserved.Dispose();
            }
            return new("up_to_date");
        }
        catch (CloudFailure failure)
        {
            if (started) uncertain.Add(key);
            return new("unavailable", failure.Reason);
        }
        catch (OperationCanceledException)
        {
            if (started) uncertain.Add(key);
            return new("failed", userToken.IsCancellationRequested ? "sync_cancelled" : "sync_timeout");
        }
        catch (Exception failure)
        {
            if (started) uncertain.Add(key);
            return Escaped("cloud.transfer", failure) with { State = "failed" };
        }
    }

    private static bool IsConflict(string state) => state is "conflictingchanges" or "changesincloudandlocally";
    private static CloudStatus Translate(CloudSnapshot snapshot)
    {
        if (!snapshot.Enabled || snapshot.State == "disabled") return new("disabled");
        if (snapshot.InProgress || snapshot.State == "inprogress") return new("syncing");
        if (IsConflict(snapshot.State)) return new("conflict", "versions_diverged");
        if (snapshot.State == "synchronized" && snapshot.Latest) return new("up_to_date");
        if (snapshot.State == "changeslocally") return new("pending_upload", "local_changes");
        return new("unavailable", snapshot.State == "changesincloud" ? "download_required" : "state_uninitialized");
    }
}
