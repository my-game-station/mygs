internal static class AttachmentTests
{
    public static int Run()
    {
        int passed = 0;
        void Check(string name, Action test) { test(); Console.WriteLine("PASS " + name); passed++; }
        void Refuses(string reason, Action test)
        {
            try { test(); } catch (CloudFailure failure) when (failure.Reason == reason) { return; }
            throw new Exception("Expected attachment refusal " + reason);
        }
        Check("attachment reads one build number from any manifest; the probe decides support", () =>
        {
            if (ExistingClientAttachment.CheckManifest("\"ubuntu12\" { \"version\" \"1745623383\" }") != "1745623383"
                || ExistingClientAttachment.CheckManifest("\"version\" \"1792618285\"") != "1792618285")
                throw new Exception("Manifest version not read");
            foreach (string text in new[] { "", "\"version\" \"0\"", "\"version\" \"1745623383\" \"version\" \"1792618285\"" })
                Refuses("official_client_version_unsupported", () => ExistingClientAttachment.CheckManifest(text));
        });
        Check("attachment never accepts credential or logoff operations", () =>
        {
            Refuses("attached_client_auth_owned_by_steam", () => ExistingClientAttachment.CheckOperation("login"));
            Refuses("attached_client_auth_owned_by_steam", () => ExistingClientAttachment.CheckOperation("logoff"));
            foreach (string operation in new[] { "status", "cloud.status", "cloud.sync", "cloud.resolve", "quit" })
                ExistingClientAttachment.CheckOperation(operation);
        });
        Check("attached Cloud requires matching actual and launch XDG mappings", () =>
        {
            string home = "/tmp/mygs-attachment-test-home";
            Dictionary<string, string> defaults = new() { ["XDG_CONFIG_HOME"] = home + "/.config", ["XDG_DATA_HOME"] = home + "/.local/share" };
            ExistingClientAttachment.CheckXdg(home, defaults, name => defaults[name]);
            ExistingClientAttachment.CheckXdg(home, new Dictionary<string, string>(), _ => null);
            Refuses("official_client_xdg_mapping_unverified", () => ExistingClientAttachment.CheckXdg(home,
                new Dictionary<string, string> { ["XDG_DATA_HOME"] = "/tmp/other-data" }, _ => null));
            Refuses("official_client_xdg_mapping_unverified", () => ExistingClientAttachment.CheckXdg(home, defaults, _ => "/tmp/other-config"));
        });
        Check("an unreadable manifest is refused before native loading or process ownership", () =>
        {
            string temp = Path.Combine(Path.GetTempPath(), "mygs-attach-layout-" + Guid.NewGuid().ToString("N"));
            Directory.CreateDirectory(Path.Combine(temp, "root", "package")); Directory.CreateDirectory(Path.Combine(temp, "home"));
            try
            {
                File.WriteAllText(Path.Combine(temp, "root", "package", "steam_client_ubuntu12.manifest"), "\"version\" \"1745623383\" \"version\" \"1792618285\"");
                Refuses("official_client_version_unsupported", () => ExistingClientAttachment.Inspect(Path.Combine(temp, "root"), Path.Combine(temp, "home")));
                if (Directory.EnumerateFileSystemEntries(Path.Combine(temp, "home")).Any()) throw new Exception("Attachment altered HOME");
            }
            finally { Directory.Delete(temp, recursive: true); }
        });
        return passed;
    }
}
