// A Proton plan without a Steam-app tool (a MyGS-managed runtime) still needs Steam to treat the app
// as a Windows app under an installed compatibility tool. Selecting nothing left Steam on its default
// tool, which the private core does not have ("is found ... but is not installed"), and Cloud was
// refused. This registers a tool in the private core's compatibilitytools.d with no program and no
// required Steam app: the core never launches a game, and the tool grants no path authority, because
// every save root must still resolve, through the genuine core, into the plan's read-only prefix.
internal static class CompatPlaceholder
{
    public const string Name = "mygs_proton_prefix";

    private static readonly (string File, string Text)[] Files =
    [
        ("compatibilitytool.vdf",
            "\"compatibilitytools\"\n{\n  \"compat_tools\"\n  {\n    \"" + Name + "\"\n    {\n"
            + "      \"install_path\" \".\"\n      \"display_name\" \"MyGS Proton prefix\"\n"
            + "      \"from_oslist\" \"windows\"\n      \"to_oslist\" \"linux\"\n    }\n  }\n}\n"),
        // The command names no file in this directory, so nothing here can ever run.
        ("toolmanifest.vdf", "\"manifest\"\n{\n  \"version\" \"2\"\n  \"commandline\" \"/mygs-no-program %verb%\"\n}\n"),
    ];

    /// Steam reads compatibilitytools.d when the core starts, so this runs before the client loads.
    public static void Register(string runtimeRoot)
    {
        if (!OperatingSystem.IsLinux()) throw new CloudFailure("unsupported_platform");
        string tools = Path.Combine(runtimeRoot, "compatibilitytools.d");
        CloudPaths.CreatePrivateDirectory(tools);
        string directory = Path.Combine(tools, Name);
        CloudPaths.CreatePrivateDirectory(directory);
        foreach ((string file, string text) in Files)
        {
            string path = Path.Combine(directory, file);
            CloudPaths.CheckNoLinks(path);
            if (File.Exists(path) && File.ReadAllText(path) == text
                && File.GetUnixFileMode(path) == (UnixFileMode.UserRead | UnixFileMode.UserWrite)) continue;
            string pending = Path.Combine(directory, ".pending-" + Guid.NewGuid().ToString("N"));
            using (FileStream output = new(pending, new FileStreamOptions { Mode = FileMode.CreateNew,
                Access = FileAccess.Write, Share = FileShare.None, UnixCreateMode = UnixFileMode.UserRead | UnixFileMode.UserWrite }))
            {
                output.Write(System.Text.Encoding.UTF8.GetBytes(text));
                output.Flush(true);
            }
            File.Move(pending, path, overwrite: true);
        }
        CloudPaths.FlushDirectory(directory);
    }
}
