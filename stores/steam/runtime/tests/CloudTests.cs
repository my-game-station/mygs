// No credentials, game installation or native library required. These exercise the
// orchestration boundary; genuine account synchronization is a separate hardware gate.
internal static class CloudTests
{
    private static readonly CloudBinding binding = new(123, "76561198000000000", "/content", "/home", "linux_native", null);
    private static readonly TimeSpan shortDeadline = TimeSpan.FromMilliseconds(40);
    public static async Task Main(string[] args)
    {
        if (args.Length == 4 && args[0] == "--verify-reference")
        {
            ReferenceTests.VerifyChild(args[1], args[2], args[3]); return;
        }
        if (args.Length == 6 && args[0] == "--verify-plan")
        {
            await ReferenceTests.VerifyPlanChild(args[1], args[2], args[3], args[4], args[5]); return;
        }
        int passed = CoreSignInTests.Run()+ServiceOwnershipTests.Run()+NativeSessionTests.Run();
        async Task Check(string name, Func<Task> test) { await test(); Console.WriteLine($"PASS {name}"); passed++; }
        void Equal(object? expected, object? actual) { if (!Equals(expected, actual)) throw new Exception($"Expected {expected}, got {actual}"); }

        await Check("downloads Steam switched back on are switched off again; only ones that stay on refuse", () =>
        {
            bool on = true; int disabled = 0;
            Equal(true, CloudPaths.DownloadsOff(() => on, () => { disabled++; on = false; }));
            Equal(1, disabled);
            Equal(true, CloudPaths.DownloadsOff(() => on, () => disabled++));
            Equal(1, disabled);
            on = true;
            Equal(false, CloudPaths.DownloadsOff(() => on, () => disabled++));
            Equal(2, disabled);
            return Task.CompletedTask;
        });
        await Check("a new compatibility tool selection is asked again until Steam applies it", () =>
        {
            int asked = 0, waits = 0;
            Equal(true, CloudPaths.Settles(() => ++asked >= 3, 8, () => waits++));
            Equal(2, waits);
            asked = 0; waits = 0;
            Equal(false, CloudPaths.Settles(() => ++asked >= 3, 0, () => waits++));
            Equal(0, waits);
            Equal(false, CloudPaths.Settles(() => false, 8, () => waits++));
            Equal(8, waits);
            return Task.CompletedTask;
        });
        await Check("cached success cannot acknowledge transfer; timeout blocks ambiguous retry", async () =>
        {
            FakeCore core = new(); CloudCoordinator cloud = new(core, shortDeadline);
            Equal("up_to_date", cloud.Status(binding).State);
            Equal("sync_timeout", (await cloud.Sync(binding, "download", default)).Reason);
            Equal("sync_outcome_unknown", (await cloud.Sync(binding, "download", default)).Reason);
            Equal(1, core.Calls); Equal(0, core.Subscriptions);
        });
        await Check("subscribe before call accepts synchronous native completion", async () =>
        {
            FakeCore core = new(); core.OnSync = (app, direction) => core.Emit(app, direction, true);
            Equal("up_to_date", (await new CloudCoordinator(core).Sync(binding, "upload", default)).State);
            Equal(0, core.Subscriptions);
        });
        await Check("cached completion delivered while registering cannot complete new sync", async () =>
        {
            FakeCore core = new() { EmitDuringSubscribe = true };
            Equal("sync_timeout", (await new CloudCoordinator(core, shortDeadline).Sync(binding, "download", default)).Reason);
        });
        await Check("another app and the opposite transfer direction cannot acknowledge", async () =>
        {
            FakeCore core = new(); core.OnSync = (app, _) => { core.Emit(app + 1, "download", true); core.Emit(app, "upload", true); };
            Equal("sync_timeout", (await new CloudCoordinator(core, shortDeadline).Sync(binding, "download", default)).Reason);
        });
        await Check("failed callback cannot acknowledge cached synchronized state", async () =>
        {
            FakeCore core = new(); core.OnSync = (app, direction) => core.Emit(app, direction, false);
            Equal("sync_failed", (await new CloudCoordinator(core).Sync(binding, "upload", default)).Reason);
        });
        await Check("successful callback requires terminal native state and latest files", async () =>
        {
            FakeCore core = new(); core.OnSync = (app, direction) => { core.Current = new(true, false, "changeslocally", true); core.Emit(app, direction, true); };
            Equal("sync_not_confirmed", (await new CloudCoordinator(core).Sync(binding, "upload", default)).Reason);
        });
        await Check("account change between call and terminal callback invalidates acknowledgement", async () =>
        {
            FakeCore core = new(); core.OnSync = (app, direction) => { core.Invalid = "account_mismatch"; core.Emit(app, direction, true); };
            Equal("account_mismatch", (await new CloudCoordinator(core).Sync(binding, "upload", default)).Reason);
        });
        await Check("invalid mapping and existing sync never trigger a second operation", async () =>
        {
            FakeCore core = new() { Invalid = "content_mapping_unverified" }; CloudCoordinator cloud = new(core);
            Equal("unavailable", cloud.Status(binding).State);
            Equal("content_mapping_unverified", (await cloud.Sync(binding, "download", default)).Reason);
            core.Invalid = null; core.Current = new(true, true, "inprogress", false);
            Equal("syncing", (await cloud.Sync(binding, "download", default)).State);
            Equal(0, core.Calls);
        });
        await Check("conflict is preserved and destructive resolution is unavailable", async () =>
        {
            FakeCore core = new() { Current = new(true, false, "conflictingchanges", false) }; CloudCoordinator cloud = new(core);
            Equal("conflict", (await cloud.Sync(binding, "download", default)).State);
            Equal("conflict_preservation_unavailable", (await cloud.Resolve(binding, "remote", default)).Reason);
            Equal("conflict_preservation_unavailable", (await cloud.Resolve(binding, "local", default)).Reason);
            Equal(0, core.Calls);
        });
        await Check("cancellation removes subscription and records uncertain outcome", async () =>
        {
            FakeCore core = new(); using CancellationTokenSource cancel = new();
            core.OnSync = (_, _) => cancel.Cancel();
            Equal("sync_cancelled", (await new CloudCoordinator(core).Sync(binding, "upload", cancel.Token)).Reason);
            Equal(0, core.Subscriptions);
        });
        await Check("already-cancelled request does not enter native sync", async () =>
        {
            FakeCore core = new(); using CancellationTokenSource cancel = new(); cancel.Cancel();
            Equal("sync_cancelled", (await new CloudCoordinator(core).Sync(binding, "upload", cancel.Token)).Reason);
            Equal(0, core.Calls); Equal(0, core.Subscriptions);
        });
        await Check("disabled account and unknown state remain distinct", async () =>
        {
            FakeCore core = new() { Current = new(false, false, "unknown", false) }; CloudCoordinator cloud = new(core);
            Equal("disabled", (await cloud.Sync(binding, "download", default)).State);
            core.Current = new(true, false, "unknown", false); Equal("unavailable", cloud.Status(binding).State);
            core.Current = new(true, false, "changeslocally", false); Equal("pending_upload", cloud.Status(binding).State);
            Equal(0, core.Calls);
        });
        await Check("rejected native request cannot claim an acknowledgement", async () =>
        {
            FakeCore core = new() { Accepted = false }; core.OnSync = (app, direction) => core.Emit(app, direction, true);
            Equal("sync_rejected", (await new CloudCoordinator(core).Sync(binding, "upload", default)).Reason);
            Equal(0, core.Subscriptions);
        });
        await Check("conflict resolution requires preserved verified versions and real native completion", async () =>
        {
            foreach (string choice in new[] { "local", "remote" })
            {
                FakeConflictCore core = new();
                core.OnResolve = (app, local) => { core.Current = new(true, false, "synchronized", true); core.Emit(app, local ? "upload" : "download", true); };
                Equal("up_to_date", (await new CloudCoordinator(core).Resolve(binding, choice, default)).State);
                Equal(true, core.Preserved); Equal(1, core.Verifications); Equal(1, core.Resolutions); Equal(0, core.Subscriptions);
            }
        });
        await Check("incomplete or changing snapshots never enter the native resolver", async () =>
        {
            FakeConflictCore core = new() { PreservationFailure = "cloud_rules_unavailable" };
            Equal("cloud_rules_unavailable", (await new CloudCoordinator(core).Resolve(binding, "local", default)).Reason);
            Equal(0, core.Resolutions);
            core.PreservationFailure = null; core.Verified = false;
            Equal("conflict_snapshot_changed", (await new CloudCoordinator(core).Resolve(binding, "remote", default)).Reason);
            Equal(0, core.Resolutions);
            core.Verified = true; core.OnPreserve = () => core.Invalid = "account_mismatch";
            Equal("account_mismatch", (await new CloudCoordinator(core).Resolve(binding, "remote", default)).Reason);
            Equal(0, core.Resolutions);
        });
        await Check("unconfirmed native resolution keeps recovery copies and blocks ambiguous retry", async () =>
        {
            FakeConflictCore core = new(); CloudCoordinator cloud = new(core, shortDeadline);
            core.OnResolve = (app, _) => core.Emit(app + 1, "download", true);
            Equal("sync_timeout", (await cloud.Resolve(binding, "remote", default)).Reason);
            Equal("sync_outcome_unknown", (await cloud.Resolve(binding, "remote", default)).Reason);
            Equal(1, core.Resolutions); Equal(true, core.Preserved); Equal(0, core.Subscriptions);
        });
        await Check("resolver rejection cannot report cached success", async () =>
        {
            FakeConflictCore core = new() { ResolutionAccepted = false };
            core.OnResolve = (app, _) => { core.Current = new(true, false, "synchronized", true); core.Emit(app, "download", true); };
            Equal("conflict_resolution_rejected", (await new CloudCoordinator(core).Resolve(binding, "remote", default)).Reason);
        });
        await Check("unknown divergent baseline blocks cached synchronized downloads and uploads", async () =>
        {
            foreach(string direction in new[]{"download","upload"}) {
                FakeBaselineCore core=new(); CloudCoordinator cloud=new(core);
                Equal("conflict",(await cloud.Sync(binding,direction,default)).State);
                Equal("conflict",cloud.Status(binding).State); Equal(0,core.Calls); Equal(1,core.Captures);
            }
        });
        await Check("empty first download earns baseline only with callback and terminal state", async () =>
        {
            FakeBaselineCore core=new(){LocalEmpty=true};
            core.OnSync=(app,direction)=>{core.Version="v2";core.Emit(app,direction,true);};
            CloudCoordinator cloud=new(core); Equal("up_to_date",(await cloud.Sync(binding,"download",default)).State);
            Equal(1,core.Captures); core.LocalEmpty=false;
            Equal("up_to_date",(await cloud.Sync(binding,"upload",default)).State);Equal(1,core.Captures);Equal(2,core.Calls);
            core.Version="v3";
            Equal("conflict",(await cloud.Sync(binding,"upload",default)).State);Equal(2,core.Captures);Equal(2,core.Calls);
        });
        await Check("synthetic cached-state conflict resolves only by explicit acknowledged direction", async () =>
        {
            foreach(string choice in new[]{"local","remote"}) {
                FakeBaselineCore core=new();CloudCoordinator cloud=new(core);
                Equal("conflict",(await cloud.Sync(binding,"download",default)).State);
                core.OnSync=(app,direction)=>{Equal(choice=="local"?"upload":"download",direction);core.Emit(app,direction,true);};
                Equal("up_to_date",(await cloud.Resolve(binding,choice,default)).State);
                Equal(1,core.Calls);Equal(0,core.Resolutions);Equal(0,core.Subscriptions);
            }
        });
        await Check("stale archived choice refreshes both versions without mutation", async () =>
        {
            foreach(bool localChanged in new[]{false,true}) {
                FakeBaselineCore core=new();CloudCoordinator cloud=new(core);
                Equal("conflict",(await cloud.Sync(binding,"download",default)).State);
                if(localChanged)core.Verified=false;else core.Version="v2";
                Equal("conflict_changed",(await cloud.Resolve(binding,"remote",default)).Reason);
                Equal(2,core.Captures);Equal(0,core.Calls);Equal(0,core.Resolutions);
            }
        });
        await Check("equivalent first versions permit a verified upload", async () =>
        {
            FakeBaselineCore core=new(){Equivalent=true};core.OnSync=(app,direction)=>core.Emit(app,direction,true);
            Equal("up_to_date",(await new CloudCoordinator(core).Sync(binding,"upload",default)).State);
            Equal(1,core.Captures);Equal(1,core.Calls);
        });
        await Check("an upload reply lists the local side it left, with the new version only when acknowledged", async () =>
        {
            FakeBaselineCore core=new(){Equivalent=true};core.OnSync=(app,direction)=>{core.Version="v2";core.Emit(app,direction,true);};
            CloudCoordinator cloud=new(core);
            Equal("up_to_date",(await cloud.Sync(binding,"upload",default)).State);
            Equal(1,cloud.UploadListing!.Files.Count);Equal("save",cloud.UploadListing.Files[0].Name);
            Equal("v2",cloud.UploadListing.RemoteVersion);
            // A download, and a status in between, carry no listing.
            Equal("up_to_date",(await cloud.Sync(binding,"download",default)).State);
            Equal(true,cloud.UploadListing==null);Equal(1,core.LocalLists);
            // A refused upload still lists what is here, without a version.
            core.OnSync=(app,direction)=>core.Emit(app,direction,false);
            Equal("sync_failed",(await cloud.Sync(binding,"upload",default)).Reason);
            Equal(1,cloud.UploadListing!.Files.Count);Equal(true,cloud.UploadListing.RemoteVersion==null);
            // No listing while a game may still write, from a listing that failed, or from a core without one.
            core=new(){Invalid="game_running"};cloud=new(core,shortDeadline);
            Equal("game_running",(await cloud.Sync(binding,"upload",default)).Reason);
            Equal(true,cloud.UploadListing==null);Equal(0,core.LocalLists);
            core=new(){Equivalent=true,LocalListFails=true};core.OnSync=(app,direction)=>core.Emit(app,direction,true);cloud=new(core);
            Equal("up_to_date",(await cloud.Sync(binding,"upload",default)).State);
            Equal(true,cloud.UploadListing==null);Equal(1,core.LocalLists);
            FakeCore plain=new();plain.OnSync=(app,direction)=>plain.Emit(app,direction,true);cloud=new(plain);
            Equal("up_to_date",(await cloud.Sync(binding,"upload",default)).State);
            Equal(true,cloud.UploadListing==null);
            // The owner's "use this host" is an upload too; "use Cloud" is not.
            foreach(bool local in new[]{true,false}) {
                core=new();core.OnSync=(app,d)=>core.Emit(app,d,true);cloud=new(core);
                Equal("conflict",(await cloud.Sync(binding,"upload",default)).State);
                Equal("up_to_date",(await cloud.Resolve(binding,local?"local":"remote",default)).State);
                Equal(local,cloud.UploadListing!=null);
            }
        });
        await Check("compare lists both sides without transfers or archives", async () =>
        {
            FakeBaselineCore core=new();CloudCoordinator cloud=new(core);
            CloudComparison compared=await cloud.Compare(binding,default);
            Equal("v1",compared.RemoteVersion);Equal(0,core.Calls);Equal(0,core.Captures);
            Equal(1,compared.Local.Count);Equal(1,compared.Remote.Count);
        });
        await Check("a compared one-sided change transfers only while both sides still match", async () =>
        {
            foreach(string direction in new[]{"download","upload"}) {
                FakeBaselineCore core=new();core.OnSync=(app,d)=>core.Emit(app,d,true);CloudCoordinator cloud=new(core);
                Equal("conflict",(await cloud.Sync(binding,direction,default)).State);
                core=new();core.OnSync=(app,d)=>core.Emit(app,d,true);cloud=new(core);
                await cloud.Compare(binding,default);
                Equal("up_to_date",(await cloud.Sync(binding,direction,default,compared:true)).State);
                Equal(1,core.Captures);Equal(1,core.Calls);
                core=new();core.OnSync=(app,d)=>core.Emit(app,d,true);cloud=new(core);
                await cloud.Compare(binding,default);core.LocalText="changed after compare";
                Equal("conflict",(await cloud.Sync(binding,direction,default,compared:true)).State);Equal(0,core.Calls);
            }
        });
        await Check("equal compared sides reach Steam's launch sync without a copy, unless one moved", async () =>
        {
            FakeBaselineCore Same() { FakeBaselineCore made=new(){RemoteText="local"};made.OnSync=(app,d)=>made.Emit(app,d,true);return made; }
            FakeBaselineCore core=Same();CloudCoordinator cloud=new(core);
            await cloud.Compare(binding,default);
            Equal("up_to_date",(await cloud.Sync(binding,"download",default,compared:true)).State);
            Equal(0,core.Captures);Equal(1,core.Calls);
            // The upload after play still knows the version the launch sync proved.
            core.LocalText="played";
            Equal("up_to_date",(await cloud.Sync(binding,"upload",default)).State);Equal(0,core.Captures);
            // Cloud moved, this host's files changed, or nobody compared: both sides are copied first.
            core=Same();cloud=new(core);await cloud.Compare(binding,default);core.Version="v2";core.RemoteText="other";
            Equal("conflict",(await cloud.Sync(binding,"download",default,compared:true)).State);Equal(1,core.Captures);Equal(0,core.Calls);
            core=Same();cloud=new(core);await cloud.Compare(binding,default);core.LocalText="changed after compare";
            Equal("conflict",(await cloud.Sync(binding,"download",default,compared:true)).State);Equal(1,core.Captures);Equal(0,core.Calls);
            core=Same();cloud=new(core);await cloud.Compare(binding,default);
            await cloud.Sync(binding,"download",default);Equal(1,core.Captures);
        });
        await Check("compared sides use Cloud names and lower-case hashes without deletions", () =>
        {
            CloudLocalRule[] rules=[new("auto-0","/saves","*.sav",true,"WinAppDataRoaming","Game")];
            CloudComparison compared=CloudComparison.Build(rules,
                new("local",[new("auto-0/a.sav",3,"ABCDEF0123456789ABCDEF0123456789ABCDEF01")]),
                new("9",[new("%WINAPPDATAROAMING%Game/a.sav",3,"abcdef0123456789abcdef0123456789abcdef01"),new("gone.sav",0,"",true)]));
            Equal("9",compared.RemoteVersion);
            Equal("%winappdataroaming%Game/a.sav",compared.Local.Single().Name);
            Equal(compared.Local.Single(),compared.Remote.Single());
            Equal("abcdef0123456789abcdef0123456789abcdef01",compared.Local.Single().Sha1);
            return Task.CompletedTask;
        });
        await Check("compare reply carries each side's newest save time only when known", () =>
        {
            CloudLocalRule[] rules=[new("auto-0","/saves","*.sav",true)];
            CloudFile[] local=[new("auto-0/a.sav",3,"abcdef0123456789abcdef0123456789abcdef01")],remote=[new("a.sav",3,"abcdef0123456789abcdef0123456789abcdef01")];
            string old=System.Text.Json.JsonSerializer.Serialize(CloudComparison.Build(rules,new("local",local),new("9",remote)).Wire());
            Equal("{\"remoteVersion\":\"9\",\"local\":[{\"name\":\"a.sav\",\"size\":3,\"sha1\":\"abcdef0123456789abcdef0123456789abcdef01\"}],"
                +"\"remote\":[{\"name\":\"a.sav\",\"size\":3,\"sha1\":\"abcdef0123456789abcdef0123456789abcdef01\"}]}",old);
            string timed=System.Text.Json.JsonSerializer.Serialize(CloudComparison.Build(rules,new("local",local,1700000100),new("9",remote,1700000200)).Wire());
            Equal(old[..^1]+",\"localSaved\":1700000100,\"remoteSaved\":1700000200}",timed);
            string half=System.Text.Json.JsonSerializer.Serialize(CloudComparison.Build(rules,new("local",local,1700000100),new("9",remote)).Wire());
            Equal(old[..^1]+",\"localSaved\":1700000100}",half);
            string unlisted=System.Text.Json.JsonSerializer.Serialize((CloudComparison.Build(rules,new("local",local),new("9",remote)) with {LocalUnlisted=true}).Wire());
            Equal(old[..^1]+",\"localUnlisted\":true}",unlisted);
            Equal(null,CloudComparison.Saved(0));Equal(1700000200L,CloudComparison.Saved(1700000200));Equal(null,CloudComparison.Saved(ulong.MaxValue));
            return Task.CompletedTask;
        });
        await Check("failed callback never establishes the independent baseline", async () =>
        {
            FakeBaselineCore core=new(){LocalEmpty=true};core.OnSync=(app,direction)=>core.Emit(app,direction,false);
            CloudCoordinator cloud=new(core);Equal("sync_failed",(await cloud.Sync(binding,"download",default)).Reason);
            core.LocalEmpty=false;Equal("conflict",(await cloud.Sync(binding,"upload",default)).State);
            Equal(2,core.Captures);Equal(1,core.Calls);
        });
        await Check("a different content binding cannot borrow an acknowledged baseline", async () =>
        {
            FakeBaselineCore core=new(){LocalEmpty=true};core.OnSync=(app,direction)=>core.Emit(app,direction,true);
            CloudCoordinator cloud=new(core);Equal("up_to_date",(await cloud.Sync(binding,"download",default)).State);
            core.LocalEmpty=false;
            Equal("conflict",(await cloud.Sync(binding with {ContentPath="/different"},"upload",default)).State);
            Equal(2,core.Captures);Equal(1,core.Calls);
        });
        await Check("SDK-native baseline conflicts retain native resolution and acknowledgement", async () =>
        {
            FakeBaselineCore core=new(){Current=new(true,false,"conflictingchanges",false)};
            core.OnResolve=(app,local)=>{core.Current=new(true,false,"synchronized",true);core.Emit(app,local?"upload":"download",true);};
            Equal("up_to_date",(await new CloudCoordinator(core).Resolve(binding,"local",default)).State);
            Equal(1,core.Resolutions);Equal(0,core.Calls);Equal(1,core.Captures);
        });
        await Check("remote changes during archive verification are recaptured before any mutation", async () =>
        {
            FakeBaselineCore core=new(){Equivalent=true};core.OnCapture=()=>core.Version="v2";
            Equal("conflict_changed",(await new CloudCoordinator(core).Sync(binding,"upload",default)).Reason);
            Equal(2,core.Captures);Equal(0,core.Calls);
        });
        await Check("baseline capture is bounded and does not poison a native request never started", async () =>
        {
            FakeBaselineCore core=new(){StallCapture=true};CloudCoordinator cloud=new(core,shortDeadline);
            Equal("baseline_verification_timeout",(await cloud.Sync(binding,"download",default)).Reason);
            core.StallCapture=false;Equal("conflict",(await cloud.Sync(binding,"download",default)).State);
            Equal(0,core.Calls);
        });
        await Check("version read after acknowledgement cannot bless a changed terminal state", async () =>
        {
            FakeBaselineCore core=new(){LocalEmpty=true};core.OnSync=(app,direction)=>core.Emit(app,direction,true);
            core.OnVersionRead=()=>{if(core.VersionReads==3)core.Current=new(true,false,"changeslocally",true);};
            CloudCoordinator cloud=new(core);Equal("sync_not_confirmed",(await cloud.Sync(binding,"download",default)).Reason);
            core.OnVersionRead=null;core.Current=new(true,false,"synchronized",true);core.LocalEmpty=false;
            Equal("conflict",(await cloud.Sync(binding,"upload",default)).State);Equal(2,core.Captures);Equal(1,core.Calls);
        });
        await Check("trusted remote baseline does not permit overwriting new local files on download", async () =>
        {
            FakeBaselineCore core=new(){LocalEmpty=true};core.OnSync=(app,direction)=>core.Emit(app,direction,true);
            CloudCoordinator cloud=new(core);Equal("up_to_date",(await cloud.Sync(binding,"download",default)).State);
            core.LocalEmpty=false;Equal("conflict",(await cloud.Sync(binding,"download",default)).State);
            Equal(2,core.Captures);Equal(1,core.Calls);
        });
        await Check("cached SDK status without acknowledged baseline is uninitialized", () =>
        {
            FakeBaselineCore core=new();CloudCoordinator cloud=new(core);
            Equal("state_uninitialized",cloud.Status(binding).Reason);Equal(0,core.Calls);Equal(0,core.Captures);
            return Task.CompletedTask;
        });
        await Check("verified non-Cloud capability precedes content registration without transferring files", async () =>
        {
            FakeCapabilityCore core = new() { Invalid = "content_not_registered", Decision = new("disabled", "cloud_unsupported") };
            CloudCoordinator cloud = new(core);
            Equal("disabled", cloud.Status(binding).State);
            Equal("disabled", (await cloud.Sync(binding, "download", default)).State);
            Equal(0, core.Calls);
        });
        await Check("unavailable capability and wrong account never become disabled", () =>
        {
            foreach (string reason in new[] { "cloud_capability_unavailable", "account_mismatch", "app_license_unverified" })
            {
                FakeCapabilityCore core = new() { Decision = new("unavailable", reason) };
                core.Current = new(false, false, "disabled", false);
                Equal("unavailable", new CloudCoordinator(core).Status(binding).State);
            }
            return Task.CompletedTask;
        });
        await Check("Cloud preference disabled remains distinct from unsupported capability", () =>
        {
            FakeCapabilityCore core = new() { Decision = new("disabled", "cloud_preference_disabled") };
            Equal("cloud_preference_disabled", new CloudCoordinator(core).Status(binding).Reason);
            return Task.CompletedTask;
        });
        await Check("postgame upload waits for SDK inactivity without transferring while running", async () =>
        {
            FakeCore core = new() { Invalid = "game_running" };
            core.OnSync = (app, direction) => core.Emit(app, direction, true);
            Task<CloudStatus> pending = new CloudCoordinator(core, TimeSpan.FromSeconds(2)).Sync(binding, "upload", default);
            await Task.Delay(10);
            Equal(0, core.Calls);
            core.Invalid = null;
            Equal("up_to_date", (await pending).State);
            Equal(1, core.Calls);
        });
        await Check("SDK inactivity wait is bounded and cannot poison an unstarted transfer", async () =>
        {
            FakeCore core = new() { Invalid = "game_running" };
            CloudCoordinator cloud = new(core, shortDeadline);
            Equal("game_running", (await cloud.Sync(binding, "upload", default)).Reason);
            Equal(0, core.Calls);
            core.Invalid = null;
            core.OnSync = (app, direction) => core.Emit(app, direction, true);
            Equal("up_to_date", (await cloud.Sync(binding, "upload", default)).State);
        });
        await Check("an escaped Cloud failure keeps its kind and code, never its text", () =>
        {
            TextWriter original = Console.Error;
            StringWriter log = new();
            Console.SetError(log);
            try
            {
                CloudStatus coded = CloudCoordinator.Escaped("cloud.status", new CloudFailure("cloud_path_unverified"));
                Equal("unavailable", coded.State); Equal("cloud_path_unverified", coded.Reason);
                Equal("core_cloud_io", CloudCoordinator.Escaped("cloud.status", new IOException("/home/canary-path")).Reason);
                Equal("core_cloud_unexpected", CloudCoordinator.Escaped("cloud.sync",
                    new AggregateException(new Exception("token canary"))).Reason);
            }
            finally { Console.SetError(original); }
            string text = log.ToString();
            if (text.Contains("canary") || !text.Contains("cloud.status failed: IOException (io)"))
                throw new Exception("Escaped failures must log their type, never their message: " + text);
            return Task.CompletedTask;
        });
        await Check("a tool-less Proton plan registers a private compatibility tool with no program", () =>
        {
            string root = Path.Combine(Path.GetTempPath(), "mygs-compat-" + Guid.NewGuid().ToString("N"));
            Directory.CreateDirectory(root, UnixFileMode.UserRead | UnixFileMode.UserWrite | UnixFileMode.UserExecute);
            try
            {
                CompatPlaceholder.Register(root);
                CompatPlaceholder.Register(root);
                string tool = Path.Combine(root, "compatibilitytools.d", CompatPlaceholder.Name);
                Equal(UnixFileMode.UserRead | UnixFileMode.UserWrite | UnixFileMode.UserExecute, File.GetUnixFileMode(tool));
                string[] files = Directory.GetFileSystemEntries(tool).Select(Path.GetFileName).Order().ToArray()!;
                Equal("compatibilitytool.vdf,toolmanifest.vdf", string.Join(",", files));
                foreach (string file in files)
                    Equal(UnixFileMode.UserRead | UnixFileMode.UserWrite, File.GetUnixFileMode(Path.Combine(tool, file)));
                string registration = File.ReadAllText(Path.Combine(tool, "compatibilitytool.vdf"));
                string manifest = File.ReadAllText(Path.Combine(tool, "toolmanifest.vdf"));
                if (!registration.Contains($"\"{CompatPlaceholder.Name}\"") || !registration.Contains("\"install_path\" \".\"")
                    || !registration.Contains("\"from_oslist\" \"windows\"") || manifest.Contains("require_tool_appid")
                    || File.Exists(Path.Combine(tool, "proton")))
                    throw new Exception("The placeholder must register by name, need no Steam app and hold no program");
                File.WriteAllText(Path.Combine(tool, "toolmanifest.vdf"), "changed");
                CompatPlaceholder.Register(root);
                Equal(manifest, File.ReadAllText(Path.Combine(tool, "toolmanifest.vdf")));
                Directory.Delete(Path.Combine(root, "compatibilitytools.d"), recursive: true);
                Directory.CreateDirectory(Path.Combine(root, "elsewhere"));
                Directory.CreateSymbolicLink(Path.Combine(root, "compatibilitytools.d"), Path.Combine(root, "elsewhere"));
                try { CompatPlaceholder.Register(root); throw new Exception("A linked tools directory must be refused"); }
                catch (CloudFailure) { }
                Equal(0, Directory.GetFileSystemEntries(Path.Combine(root, "elsewhere")).Length);
            }
            finally { Directory.Delete(root, recursive: true); }
            return Task.CompletedTask;
        });
        await Check("the core's own check lines reach its stderr file beside Steam's output", () =>
        {
            string log = Path.Combine(Path.GetTempPath(), "mygs-stderr-" + Guid.NewGuid().ToString("N"));
            TextWriter previous = Console.Error;
            try
            {
                File.WriteAllText(log, "native spew\n");
                // Opened as the core opens its stderr file: O_WRONLY | O_APPEND | O_NOFOLLOW.
                int descriptor = OpenAppend(log, 0x1 | 0x400 | 0x20000);
                using Microsoft.Win32.SafeHandles.SafeFileHandle handle = new(descriptor, ownsHandle: true);
                Console.SetError(ProtocolSafety.DiagnosticWriter(descriptor));
                CloudBinding binding = new(620, "76561198000000000", "/content", "/home", "proton", "/prefix");
                try
                {
                    CloudMapping.VerifyCorePaths(binding, [new("Game", "/prefix/drive_c", "*", true, "WinAppDataLocal", "Game")], (_, _) => null);
                    throw new Exception("An unresolved root must be refused");
                }
                catch (CloudFailure failure) { Equal("prefix_mapping_unverified", failure.Reason); }
                // Every prefix_mapping_unverified refusal writes one line tagged with its app.
                try { CloudMapping.NativeRules(binding with { Platform = "linux_native" }, "/core", [], []); throw new Exception("A platform mismatch must be refused"); }
                catch (CloudFailure failure) { Equal("prefix_mapping_unverified", failure.Reason); }
                Equal("native spew\ncloud mapping of app 620 refused: root WinAppDataLocal unresolved\n"
                    + "cloud mapping of app 620 refused: platform_mismatch\n", File.ReadAllText(log));
            }
            finally { Console.SetError(previous); File.Delete(log); }
            return Task.CompletedTask;
        });
        await Check("a root still switching platform is waited for, briefly, and never accepted unproven", () =>
        {
            string root = Path.Combine(Path.GetTempPath(), "mygs-settle-" + Guid.NewGuid().ToString("N"));
            Directory.CreateDirectory(root);
            TextWriter previous = Console.Error;
            StringWriter lines = new();
            try
            {
                Console.SetError(lines);
                CloudBinding binding = new(2001120, "76561198000000000", "/content", "/home", "proton", root);
                CloudLocalRule[] rules = [new("Game", root, "*", true, "WinAppDataLocal", "Game")];
                int calls = 0, waits = 0;
                // Steam answers the Linux view first, then the prefix once the switch is done.
                CloudMapping.VerifyCorePaths(binding, rules, (_, _) => ++calls < 3 ? (calls == 1 ? null : "/elsewhere") : root,
                    settleAttempts: 20, wait: () => waits++);
                Equal(3, calls); Equal(2, waits); Equal("", lines.ToString());
                // Bounded: a root that never arrives is refused once, after the last attempt.
                calls = 0; waits = 0;
                try { CloudMapping.VerifyCorePaths(binding, rules, (_, _) => { calls++; return null; }, settleAttempts: 4, wait: () => waits++); throw new Exception("never proven"); }
                catch (CloudFailure failure) { Equal("prefix_mapping_unverified", failure.Reason); }
                Equal(5, calls); Equal(4, waits);
                Equal("cloud mapping of app 2001120 refused: root WinAppDataLocal unresolved\n", lines.ToString());
                // A linked root is no platform switch: refused at once, no waiting.
                Directory.CreateSymbolicLink(root + "-link", root);
                calls = 0; waits = 0;
                try { CloudMapping.VerifyCorePaths(binding, rules, (_, _) => { calls++; return root + "-link"; }, settleAttempts: 4, wait: () => waits++); throw new Exception("linked"); }
                catch (CloudFailure) { }
                Equal(1, calls); Equal(0, waits);
            }
            finally { Console.SetError(previous); File.Delete(root + "-link"); Directory.Delete(root); }
            return Task.CompletedTask;
        });
        passed += await ArchiveTests.Run();
        passed += AttachmentTests.Run();
        passed += ReferenceTests.Run();
        passed += StartupBaselineTests.Run();
        passed += await CloudDownloadDecoderTests.Run();
        passed += await CloudDownloadTransportTests.Run();
        passed += CloudCallbackDiagnosticsTests.Run();
        passed += CloudCompletionCallbackTests.Run();
        passed += SteamClientProbeTests.Run();
        Console.WriteLine($"{passed} cloud boundary tests passed.");
    }

    private sealed class FakeCapabilityCore : FakeCore, ICloudCapabilityCore
    {
        public CloudStatus? Decision;
        public CloudStatus? Capability(CloudBinding _) => Decision;
    }

    private class FakeCore : ICloudCore
    {
        public string? Invalid;
        public bool Accepted = true, EmitDuringSubscribe;
        public CloudSnapshot Current = new(true, false, "synchronized", true);
        public int Calls, Subscriptions;
        public Action<uint, string>? OnSync;
        private event Action<CloudCompletion>? Completed;
        public string? ValidateBinding(CloudBinding _) => Invalid;
        public CloudSnapshot Snapshot(uint _) => Current;
        public bool Synchronize(uint app, string direction) { Calls++; if (Subscriptions != 1) throw new Exception("Missing listener"); OnSync?.Invoke(app, direction); return Accepted; }
        public void Emit(uint app, string direction, bool success) => Completed?.Invoke(new(app, direction, success));
        public IDisposable Subscribe(Action<CloudCompletion> callback) { Completed += callback; Subscriptions++; if (EmitDuringSubscribe) Emit(binding.AppId, "download", true); return new Cleanup(() => { Completed -= callback; Subscriptions--; }); }
        private sealed class Cleanup(Action remove) : IDisposable { public void Dispose() => remove(); }
    }

    private sealed class FakeBaselineCore : FakeCore, ICloudBaselineCore
    {
        public string Version="v1";
        public bool Equivalent,LocalEmpty,Verified=true,StallCapture;
        public int Captures,Verifications,Resolutions,VersionReads;
        public Action? OnCapture,OnVersionRead;
        public Action<uint,bool>? OnResolve;
        public Task<string> RemoteVersion(CloudBinding _,CancellationToken token){VersionReads++;OnVersionRead?.Invoke();return Task.FromResult(Version);}
        public async Task<CloudBaselineCapture> CaptureBaseline(CloudBinding _,CancellationToken token)
        {
            Captures++;if(StallCapture)await Task.Delay(Timeout.Infinite,token);
            CloudBaselineCapture captured=new(new Proof(this),Version,Equivalent,LocalEmpty);
            OnCapture?.Invoke();return captured;
        }
        public Task<ICloudPreservedConflict> PreserveConflict(CloudBinding _,CancellationToken token)=>Task.FromResult<ICloudPreservedConflict>(new Proof(this));
        public bool ResolveConflict(uint app,bool local){Resolutions++;OnResolve?.Invoke(app,local);return true;}
        public string LocalText="local";
        public CloudFileSet LocalSet=>new("local",[new("auto-0/save",LocalText.Length,Convert.ToHexString(System.Security.Cryptography.SHA1.HashData(System.Text.Encoding.UTF8.GetBytes(LocalText))))]);
        public string? RemoteText;
        public CloudFileSet RemoteSet=>new(Version,[RemoteText==null?new("save",6,"0000000000000000000000000000000000000006")
            :new("save",RemoteText.Length,Convert.ToHexString(System.Security.Cryptography.SHA1.HashData(System.Text.Encoding.UTF8.GetBytes(RemoteText))))]);
        public Task<CloudComparison> Compare(CloudBinding _,CancellationToken token)
            =>Task.FromResult(CloudComparison.Build([new("auto-0","/saves","*",true)],LocalSet,RemoteSet));
        public int LocalLists;public bool LocalListFails;
        public async Task<IReadOnlyList<ComparedFile>> LocalFiles(CloudBinding binding,CancellationToken token)
        {
            LocalLists++;if(LocalListFails)throw new CloudFailure("cloud_rule_unverified");
            return (await Compare(binding,token)).Local;
        }
        private sealed class Proof(FakeBaselineCore core):ICloudPreservedConflict
        {
            public Task<bool> Verify(CancellationToken token){core.Verifications++;return Task.FromResult(core.Verified);}
            public CloudFileSet? LocalFiles=>core.LocalSet;
            public CloudFileSet? RemoteFiles=>core.RemoteSet;
            public void Dispose(){}
        }
    }

    private sealed class FakeConflictCore : FakeCore, ICloudConflictCore
    {
        public FakeConflictCore() { Current = new(true, false, "conflictingchanges", false); }
        public bool Preserved, Verified = true, ResolutionAccepted = true;
        public int Verifications, Resolutions;
        public string? PreservationFailure;
        public Action? OnPreserve;
        public Action<uint, bool>? OnResolve;
        public Task<ICloudPreservedConflict> PreserveConflict(CloudBinding _, CancellationToken token)
        {
            if (PreservationFailure != null) throw new CloudFailure(PreservationFailure);
            OnPreserve?.Invoke(); Preserved = true; return Task.FromResult<ICloudPreservedConflict>(new Proof(this));
        }
        public bool ResolveConflict(uint app, bool local)
        {
            if (!Preserved || Verifications == 0 || Subscriptions != 1) throw new Exception("Unpreserved resolver entry");
            Resolutions++; OnResolve?.Invoke(app, local); return ResolutionAccepted;
        }
        private sealed class Proof(FakeConflictCore core) : ICloudPreservedConflict
        {
            public Task<bool> Verify(CancellationToken token) { core.Verifications++; return Task.FromResult(core.Verified); }
            public void Dispose() { }
        }
    }
    [System.Runtime.InteropServices.DllImport("libc", EntryPoint = "open", SetLastError = true)]
    private static extern int OpenAppend(string path, int flags);
}
