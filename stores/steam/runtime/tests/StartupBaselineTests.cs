using System.Security.Cryptography;
using System.Text.Json;
using System.Text.Json.Nodes;

internal static class StartupBaselineTests
{
    public static int Run()
    {
        int passed = 0;
        void Check(string name, Action test) { test(); Console.WriteLine("PASS " + name); passed++; }
        void Refused(Action test)
        {
            try { test(); } catch (CloudFailure failure) when (failure.Reason == "cloud_setup_unavailable") { return; }
            throw new Exception("Expected startup baseline refusal before native startup");
        }
        Check("unchanged preserved baseline permits startup", () => { using Fixture f = new(); f.Verify(); });
        Check("differing remote side permits startup; the host decides it after sign-in", () => {
            using Fixture f = new(remoteSha1: "0000000000000000000000000000000000000001"); f.Verify();
        });
        Check("same-length local modification during helper drain refuses startup", () => {
            using Fixture f = new(); File.WriteAllText(f.Save, "changed!"); Refused(f.Verify);
        });
        Check("new matching local progress during cooldown refuses startup", () => {
            using Fixture f = new(); File.WriteAllText(Path.Combine(f.Saves, "new.sav"), "new"); Refused(f.Verify);
        });
        Check("the refusal names its check on stderr as one fixed word", () => {
            using Fixture f = new(); File.WriteAllText(Path.Combine(f.Saves, "new.sav"), "new");
            TextWriter previous = Console.Error; using StringWriter captured = new(); Console.SetError(captured);
            try { Refused(f.Verify); Refused(() => StartupBaseline.Verify(f.Manifest, f.Digest, f.Binding, "8")); }
            finally { Console.SetError(previous); }
            if (captured.ToString() != "startup baseline check failed: local_changed\nstartup baseline check failed: remote_version\n")
                throw new Exception("Unexpected startup baseline reason: " + captured);
        });
        Check("deleted local progress refuses startup", () => {
            using Fixture f = new(); File.Delete(f.Save); Refused(f.Verify);
        });
        Check("new unmatched asset does not change declared save snapshot", () => {
            using Fixture f = new(); File.WriteAllText(Path.Combine(f.Saves, "asset.bin"), "asset"); f.Verify();
        });
        Check("linked local file refuses startup", () => {
            using Fixture f = new(); File.Delete(f.Save); File.CreateSymbolicLink(f.Save, Path.Combine(f.Saves, "elsewhere")); Refused(f.Verify);
        });
        Check("tampered manifest digest refuses startup", () => {
            using Fixture f = new(); File.AppendAllText(f.Manifest, " "); Refused(f.Verify);
        });
        Check("different account cannot reuse baseline", () => {
            using Fixture f = new(); Refused(() => StartupBaseline.Verify(f.Manifest, f.Digest, f.Binding with { SteamId = "76561198000000001" }, "7"));
        });
        Check("different prefix cannot reuse baseline", () => {
            using Fixture f = new(); Refused(() => StartupBaseline.Verify(f.Manifest, f.Digest, f.Binding with { CompatDataPath = f.Root }, "7"));
        });
        Check("remote version must match preserved decision", () => {
            using Fixture f = new(); Refused(() => StartupBaseline.Verify(f.Manifest, f.Digest, f.Binding, "8"));
        });
        Check("missing enumeration rules cannot prove no new local progress", () => {
            using Fixture f = new(); JsonObject manifest = JsonNode.Parse(File.ReadAllText(f.Manifest))!.AsObject(); manifest.Remove("localRules");
            File.WriteAllText(f.Manifest, manifest.ToJsonString()); f.RefreshDigest(); Refused(f.Verify);
        });
        Check("a host-built manifest from the Cloud record permits startup", () => {
            // The shape `cloud::recorded_startup` writes: no archive blobs, lowercase hashes,
            // the remote side as the record lists it in Cloud names.
            using Fixture f = new(); JsonObject manifest = JsonNode.Parse(File.ReadAllText(f.Manifest))!.AsObject();
            foreach (JsonNode? file in manifest["files"]!.AsArray())
            {
                file!.AsObject().Remove("Blob");
                file["Sha1"] = file["Sha1"]!.GetValue<string>().ToLowerInvariant();
            }
            manifest["files"]![1]!["Name"] = "%gameinstall%saves/progress.sav";
            File.WriteAllText(f.Manifest, manifest.ToJsonString()); f.RefreshDigest(); f.Verify();
            File.WriteAllText(f.Save, "changed!"); Refused(f.Verify);
        });
        Console.WriteLine($"{passed} startup baseline tests passed");
        return passed;
    }
    private sealed class Fixture : IDisposable
    {
        public string Root { get; } = Path.Combine(Path.GetTempPath(), "mygs-startup-baseline-" + Guid.NewGuid().ToString("N"));
        public string Saves => Path.Combine(Root, "content/saves");
        public string Save => Path.Combine(Saves, "progress.sav");
        public string Manifest => Path.Combine(Root, "manifest.json");
        public string Digest { get; private set; } = "";
        public CloudBinding Binding { get; }
        public Fixture(string? remoteSha1 = null)
        {
            if (!OperatingSystem.IsLinux()) throw new Exception("Linux fixture required");
            Directory.CreateDirectory(Saves); Directory.CreateDirectory(Path.Combine(Root, "home"));
            Binding = new(123, "76561198000000000", Path.Combine(Root, "content"), Path.Combine(Root, "home"), "linux_native", null);
            File.WriteAllText(Save, "original");
            CloudLocalRule[] rules = [new("auto-0", Saves, "*.sav", true, "GameInstall", "saves")];
            CloudFile file = new LocalCloudReader(rules).List(default).GetAwaiter().GetResult().Files.Single();
            File.WriteAllText(Manifest, JsonSerializer.Serialize(new {
                format = 1, appId = Binding.AppId, steamId = Binding.SteamId, backend = Binding.Backend,
                platform = Binding.Platform, home = Binding.Home, contentPath = Binding.ContentPath,
                compatDataPath = Binding.CompatDataPath, localRoots = new Dictionary<string, string> { ["auto-0"] = Saves },
                localRules = rules, localVersion = "local", remoteVersion = "7",
                files = new[] {
                    new { Side = "local", file.Name, file.Size, file.Sha1, file.Deleted, Blob = "00000.save" },
                    new { Side = "remote", Name = "%GameInstall%saves/progress.sav", file.Size, Sha1 = remoteSha1 ?? file.Sha1, file.Deleted, Blob = "00001.save" }
                }
            }));
            File.SetUnixFileMode(Manifest, UnixFileMode.UserRead | UnixFileMode.UserWrite); RefreshDigest();
        }
        public void RefreshDigest() => Digest = Convert.ToHexString(SHA256.HashData(File.ReadAllBytes(Manifest)));
        public void Verify() => StartupBaseline.Verify(Manifest, Digest, Binding, "7");
        public void Dispose() => Directory.Delete(Root, recursive: true);
    }
}
