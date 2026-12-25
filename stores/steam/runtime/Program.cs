using System.Diagnostics;
using System.Globalization;
using System.Net;
using System.Net.Sockets;
using System.Runtime.InteropServices;
using System.Text;
using System.Text.Json;
using System.Text.RegularExpressions;
using Microsoft.Win32.SafeHandles;
using OpenSteamClient.Logging;
using OpenSteamworks;
using OpenSteamworks.Data.Enums;
using OpenSteamworks.Native;
using OpenSteamworks.Exceptions;
using OpenSteamworks.Callbacks;
using OpenSteamworks.Callbacks.Structs;

// This process hosts Valve's real core. It does not implement game Steamworks APIs.
internal static class Program
{
    // The installed build's number: reported, never a gate. The interface probe decides support.
    private static string manifestVersion = "";
    private static SteamClientProbe.Report? probe;
    private static object? interfaceCheck;
    private static TextWriter protocol = Console.Out;
    private static ISteamClient? client;
    private static Process? service;
    private static string? pidFile;
    private static FileStream? runtimeLock;
    private static FileStream? globalCoreLock;
    private static ExistingClientAttachment? attached;
    private static AttachedClientPipe? attachedPipe;
    private static NativeReferencePlan? reference;
    private static readonly NativeSessionEvents sessionEvents = new();
    private static bool offlineSession;
    private static string startupStage = "layout";
    private static readonly CancellationTokenSource stopping = new();
    private static PosixSignalRegistration[]? signals;
    private static readonly JsonSerializerOptions cloudJson = new() { PropertyNamingPolicy = JsonNamingPolicy.CamelCase };

    public static async Task<int> Main(string[] args)
    {
        int code = await Run(args);
        // Valve's native threads (CHTTPClientThread) outlive sign-off; a normal .NET exit tears
        // the runtime down under them and they crash. Cleanup is done, so leave at once.
        GC.KeepAlive(signals);
        Console.Out.Flush();
        Console.Error.Flush();
        _exit(code);
        return code;
    }

    [DllImport("libc")] private static extern void _exit(int status);

    private static async Task<int> Run(string[] args)
    {
        try
        {
            if (!OperatingSystem.IsLinux() || RuntimeInformation.ProcessArchitecture != Architecture.X64)
                throw new RuntimeFailure("unsupported_platform");
            if (args.Contains("--probe-library"))
            {
                // For the provisioner: probe a staged build before it may become the runtime.
                SteamClientProbe.Report staged = Probe(Argument(args, "--probe-library"));
                Reply(null, staged.Passed, ProbeResult(staged), staged.Passed ? null : "steam_core_interface_mismatch");
                return staged.Passed ? 0 : 1;
            }
            using ParentLifetime parentLifetime=new(stopping.Cancel,args);
            string runtimeRoot = Argument(args, "--runtime-root");
            string managedHome = Argument(args, "--home");
            if (args.Contains("--attach-existing"))
            {
                startupStage = "existing_client_layout";
                attached = ExistingClientAttachment.Inspect(runtimeRoot, managedHome);
                runtimeRoot = attached.Root; managedHome = attached.Home; manifestVersion = attached.ManifestVersion;
            }
            else ValidateLayout(runtimeRoot, managedHome);
            startupStage = "interface_probe";
            probe = Probe(Path.Combine(runtimeRoot, "linux64", "steamclient.so"));
            if (!probe.Passed)
            {
                // Output is not isolated yet: this one line reaches the host log.
                Console.Error.WriteLine($"steam core refused: {probe.Interface}.{probe.Method} {probe.Found}");
                throw new RuntimeFailure("steam_core_interface_mismatch");
            }
            if (args.Contains("--reference-plan"))
            {
                if (attached != null) throw new RuntimeFailure("cloud_setup_unavailable");
                startupStage = "reference_mounts";
                reference = NativeReferencePlan.Load(Argument(args, "--reference-plan"), runtimeRoot, managedHome);
                startupStage = "startup_baseline";
                StartupBaseline.Verify(Argument(args, "--startup-manifest"),
                    ScalarArgument(args, "--startup-sha256"), new(reference.AppId, reference.SteamId,
                        reference.ContentPath, reference.Home, reference.CompatDataPath == null ? "linux_native" : "proton",
                        reference.CompatDataPath), ScalarArgument(args, "--startup-version"));
            }
            if (args.Contains("--check-layout"))
            {
                Reply(null, true, new { ready = false, layout_valid = true, manifest_version = manifestVersion,
                    steam_client_versions = probe.SteamClientVersions });
                return 0;
            }

            if (attached == null)
            {
                string ownerHome = Environment.GetEnvironmentVariable("MYGS_STEAM_ORIGINAL_HOME")
                    ?? Environment.GetEnvironmentVariable("HOME") ?? "";
                RefuseLivePid(Path.Combine(ownerHome, ".steam", "steam.pid"));
                if (Path.GetFullPath(ownerHome) == managedHome)
                    throw new RuntimeFailure("managed_home_must_be_separate");
                if (Environment.GetEnvironmentVariable("MYGS_STEAM_CORE_BOOTSTRAPPED") != "1" ||
                    Environment.GetEnvironmentVariable("HOME") != managedHome ||
                    Environment.GetEnvironmentVariable("MYGS_STEAM_RUNTIME_ROOT") != runtimeRoot)
                    Reexec(parentLifetime.WithArguments(args), runtimeRoot, managedHome, ownerHome);
            }

            IsolateOutput(attached == null ? Path.Combine(runtimeRoot, "logs", StderrLog) : null);
            stopping.Token.ThrowIfCancellationRequested();
            {
                if (attached == null)
                {
                    startupStage = "global_instance";
                    AcquireRuntime(managedHome);
                    try {globalCoreLock=ServiceOwnership.AcquireGlobalLock(Environment.GetEnvironmentVariable("XDG_RUNTIME_DIR")??"");}
                    catch(IOException){throw new RuntimeFailure("steam_core_busy");}
                    CheckServicePortAvailable();
                    if (reference is { CompatDataPath: not null, CompatTool: null })
                    {
                        // A failure leaves the tool unregistered; PrepareCompatibility then refuses Cloud.
                        try { CompatPlaceholder.Register(runtimeRoot); }
                        catch (Exception failure) { CloudCoordinator.Escaped("compat.register", failure); }
                    }
                    startupStage = "service";
                    StartService(runtimeRoot);
                }
                startupStage = attached == null ? "client_core" : "existing_client";
                Logging.SetFromLoggerFactory(new SilentLoggerFactory());
                client = new SteamClientBuilder().WithNativeBackend(new NativeSteamClientCreateOptions
                {
                    ClientDLLPath = Path.Combine(runtimeRoot, "linux64", "steamclient.so"),
                    ConnectionTypes = attached == null ? ConnectionType.NewClient : ConnectionType.ExistingClient,
                    AutomaticCallbackPump = true,
                    HookLoggingFunctions = false,
                    EnableConCommandSystem = false,
                    EnableSpew = false,
                    IsUIProcess = false,
                    // OpenSteamworks' download poller is unused here and faults on Valve's latest build
                    // (its RunFrame throws on the callback thread, which aborts the process).
                    DownloadsHelper_UpdateInterval = 1e11, // never: years in either unit, still a valid TimeSpan
                    LoggingSettings = new LoggingSettings(new SilentLoggerFactory())
                        { LogIncomingCallbacks = true, LogCallbackContents = false },
                }).Build();
                interfaceCheck = CheckLoadedVtables(Path.Combine(runtimeRoot, "linux64", "steamclient.so"));
                // Callback IDs and signatures follow OpenSteamworks 1.2.2.
                // These observe session ownership, never kick or reconnect another client.
                using ICallbackHandler connected = client.CallbackManager.Register<SteamServersConnected_t>(
                    (ICallbackHandler _, in SteamServersConnected_t _) => sessionEvents.Connected());
                using ICallbackHandler disconnected = client.CallbackManager.Register<SteamServersDisconnected_t>(
                    (ICallbackHandler _, in SteamServersDisconnected_t value) => sessionEvents.Disconnected((uint)value.m_EResult));
                using ICallbackHandler connectFailure = client.CallbackManager.Register<SteamServerConnectFailure_t>(
                    (ICallbackHandler _, in SteamServerConnectFailure_t value) => sessionEvents.Disconnected((uint)value.m_EResult));
                if (attached == null)
                {
                    if (!client.IClientUtils.BIsGlobalInstance() || client.IsCrossProcess)
                        throw new RuntimeFailure("global_instance_failed");
                }
                else
                {
                    attachedPipe = new AttachedClientPipe(client, attached.CheckStillCurrent);
                    attached.CheckStillCurrent();
                    // Pipe ownership comes from ExistingClient-only creation and the verified foreign PID.
                    if (!client.IsCrossProcess) throw new RuntimeFailure("official_client_not_remote");
                    string reported = ExistingClientAttachment.CanonicalDirectory(client.IClientUtils.GetInstallPath());
                    // In an attached Linux pipe GetInstallPath reports the loaded stub's linux64 directory.
                    if (reported != attached.Root && reported != Path.Combine(attached.Root, "linux64"))
                        throw new RuntimeFailure("official_client_install_mapping_unverified");
                }
                NativeCloudCore cloudCore = new(client, managedHome, runtimeRoot,
                    attached == null ? null : Path.Combine(managedHome, ".local/share/mygs/cloud-conflicts"),
                    attached == null ? null : attached.CheckStillCurrent, reference, probe.CompatSlots);
                if (reference != null)
                {
                    client.IClientAppManager.SetDownloadingEnabled(false);
                    if (client.IClientAppManager.BIsDownloadingEnabled()) throw new RuntimeFailure("cloud_setup_unavailable");
                    reference.Verify();
                }
                CloudCoordinator cloud = new(cloudCore);
                // Register after native loading. Some IPC paths still exit with the conventional signal status.
                // Kept until _exit, not disposed with this loop: the supervisor's SIGTERM follows "quit"
                // while cleanup runs, and .NET's default handling tears the runtime down under Valve's threads.
                signals = [PosixSignalRegistration.Create(PosixSignal.SIGTERM, OnSignal),
                    PosixSignalRegistration.Create(PosixSignal.SIGINT, OnSignal)];
                startupStage = "stdin";
                using var input = new FileStream("/proc/self/fd/0", FileMode.Open,
                    FileAccess.Read, FileShare.ReadWrite, 1, FileOptions.None);
                while (!stopping.IsCancellationRequested)
                {
                    string? line;
                    try { line = await ReadBoundedLine(input, stopping.Token); }
                    catch (OperationCanceledException) { break; }
                    catch (RuntimeFailure failure)
                    {
                        Reply(null, false, error: failure.Code);
                        break;
                    }
                    if (line == null) break;
                    string? id = null;
                    string? operation = null;
                    try
                    {
                        using JsonDocument request = JsonDocument.Parse(line);
                        JsonElement root = request.RootElement;
                        id = root.GetProperty("id").GetString();
                        operation = root.GetProperty("operation").GetString();
                        if (string.IsNullOrEmpty(id)) throw new RuntimeFailure("invalid_request");
                        if (attached != null)
                        {
                            ExistingClientAttachment.CheckOperation(operation);
                            if (operation != "quit") attached.CheckStillCurrent();
                        }
                        switch (operation)
                        {
                            case "status":
                                Reply(id, true, Status());
                                break;
                            case "login":
                                JsonElement payload = root.GetProperty("payload");
                                string account = RequiredString(payload, "accountName");
                                string token = RequiredString(payload, "refreshToken");
                                string expectedId = RequiredString(payload, "steamId");
                                if (account.Length > 256 || token.Length > 32_768 || expectedId.Length != 17 ||
                                    !ulong.TryParse(expectedId, NumberStyles.None, CultureInfo.InvariantCulture, out ulong expectedAccount))
                                    throw new RuntimeFailure("invalid_request");
                                // Only a host that starts a new core itself asks for it.
                                TimeSpan? connectLimit = payload.TryGetProperty("connectLimitMs", out JsonElement connect)
                                    && connect.TryGetInt32(out int connectMs) && connectMs > 0 ? TimeSpan.FromMilliseconds(connectMs) : null;
                                uint? unreachable = null;
                                try
                                {
                                    if (!client.UserHelper.LoggedIn)
                                        await CoreLogOn.WithToken(client, account, token, TimeSpan.FromSeconds(60), connectLimit, stopping.Token);
                                }
                                catch (EResultException failure) when (CoreSignIn.AllowsOffline((uint)failure.Result)) { unreachable = (uint)failure.Result; }
                                catch (EResultException failure) { throw new RuntimeFailure(CoreSignIn.FromResult((uint)failure.Result)); }
                                catch (NotConnectedException) { throw new RuntimeFailure("signin_connect_stalled"); }
                                catch (TimeoutException) { throw new RuntimeFailure("signin_timeout"); }
                                catch (OperationCanceledException) when (!stopping.IsCancellationRequested) { throw new RuntimeFailure("signin_cancelled"); }
                                catch (ArgumentException) { throw new RuntimeFailure("signin_credentials_rejected"); }
                                catch (FormatException) { throw new RuntimeFailure("signin_credentials_rejected"); }
                                if (unreachable != null || !client.UserHelper.Online)
                                {
                                    // Steam is unreachable: sign in offline from the cached login of an earlier
                                    // online sign-in. BLoggedOn stays false offline; identity and licences work.
                                    if (!await LogOnOffline(account, expectedAccount))
                                        throw new RuntimeFailure(CoreSignIn.FromResult(unreachable ?? 3));
                                    Reply(id, true, Status());
                                    break;
                                }
                                if (client.UserHelper.SteamID.SteamID64.ToString(CultureInfo.InvariantCulture) != expectedId)
                                {
                                    client.IClientUser.LogOff();
                                    throw new RuntimeFailure("signin_account_mismatch");
                                }
                                cloudCore.PrepareCompatibility();
                                Reply(id, true, Status());
                                break;
                            case "logoff":
                                client.IClientUser.LogOff();
                                offlineSession = false;
                                Reply(id, true, new { authenticated = false, steam_id = (string?)null });
                                break;
                            case "cloud.capability":
                                CloudBinding capabilityBinding = root.GetProperty("payload").Deserialize<CloudBinding>(cloudJson)
                                    ?? throw new RuntimeFailure("invalid_request");
                                CloudStatus capability = cloudCore.Capability(capabilityBinding)
                                    ?? new("unavailable", "cloud_setup_unavailable");
                                Reply(id, true, new { state = capability.State, reason = capability.Reason,
                                    evidence = cloudCore.CapabilityEvidence(capabilityBinding) });
                                break;
                            case "cloud.archive":
                                CloudBinding archived = root.GetProperty("payload").Deserialize<CloudBinding>(cloudJson)
                                    ?? throw new RuntimeFailure("invalid_request");
                                Reply(id, true, await cloudCore.ArchiveVersions(archived, stopping.Token));
                                break;
                            case "cloud.inspect":
                                CloudBinding inspected = root.GetProperty("payload").Deserialize<CloudBinding>(cloudJson)
                                    ?? throw new RuntimeFailure("invalid_request");
                                uint? probeTool = root.GetProperty("payload").TryGetProperty("toolAppId", out JsonElement tool)
                                    && tool.TryGetUInt32(out uint toolId) && toolId != 0 ? toolId : null;
                                Reply(id, true, cloudCore.Inspect(inspected, probeTool));
                                break;
                            case "cloud.compare":
                                CloudBinding comparing = root.GetProperty("payload").Deserialize<CloudBinding>(cloudJson)
                                    ?? throw new RuntimeFailure("invalid_request");
                                Reply(id, true, (await cloud.Compare(comparing, stopping.Token)).Wire());
                                break;
                            case "cloud.status":
                            case "cloud.sync":
                            case "cloud.resolve":
                                JsonElement cloudPayload = root.GetProperty("payload");
                                CloudBinding binding = cloudPayload.Deserialize<CloudBinding>(cloudJson)
                                    ?? throw new RuntimeFailure("invalid_request");
                                CloudStatus cloudResult;
                                try
                                {
                                    cloudResult = operation switch
                                    {
                                        "cloud.sync" => await cloud.Sync(binding, RequiredString(cloudPayload, "direction"), stopping.Token,
                                            cloudPayload.TryGetProperty("compared", out JsonElement decided) && decided.ValueKind == JsonValueKind.True),
                                        "cloud.resolve" => await cloud.Resolve(binding, RequiredString(cloudPayload, "choice"), stopping.Token),
                                        _ => cloud.Status(binding),
                                    };
                                }
                                catch (Exception failure) { cloudResult = CloudCoordinator.Escaped(operation, failure); }
                                if (operation is "cloud.sync" or "cloud.resolve") cloudCore.WriteSyncEvidence(binding, cloudResult);
                                Dictionary<string, object?> cloudReply = new() { ["state"] = cloudResult.State, ["reason"] = cloudResult.Reason };
                                // Only an upload that listed the local side adds fields; an older host ignores them.
                                if (operation != "cloud.status" && cloud.UploadListing is CloudUploadListing listing)
                                {
                                    cloudReply["files"] = listing.Files.Select(f => new { name = f.Name, size = f.Size, sha1 = f.Sha1 });
                                    if (listing.RemoteVersion != null) cloudReply["remoteVersion"] = listing.RemoteVersion;
                                }
                                Reply(id, true, cloudReply);
                                break;
                            case "app.running":
                                // The first registration is the game's steam.exe stub connecting its steamclient.
                                if (client == null || !root.GetProperty("payload").TryGetProperty("appId", out JsonElement runningApp)
                                    || !runningApp.TryGetUInt32(out uint runningId) || runningId == 0)
                                    throw new RuntimeFailure("invalid_request");
                                Reply(id, true, new { running = (client.IClientAppManager.GetAppInstallState(
                                    (OpenSteamworks.Data.AppId_t)runningId) & EAppState.AppRunning) != 0 });
                                break;
                            case "quit":
                                Reply(id, true, new { authenticated = false, stopping = true });
                                stopping.Cancel();
                                break;
                            default:
                                throw new RuntimeFailure("unsupported_operation");
                        }
                    }
                    catch (OperationCanceledException) when (stopping.IsCancellationRequested) { break; }
                    catch (Exception exception)
                    {
                        Exception cause = exception.GetBaseException();
                        Reply(id, false, new { stage = cause is CloudDiagnosticFailure diagnostic ? diagnostic.Phase
                                : operation == "login" ? "signin" : "request",
                            failure_type = ProtocolSafety.FailureType(cause),
                            provider_host = cause is CloudDiagnosticFailure providerFailure ? providerFailure.ProviderHost
                                : cause is CloudFailure cloudFailure ? cloudFailure.ProviderHost : null },
                            error: cause is EResultException result ? CoreSignIn.FromResult((uint)result.Result)
                                : FailureCode(cause, "runtime_operation_failed"));
                    }
                }
            }
            return 0;
        }
        catch (Exception exception)
        {
            Reply(null, false, new { stage = startupStage, failure_type = ProtocolSafety.FailureType(exception.GetBaseException()) },
                error: FailureCode(exception, "runtime_start_failed"));
            return 1;
        }
        finally
        {
            // Native shutdown has no documented deadline. The supervisor enforces its own timeout.
            try
            {
                if (attached == null)
                {
                    if(client!=null)client.IClientUser.LogOff();
                    client?.Dispose();
                }
                else attachedPipe?.Dispose();
            }
            catch { }
            if (service != null)
            {
                try { if (!service.HasExited) service.Kill(entireProcessTree: true); } catch { }
                service.Dispose();
            }
            try
            {
                if (pidFile != null && File.ReadAllText(pidFile).Trim() == Environment.ProcessId.ToString(CultureInfo.InvariantCulture))
                    File.Delete(pidFile);
            }
            catch { }
            runtimeLock?.Dispose();
            globalCoreLock?.Dispose();
        }
    }

    private static object Status()
    {
        bool ready = client != null && (attached != null || service?.HasExited == false);
        bool online = ready && client!.UserHelper.Online && sessionEvents.Available;
        bool offline = ready && !online && offlineSession;
        if (online)
        {
            uint ignoredAccount = 0;
            sessionEvents.Playing(client!.IClientUser.BIsOtherSessionPlaying(ref ignoredAccount));
        }
        return new
        {
            ready,
            authenticated = online || offline,
            offline,
            playing_elsewhere = sessionEvents.PlayingElsewhere,
            session_event = sessionEvents.LastEvent,
            steam_id = online || offline ? client!.UserHelper.SteamID.SteamID64.ToString(CultureInfo.InvariantCulture) : null,
            manifest_version = manifestVersion,
            steam_client_versions = probe?.SteamClientVersions,
            interface_vtables = interfaceCheck,
            pid = Environment.ProcessId,
            runtime_library_path = Environment.GetEnvironmentVariable("LD_LIBRARY_PATH"),
            attached = attached != null,
            client_pid = attached?.ClientPid ?? Environment.ProcessId,
            reference_fingerprint = reference?.Fingerprint,
        };
    }

    /// Offline logon from the cached login (ConnectCache). Sign-out removes it, which turns this off.
    /// Accept only the expected account's identity; offline mode is not persisted across core starts.
    private static async Task<bool> LogOnOffline(string account, ulong expectedAccount)
    {
        if (attached != null || !client!.UserHelper.BHasCachedCredentials(account)) return false;
        client.IClientUser.SetAccountNameForCachedCredentialLogin(account, false);
        client.IClientUser.LogOnOffline(true);
        for (int wait = 0; wait < 40; wait++)
        {
            if (client.IClientUser.GetSteamID().SteamID64 == expectedAccount) { offlineSession = true; return true; }
            await Task.Delay(250, stopping.Token);
        }
        client.IClientUser.LogOff();
        client.UserHelper.Offline = false;
        return false;
    }

    private static SteamClientProbe.Report Probe(string library)
    {
        try { return SteamClientProbe.Probe(library, SteamClientProbe.OpenSteamworksTables(typeof(ISteamClient).Assembly)); }
        catch (Exception exception) when (exception is IOException or InvalidDataException or UnauthorizedAccessException)
        { throw new RuntimeFailure("steam_core_unreadable"); }
    }

    private static object ProbeResult(SteamClientProbe.Report report) => new
    {
        passed = report.Passed, @interface = report.Interface, method = report.Method, found = report.Found,
        steam_client_versions = report.SteamClientVersions, compat_methods = report.CompatSlots.Keys.Order().ToArray(),
    };

    /// Evidence that the objects called are the vtables the probe read: each interface object's vtable
    /// pointer, relative to where steamclient.so is mapped. Reported in status, not a gate: the static
    /// probe already refused a build whose slots moved.
    private static object CheckLoadedVtables(string library)
    {
        try
        {
            string? mapping = File.ReadLines("/proc/self/maps").FirstOrDefault(line =>
                line.EndsWith(" " + library, StringComparison.Ordinal) && line.Split(' ', StringSplitOptions.RemoveEmptyEntries)[2] == "00000000");
            if (mapping == null || probe == null) return new { available = false };
            ulong loaded = ulong.Parse(mapping[..mapping.IndexOf('-')], NumberStyles.HexNumber, CultureInfo.InvariantCulture);
            List<string> matched = [], mismatched = [];
            foreach ((string name, ulong address) in probe.Vtables)
                if (typeof(ISteamClient).GetProperty(name)?.GetValue(client) is CppSourceGen.ICppClass native && native.ObjectPtr != 0)
                    ((ulong)Marshal.ReadIntPtr(native.ObjectPtr) - loaded == address ? matched : mismatched).Add(name);
            return new { available = true, matched = matched.Count, mismatched };
        }
        catch (Exception exception) { return new { available = false, failure = ProtocolSafety.FailureType(exception) }; }
    }

    private static string ScalarArgument(string[] args, string name)
    {
        int index = Array.IndexOf(args, name);
        if (index < 0 || index + 1 >= args.Length || args[index + 1].Length is 0 or > 256
            || args[index + 1].Any(char.IsControl)) throw new RuntimeFailure("cloud_setup_unavailable");
        return args[index + 1];
    }

    private static string Argument(string[] args, string name)
    {
        int index = Array.IndexOf(args, name);
        if (index < 0 || index + 1 >= args.Length || !Path.IsPathFullyQualified(args[index + 1]))
            throw new RuntimeFailure("invalid_arguments");
        return Path.TrimEndingDirectorySeparator(Path.GetFullPath(args[index + 1]));
    }

    private static void ValidateLayout(string root, string home)
    {
        string[] required = ["linux64/steamclient.so", "linux32/steamclient.so", "ubuntu12_32/steamservice.so",
            "ubuntu12_32/steam-runtime/run.sh", "native/steamserviced", "native/libmygs-steam-bootstrap64.so",
            "native/libmygs-steam-bootstrap32.so", "package/steam_client_ubuntu12.manifest"];
        if (root == home || !Directory.Exists(root) || required.Any(path => !File.Exists(Path.Combine(root, path))))
            throw new RuntimeFailure("runtime_layout_invalid");
        string manifest = File.ReadAllText(Path.Combine(root, required[^1]));
        try { manifestVersion = ExistingClientAttachment.CheckManifest(manifest); }
        catch (CloudFailure) { throw new RuntimeFailure("runtime_version_mismatch"); }
        if (new DirectoryInfo(home).LinkTarget != null)
            throw new RuntimeFailure("runtime_layout_invalid");
        if (OperatingSystem.IsLinux())
        {
            const UnixFileMode publicAccess = UnixFileMode.GroupRead | UnixFileMode.GroupWrite |
                UnixFileMode.GroupExecute | UnixFileMode.OtherRead | UnixFileMode.OtherWrite | UnixFileMode.OtherExecute;
            if ((File.GetUnixFileMode(root) & publicAccess) != 0 || (File.GetUnixFileMode(home) & publicAccess) != 0)
                throw new RuntimeFailure("runtime_directories_not_private");
        }
        foreach ((string name, string target) in new[] { ("root", root), ("steam", root),
                     ("sdk32", Path.Combine(root, "linux32")), ("sdk64", Sdk64Target(root)) })
        {
            string link = Path.Combine(home, ".steam", name);
            if (!Directory.Exists(link) || Directory.ResolveLinkTarget(link, returnFinalTarget: true)?.FullName != target)
                throw new RuntimeFailure("runtime_layout_invalid");
        }
    }

    // The shim's sdk64 only once its stand-in is installed; Valve's linux64 until then.
    private static string Sdk64Target(string root) =>
        File.Exists(Path.Combine(root, "native", "sdk64", "steamclient.so"))
            ? Path.Combine(root, "native", "sdk64") : Path.Combine(root, "linux64");

    private static void AcquireRuntime(string home)
    {
        Directory.CreateDirectory(home);
        Directory.CreateDirectory(Path.Combine(home, ".steam"));
        string lockPath = Path.Combine(home, ".steam", "mygs-runtime.lock");
        pidFile = Path.Combine(home, ".steam", "steam.pid");
        if (new FileInfo(pidFile).LinkTarget != null || new FileInfo(lockPath).LinkTarget != null)
            throw new RuntimeFailure("runtime_layout_invalid");
        runtimeLock = new FileStream(lockPath, FileMode.OpenOrCreate, FileAccess.ReadWrite, FileShare.None);
        RefuseLivePid(pidFile);
        File.WriteAllText(pidFile, Environment.ProcessId.ToString(CultureInfo.InvariantCulture), new UTF8Encoding(false));
        if (OperatingSystem.IsLinux()) File.SetUnixFileMode(pidFile, UnixFileMode.UserRead | UnixFileMode.UserWrite);
    }

    private static void RefuseLivePid(string path)
    {
        if (!File.Exists(path)) return;
        if (!int.TryParse(File.ReadAllText(path).Trim(), out int pid) || pid <= 0) return;
        try
        {
            using Process process = Process.GetProcessById(pid);
            if (!process.HasExited) throw new RuntimeFailure("steam_instance_running");
        }
        catch (ArgumentException) { }
    }

    private static void CheckServicePortAvailable()
    {
        using Socket socket = new(AddressFamily.InterNetwork, SocketType.Stream, ProtocolType.Tcp);
        try { socket.Bind(new IPEndPoint(IPAddress.Loopback, 57344)); }
        catch (SocketException) { throw new RuntimeFailure("steam_service_port_busy"); }
    }

    private static void StartService(string root)
    {
        ProcessStartInfo start = new(Path.Combine(root, "native", "steamserviced"))
        {
            WorkingDirectory = root,
            UseShellExecute = false,
        };
        start.Environment["LD_PRELOAD"] = Path.Combine(root, "native", "libmygs-steam-bootstrap32.so");
        start.Environment["OPENSTEAM_PID"] = Environment.ProcessId.ToString(CultureInfo.InvariantCulture);
        service = Process.Start(start) ?? throw new RuntimeFailure("steam_service_start_failed");
        long serviceBirth=ServiceOwnership.Birth(service.Id);
        DateTime deadline = DateTime.UtcNow.AddSeconds(10);
        while (DateTime.UtcNow < deadline)
        {
            if (service.HasExited) throw new RuntimeFailure("steam_service_start_failed");
            using Socket probe = new(AddressFamily.InterNetwork, SocketType.Stream, ProtocolType.Tcp);
            try {
                probe.Connect(IPAddress.Loopback, 57344);
                if(!ServiceOwnership.ListenerBelongsTo(service.Id,serviceBirth,57344))throw new RuntimeFailure("steam_service_listener_unverified");
                return;
            }
            catch (SocketException) { Thread.Sleep(25); }
        }
        throw new RuntimeFailure("steam_service_start_timeout");
    }

    private static void Reexec(string[] args, string root, string home, string ownerHome)
    {
        ProcessStartInfo query = new(Path.Combine(root, "ubuntu12_32", "steam-runtime", "run.sh"))
        {
            UseShellExecute = false,
            RedirectStandardOutput = true,
            RedirectStandardError = true,
        };
        query.ArgumentList.Add("--print-steam-runtime-library-paths");
        using Process paths = Process.Start(query) ?? throw new RuntimeFailure("steam_runtime_query_failed");
        string libraries = paths.StandardOutput.ReadToEnd().Trim();
        if (!paths.WaitForExit(10_000) || paths.ExitCode != 0)
        {
            if (!paths.HasExited) paths.Kill(entireProcessTree: true);
            throw new RuntimeFailure("steam_runtime_query_failed");
        }
        SetEnv("MYGS_STEAM_ORIGINAL_HOME", ownerHome);
        SetEnv("MYGS_STEAM_CORE_BOOTSTRAPPED", "1");
        SetEnv("MYGS_STEAM_RUNTIME_ROOT", root);
        SetEnv("HOME", home);
        SetEnv("XDG_DATA_HOME", Path.Combine(home, ".local", "share"));
        SetEnv("XDG_CONFIG_HOME", Path.Combine(home, ".config"));
        SetEnv("XDG_CACHE_HOME", Path.Combine(home, ".cache"));
        // steamrt64: libvideo.so and its codecs, which 64-bit steamclient loads at start.
        SetEnv("LD_LIBRARY_PATH", string.Join(':', Path.Combine(root, "ubuntu12_64"), Path.Combine(root, "ubuntu12_32"), root,
            Path.Combine(root, "steamrt64"), libraries));
        SetEnv("STEAM_RUNTIME_LIBRARY_PATH", libraries);
        SetEnv("LD_PRELOAD", Path.Combine(root, "native", "libmygs-steam-bootstrap64.so"));
        Directory.SetCurrentDirectory(root);
        string executable = Environment.ProcessPath ?? throw new RuntimeFailure("reexec_failed");
        List<string> arguments = [executable];
        if (Path.GetFileName(executable) == "dotnet") arguments.Add(typeof(Program).Assembly.Location);
        arguments.AddRange(args);
        IntPtr[] nativeArgs = arguments.Select(Marshal.StringToCoTaskMemUTF8).Append(IntPtr.Zero).ToArray();
        IntPtr vector = Marshal.AllocHGlobal(nativeArgs.Length * IntPtr.Size);
        Marshal.Copy(nativeArgs, 0, vector, nativeArgs.Length);
        execv(executable, vector);
        throw new RuntimeFailure("reexec_failed");
    }

    /// Valve's spew and .NET's crash report: the host logs its tail after an abnormal exit.
    internal const string StderrLog = "mygs-core-stderr.txt";

    /// Keeps the protocol channel clean. Stderr goes to a private file in the managed root, never
    /// in an attached official client's own tree (`errorLog` null): there it is discarded.
    private static void IsolateOutput(string? errorLog)
    {
        int duplicate = dup(1);
        int nullFd = open("/dev/null", 1);
        int errorFd = nullFd;
        if (errorLog != null)
        {
            Directory.CreateDirectory(Path.GetDirectoryName(errorLog)!, UnixFileMode.UserRead | UnixFileMode.UserWrite | UnixFileMode.UserExecute);
            // O_WRONLY | O_CREAT | O_APPEND | O_NOFOLLOW, never through a link. Appended, so a second core
            // refused as busy keeps the running one's tail; emptied (O_TRUNC) once past 1 MiB.
            bool full = File.Exists(errorLog) && new FileInfo(errorLog).Length > 1 << 20;
            errorFd = open(errorLog, 0x1 | 0x40 | 0x400 | 0x20000 | (full ? 0x200 : 0), 0x180);
        }
        if (duplicate < 0 || nullFd < 0 || errorFd < 0 || dup2(nullFd, 1) < 0 || dup2(errorFd, 2) < 0)
            throw new RuntimeFailure("protocol_channel_failed");
        if (errorFd != nullFd) close(errorFd);
        close(nullFd);
        protocol = new StreamWriter(new FileStream(new SafeFileHandle((IntPtr)duplicate, true), FileAccess.Write), new UTF8Encoding(false)) { AutoFlush = true };
        Console.SetOut(TextWriter.Null);
        // Fd 2 is the stderr file (or /dev/null when attached): MyGS's own check lines go there too.
        Console.SetError(ProtocolSafety.DiagnosticWriter(2));
    }

    private static string RequiredString(JsonElement value, string name)
        => value.TryGetProperty(name, out JsonElement child) && child.ValueKind == JsonValueKind.String && !string.IsNullOrEmpty(child.GetString())
            ? child.GetString()! : throw new RuntimeFailure("invalid_request");
    private static async Task<string?> ReadBoundedLine(FileStream reader, CancellationToken token)
    {
        using MemoryStream line = new();
        int descriptor=reader.SafeFileHandle.DangerousGetHandle().ToInt32();
        PollDescriptor state=new(){Descriptor=descriptor,Events=1};
        byte[] character=new byte[1];
        while(true)
        {
            token.ThrowIfCancellationRequested();
            state.Returned=0;
            int ready=poll(ref state,1,50);
            if(ready<0){if(Marshal.GetLastPInvokeError()==4)continue;throw new RuntimeFailure("protocol_channel_failed");}
            if(ready==0){await Task.Delay(1,token);continue;}
            if((state.Returned&32)!=0)throw new RuntimeFailure("protocol_channel_failed");
            int count=reader.Read(character,0,1);
            if(count==0)break;
            if(character[0]=='\n')return new UTF8Encoding(false,true).GetString(line.GetBuffer(),0,(int)line.Length);
            if(line.Length==65_536)throw new RuntimeFailure("request_too_large");
            line.WriteByte(character[0]);
        }
        return line.Length==0?null:new UTF8Encoding(false,true).GetString(line.GetBuffer(),0,(int)line.Length);
    }
    [StructLayout(LayoutKind.Sequential)]private struct PollDescriptor{public int Descriptor;public short Events;public short Returned;}
    [DllImport("libc",SetLastError=true)]private static extern int poll(ref PollDescriptor descriptors,nuint count,int timeout);
    private static string FailureCode(Exception exception, string fallback)
        => ProtocolSafety.ErrorCode(exception switch { RuntimeFailure failure => failure.Code, CloudFailure failure => failure.Reason, _ => null }, fallback);
    private static void Reply(string? id, bool ok, object? result = null, string? error = null)
        => protocol.WriteLine(JsonSerializer.Serialize(new { id, ok, result, error }));
    private static void OnSignal(PosixSignalContext context) { context.Cancel = true; stopping.Cancel(); }
    private static void SetEnv(string name, string value)
    {
        Environment.SetEnvironmentVariable(name, value);
        if (setenv(name, value, 1) != 0) throw new RuntimeFailure("environment_setup_failed");
    }

    private sealed class RuntimeFailure(string code) : Exception { public string Code { get; } = code; }
    private sealed class SilentLogger(string category) : ILogger { public void Write(LogLevel level, string data)
        => CloudCallbackDiagnostics.Observe(category, data); }
    private sealed class SilentLoggerFactory : ILoggerFactory { public ILogger CreateLogger(string name) => new SilentLogger(name); }
    [DllImport("libc", SetLastError = true)] private static extern int execv(string path, IntPtr arguments);
    [DllImport("libc", SetLastError = true)] private static extern int setenv(string name, string value, int overwrite);
    [DllImport("libc", SetLastError = true)] private static extern int dup(int fd);
    [DllImport("libc", SetLastError = true)] private static extern int dup2(int source, int target);
    [DllImport("libc", SetLastError = true)] private static extern int open(string path, int flags);
    [DllImport("libc", SetLastError = true)] private static extern int open(string path, int flags, int mode);
    [DllImport("libc", SetLastError = true)] private static extern int close(int fd);
}
