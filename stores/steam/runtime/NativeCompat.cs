using System.Runtime.InteropServices;

// IClientCompat called at the slots the probe found by name, with the argument lists OpenSteamworks 1.2.2
// declares (IClientCompat_VT). Valve removed three methods before these in build 1792618285, so the
// fixed slots no longer hold them. A method the probe did not confirm (name found once and the proxy's
// shape unchanged, see SteamClientProbe.CompatShapes) is never called: it reads as unavailable and
// SpecifyCompatTool writes nothing, so the launch keeps its fallback.
internal sealed class NativeCompat(nint instance, IReadOnlyDictionary<string, int> slots)
{
    [UnmanagedFunctionPointer(CallingConvention.Cdecl)] private delegate byte Flag(nint self);
    [UnmanagedFunctionPointer(CallingConvention.Cdecl)] private delegate byte AppFlag(nint self, uint app);
    [UnmanagedFunctionPointer(CallingConvention.Cdecl)] private delegate nint AppText(nint self, uint app);
    [UnmanagedFunctionPointer(CallingConvention.Cdecl)] private delegate int AppNumber(nint self, uint app);
    [UnmanagedFunctionPointer(CallingConvention.Cdecl)] private delegate void Specify(nint self, uint app, nint tool, nint config, int priority);

    private T Method<T>(string name) where T : Delegate
    {
        if (instance == 0 || !slots.TryGetValue(name, out int slot)) throw new CloudFailure("compat_interface_unverified");
        nint table = Marshal.ReadIntPtr(instance);
        nint entry = table == 0 ? 0 : Marshal.ReadIntPtr(table, slot * nint.Size);
        return entry == 0 ? throw new CloudFailure("compat_interface_unverified") : Marshal.GetDelegateForFunctionPointer<T>(entry);
    }

    public bool CanSelect => instance != 0
        && new[] { "SpecifyCompatTool", "BIsCompatibilityToolEnabled", "GetCompatToolName" }.All(slots.ContainsKey);

    public bool LayerEnabled() => Method<Flag>("BIsCompatLayerEnabled")(instance) != 0;
    public bool ToolEnabled(uint app) => Method<AppFlag>("BIsCompatibilityToolEnabled")(instance, app) != 0;
    public string ToolName(uint app) => Marshal.PtrToStringUTF8(Method<AppText>("GetCompatToolName")(instance, app)) ?? "";
    public int Priority(uint app) => Method<AppNumber>("GetCompatToolMappingPriority")(instance, app);

    public void SpecifyTool(uint app, string tool, int priority)
    {
        Specify call = Method<Specify>("SpecifyCompatTool");
        nint name = Marshal.StringToCoTaskMemUTF8(tool), config = Marshal.StringToCoTaskMemUTF8("");
        try { call(instance, app, name, config, priority); }
        finally { Marshal.FreeCoTaskMem(name); Marshal.FreeCoTaskMem(config); }
    }
}
