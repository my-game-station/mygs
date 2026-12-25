using System.Runtime.CompilerServices;
using System.Text.Json;

internal static class SteamClientProbeTests
{
    private sealed record Build(string[] SteamClientVersions, Dictionary<string, string[]> Tables);

    public static int Run()
    {
        int passed = 0;
        void Check(string name, Action test) { test(); Console.WriteLine("PASS " + name); passed++; }
        void Expect(bool condition, string message) { if (!condition) throw new Exception(message); }
        JsonSerializerOptions json = new() { PropertyNameCaseInsensitive = true };
        var expected = JsonSerializer.Deserialize<Dictionary<string, string[]>>(File.ReadAllText(Fixture("opensteamworks-1.2.2-slots.json")))!;
        // Tables the probe read from Valve's builds 1745623383 (the old pin) and 1792618285 (22 Oct 2026).
        Build old = JsonSerializer.Deserialize<Build>(File.ReadAllText(Fixture("steamclient-1745623383-slots.json")), json)!;
        Build latest = JsonSerializer.Deserialize<Build>(File.ReadAllText(Fixture("steamclient-1792618285-slots.json")), json)!;
        string[] compat = ["IClientCompat.GetAvailableCompatTools", "IClientCompat.SpecifyCompatTool",
            "IClientCompat.BIsCompatibilityToolEnabled", "IClientCompat.GetCompatToolName"];

        Check("probe reads named proxy slots, an unnamed slot and the primary vtable from an ELF", () =>
        {
            var image = SteamClientProbe.ElfImage.Read(Fixture("probe-fixture.so"));
            var (_, demo) = image.LongestVtable("IClientDemoMap")!.Value;
            Expect(demo.Select(image.NameOf).SequenceEqual(["First", "?", "Third"]), "proxy names");
            var (_, engine) = image.PrimaryVtable("CFixtureEngine")!.Value;
            Expect(engine.Length == 3 && image.NameOf(engine[0]) == "Steam3Master", "primary vtable");
            Expect(image.SteamClientVersions().SequenceEqual(["SteamClient022", "SteamClient023"]), "versions");
            Expect(image.LongestVtable("IClientMissingMap") == null, "missing class");
        });
        Check("both Valve builds keep every slot MyGS and OpenSteamworks call", () =>
        {
            Expect(SteamClientProbe.Compare(old.Tables, expected, SteamClientProbe.Required).Passed, "old build");
            var result = SteamClientProbe.Compare(latest.Tables, expected, SteamClientProbe.Required);
            Expect(result.Passed, "latest build: " + result.Failure);
        });
        Check("the latest build's removed compatibility methods refuse it when called by slot", () =>
        {
            Expect(SteamClientProbe.Compare(old.Tables, expected, compat).Passed, "old compat");
            var result = SteamClientProbe.Compare(latest.Tables, expected, compat);
            Expect(!result.Passed && result.Interface == "IClientCompat" && result.Method == "GetAvailableCompatTools"
                && result.Found == "slot 1 holds SpecifyCompatTool", result.Failure);
        });
        Check("an unnamed slot needs both nearest named slots in place", () =>
        {
            Dictionary<string, string[]> declared = new() { ["IClientDemo"] = ["A", "B", "C", "D"] };
            string[] required = ["IClientDemo.B"];
            Expect(SteamClientProbe.Compare(new Dictionary<string, string[]> { ["IClientDemo"] = ["A", "?", "C", "D", "Appended"] }, declared, required).Passed, "in place");
            var shifted = SteamClientProbe.Compare(new Dictionary<string, string[]> { ["IClientDemo"] = ["A", "?", "New", "C", "D"] }, declared, required);
            Expect(!shifted.Passed && shifted.Found == "slot 1 is unnamed and slot 2 holds New", shifted.Failure);
            Expect(!SteamClientProbe.Compare(new Dictionary<string, string[]> { ["IClientDemo"] = ["?", "?", "?", "?"] }, declared, required).Passed, "no anchor");
            Expect(!SteamClientProbe.Compare(new Dictionary<string, string[]> { ["IClientDemo"] = ["A"] }, declared, required).Passed, "missing slot");
            Expect(!SteamClientProbe.Compare(new Dictionary<string, string[]>(), declared, required).Passed, "missing vtable");
        });
        Check("the engine keeps its hand-verified anchors and length", () =>
        {
            string[] engine = latest.Tables["IClientEngine"];
            string[] required = ["IClientEngine.GetIClientUser", "IClientEngine.GetIClientRemotePlay"];
            Expect(SteamClientProbe.Compare(latest.Tables, expected, required).Passed, "latest engine");
            var longer = SteamClientProbe.Compare(new Dictionary<string, string[]> { ["IClientEngine"] = [.. engine, "?"] }, expected, required);
            Expect(!longer.Passed && longer.Found == "vtable has 87 slots, expected 86", longer.Failure);
            string[] moved = [.. engine]; moved[11] = "?"; moved[12] = "SetNotificationPosition";
            Expect(!SteamClientProbe.Compare(new Dictionary<string, string[]> { ["IClientEngine"] = moved }, expected, required).Passed, "moved anchor");
        });
        Check("only the latest build exports SteamClient023", () =>
        {
            Expect(!old.SteamClientVersions.Contains("SteamClient023") && old.SteamClientVersions.Contains("SteamClient022"), "old");
            Expect(latest.SteamClientVersions.Contains("SteamClient023"), "latest");
        });
        Check("a proxy's shape ignores call targets and method ids but not its code", () =>
        {
            byte[] first = [0x55, 0xc7, 0x44, 0x24, 0x10, 0x94, 0x60, 0xba, 0x76, 0xe8, 1, 2, 3, 4, 0x48, 0x8d, 0x3d, 9, 9, 9, 9, 0xc3];
            byte[] renumbered = [0x55, 0xc7, 0x44, 0x24, 0x10, 0xbf, 0x60, 0xba, 0x76, 0xe8, 5, 6, 7, 8, 0x48, 0x8d, 0x3d, 1, 1, 1, 1, 0xc3];
            byte[] otherStack = [0x55, 0xc7, 0x44, 0x24, 0x14, 0x94, 0x60, 0xba, 0x76, 0xe8, 1, 2, 3, 4, 0x48, 0x8d, 0x3d, 9, 9, 9, 9, 0xc3];
            Expect(SteamClientProbe.Shape(first).SequenceEqual(SteamClientProbe.Shape(renumbered)), "renumbered");
            Expect(!SteamClientProbe.Shape(first).SequenceEqual(SteamClientProbe.Shape(otherStack)), "changed code");
        });
        return passed;
    }

    private static string Fixture(string name, [CallerFilePath] string here = "")
        => Path.Combine(Path.GetDirectoryName(here)!, "fixtures", name);
}
