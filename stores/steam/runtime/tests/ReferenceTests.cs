using System.Diagnostics;
using System.Reflection;
using System.Text.Json;

internal static class ReferenceTests
{
    // For the host's Rust tests: the core's own checks, run inside the sandbox the host builds.
    // "session" loads and verifies the plan as `--reference-plan` does (identities, mounts,
    // writability), then proves Steam's view of each save root (its target) is the folder the
    // rules name (its source), as VerifyCorePaths does; "baseline" has no plan, as the baseline
    // core has none. Both then list the rules' roots as the archive and the startup baseline
    // do, and print that list as JSON, so the host can compare the two starts.
    public static async Task VerifyPlanChild(string mode, string path, string root, string home, string savesJson)
    {
        var saves = JsonSerializer.Deserialize<List<NativeReferenceSaveRoot>>(savesJson,
            new JsonSerializerOptions { PropertyNamingPolicy = JsonNamingPolicy.CamelCase })!;
        List<CloudLocalRule> rules = saves.Select((save, i) =>
            new CloudLocalRule("auto-" + i, save.Source, "*", true, "WinMyDocuments", "save-" + i)).ToList();
        if (mode == "session")
        {
            NativeReferencePlan plan = NativeReferencePlan.Load(path, root, home);
            CloudMapping.VerifyCorePaths(new(plan.AppId, plan.SteamId, plan.ContentPath, plan.Home, "proton", plan.CompatDataPath),
                rules, (_, relative) => saves[int.Parse(relative["save-".Length..])].Target);
        }
        else if (mode != "baseline") throw new ArgumentException("mode");
        CloudFileSet listed = await new LocalCloudReader(rules).List(CancellationToken.None);
        Console.WriteLine(JsonSerializer.Serialize(listed.Files.Select(file => new { file.Name, file.Size, file.Sha1 })));
    }
    public static void VerifyChild(string path, string root, string home)
    {
        NativeReferencePlan plan = NativeReferencePlan.Load(path, root, home);
        foreach (string asset in new[] { Path.Combine(plan.ContentPath, "game.asset"), Path.Combine(plan.CoreContentPath, "game.asset") })
        {
            bool refused = false;
            try { File.WriteAllText(asset, "unauthorized mutation"); } catch (IOException) { refused = true; }
            if (!refused) throw new Exception("Original content was writable");
        }
        CloudMapping.VerifyCorePaths(new(123, plan.SteamId, plan.ContentPath, plan.Home, "linux_native", null),
            [new("auto", Path.Combine(plan.ContentPath, "save"), "*.sav", false, "GameInstall", "save")],
            (_, _) => Path.Combine(plan.CoreContentPath, "save"));
        File.WriteAllText(Path.Combine(plan.CoreContentPath, "save", "progress.sav"), "new disposable progress");
        string prefix = Path.Combine(plan.Home, "fixture-prefix");
        string alias = Path.Combine(prefix, "pfx/drive_c/users/steamuser/Application Data");
        string canonical = Path.Combine(prefix, "pfx/drive_c/users/steamuser/AppData/Roaming/Cuphead");
        if (CloudPaths.NormalizeProtonSelfAlias(Path.Combine(alias, "Cuphead"), prefix) != canonical)
            throw new Exception("Known Proton legacy alias did not match the protected target");
        bool aliasReadOnly = false;
        try { File.Delete(alias); } catch (IOException) { aliasReadOnly = true; }
        if (!aliasReadOnly) throw new Exception("Known Proton alias was writable inside the core view");
        Console.WriteLine("protected_reference_verified");
    }

    public static int Run()
    {
        if (!OperatingSystem.IsLinux() || !File.Exists("/usr/bin/bwrap"))
            throw new Exception("Protected reference tests require Linux bubblewrap");
        string temp = Path.Combine(Path.GetTempPath(), "mygs-reference-tests-" + Guid.NewGuid().ToString("N"));
        string root = Path.Combine(temp, "runtime"), home = Path.Combine(temp, "home"), source = Path.Combine(home, "library/steamapps/common/Game");
        string core = Path.Combine(root, "steamapps/common/Game");
        string fingerprint = new('a', 64), stage = Path.Combine(root, ".mygs-references", fingerprint);
        string index = Path.Combine(stage, "steamapps");
        foreach (string directory in new[] { root, home, Path.Combine(home, ".steam"), Path.Combine(source, "save"),
            Path.Combine(source, "other"), Path.Combine(index, "common/Game"), Path.Combine(index, "compatdata/123"),
            Path.GetDirectoryName(core)! })
            Directory.CreateDirectory(directory, UnixFileMode.UserRead | UnixFileMode.UserWrite | UnixFileMode.UserExecute);
        Directory.CreateSymbolicLink(core, source);
        string prefixUser = Path.Combine(home, "fixture-prefix/pfx/drive_c/users/steamuser");
        Directory.CreateDirectory(Path.Combine(prefixUser, "AppData/Roaming/Cuphead"));
        Directory.CreateSymbolicLink(Path.Combine(prefixUser, "Application Data"), "./AppData/Roaming");
        File.WriteAllText(Path.Combine(source, "game.asset"), "original assets");
        File.WriteAllText(Path.Combine(source, "save/progress.sav"), "original disposable progress");
        NativeReferencePlan plan = new(123, "76561198000000000", home, root, source, null, core, null,
            [new(Path.Combine(source, "save"), Path.Combine(core, "save"))], fingerprint,
            new[] { root, home, source, Path.Combine(source, "save") }.Select(path => {
                CloudDirectoryIdentity identity = CloudPaths.DirectoryIdentity(path);
                return new NativeReferenceIdentity(path, identity.Device, identity.Inode);
            }).ToArray());
        string path = Path.Combine(stage, "plan.json");
        File.WriteAllText(path, JsonSerializer.Serialize(plan, new JsonSerializerOptions { PropertyNamingPolicy = JsonNamingPolicy.CamelCase }));
        File.SetUnixFileMode(path, UnixFileMode.UserRead | UnixFileMode.UserWrite);
        try
        {
            void Check(string label, bool sourceProtected, bool extraWritable, bool expected, bool ancestorWritable = false,
                string[]? extra = null)
            {
                ProcessStartInfo start = new("/usr/bin/bwrap") { RedirectStandardOutput = true, RedirectStandardError = true };
                void Add(params string[] args) { foreach (string arg in args) start.ArgumentList.Add(arg); }
                Add("--ro-bind", "/", "/", "--dev-bind", "/dev", "/dev", "--bind", "/tmp", "/tmp", "--bind", root, root,
                    "--ro-bind", home, home, "--bind", Path.Combine(home, ".steam"), Path.Combine(home, ".steam"),
                    "--bind", index, Path.Combine(root, "steamapps"));
                if (sourceProtected) Add("--ro-bind", source, source);
                else Add("--bind", source, source);
                Add("--ro-bind", source, core, "--bind", Path.Combine(source, "save"), Path.Combine(source, "save"),
                    "--bind", Path.Combine(source, "save"), Path.Combine(core, "save"));
                if (extraWritable) Add("--bind", Path.Combine(source, "other"), Path.Combine(core, "other"));
                if (ancestorWritable) Add("--bind", Path.Combine(home, "library"), Path.Combine(home, "library"));
                if (extra != null) Add(extra);
                Add("--", Environment.ProcessPath!);
                if (Path.GetFileName(Environment.ProcessPath) == "dotnet") Add(Assembly.GetExecutingAssembly().Location);
                Add("--verify-reference", path, root, home);
                using Process child = Process.Start(start)!;
                Task<string> output = child.StandardOutput.ReadToEndAsync(), error = child.StandardError.ReadToEndAsync();
                if (!child.WaitForExit(10_000)) { child.Kill(entireProcessTree: true); throw new Exception("Disposable reference test timed out"); }
                if ((child.ExitCode == 0) != expected) throw new Exception(label + ": " + output.Result + error.Result);
                if (expected && !output.Result.Contains("protected_reference_verified")) throw new Exception(label);
                Console.WriteLine("PASS " + label);
            }
            Check("native protected view proves mount identities and confines writes", true, false, true);
            if (File.ReadAllText(Path.Combine(source, "game.asset")) != "original assets"
                || File.ReadAllText(Path.Combine(source, "save/progress.sav")) != "new disposable progress"
                || Directory.ResolveLinkTarget(core, true)?.FullName != source) throw new Exception("Outside aliases or content changed");
            Check("writable original path cannot hide behind a read-only SDK alias", false, false, false);
            Check("undeclared writable content subtree cannot pass native verification", true, true, false);
            string originalPlan = File.ReadAllText(path);
            var replacedIdentity = plan with { Identities = plan.Identities!.Select(identity =>
                identity.Path == source ? identity with { Inode = identity.Inode + 1 } : identity).ToArray() };
            File.WriteAllText(path, JsonSerializer.Serialize(replacedIdentity, new JsonSerializerOptions { PropertyNamingPolicy = JsonNamingPolicy.CamelCase }));
            Check("mounted source must match the prevalidated device and inode", true, false, false);
            var omittedIdentity = plan with { Identities = plan.Identities!.Where(identity => identity.Path != source).ToArray() };
            File.WriteAllText(path, JsonSerializer.Serialize(omittedIdentity, new JsonSerializerOptions { PropertyNamingPolicy = JsonNamingPolicy.CamelCase }));
            Check("selected content identity cannot be omitted from the private plan", true, false, false);
            var ancestorPlan = plan with { SaveRoots = plan.SaveRoots.Concat(new[] {
                new NativeReferenceSaveRoot(Path.Combine(home, "library"), Path.Combine(home, "library")) }).ToArray() };
            File.WriteAllText(path, JsonSerializer.Serialize(ancestorPlan, new JsonSerializerOptions { PropertyNamingPolicy = JsonNamingPolicy.CamelCase }));
            Check("declared ancestor writes cannot hide a protected source mount", true, false, false, true);
            // A MyGS-managed runtime is no Steam app: a Proton plan carries the prefix and no tool.
            string prefix = Path.Combine(home, "fixture-prefix"), corePrefix = Path.Combine(root, "steamapps/compatdata/123");
            CloudDirectoryIdentity prefixIdentity = CloudPaths.DirectoryIdentity(prefix);
            var toolless = plan with { CompatDataPath = prefix, CoreCompatDataPath = corePrefix,
                Identities = plan.Identities!.Append(new(prefix, prefixIdentity.Device, prefixIdentity.Inode)).ToArray() };
            File.WriteAllText(path, JsonSerializer.Serialize(toolless, new JsonSerializerOptions { PropertyNamingPolicy = JsonNamingPolicy.CamelCase }));
            Check("a Proton prefix without a Steam-app tool verifies its read-only prefix", true, false, true,
                extra: ["--ro-bind", prefix, corePrefix]);
            Check("a tool-less Proton prefix still refuses a writable core prefix", true, false, false,
                extra: ["--bind", prefix, corePrefix]);
            File.WriteAllText(path, originalPlan);
            return 8;
        }
        finally { Directory.Delete(temp, recursive: true); }
    }
}
