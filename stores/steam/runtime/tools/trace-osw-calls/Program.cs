// MIT. Lists the IClient* methods MyGS's core and OpenSteamworks can reach (rapid type analysis over IL),
// the source of SteamClientProbe.Required. Run: dotnet run -- <directory with mygs-steam-runtime.dll and
// the OpenSteamworks assemblies>; it prints one tab-separated line per reachable interface method.
using System.Reflection.Metadata;
using System.Reflection.Metadata.Ecma335;
using System.Reflection.PortableExecutable;

string dir = args[0]; string only = args.Length > 1 ? args[1] : null;
string[] names = ["mygs-steam-runtime", "OpenSteamworks", "OpenSteamworks.Utils", "OpenSteamworks.Messaging", "OpenSteamworks.Messaging.SharedConnection", "OpenSteamworks.KeyValue", "OpenSteamworks.Data", "OpenSteamClient.Logging"];
var mods = names.Select(n => new Mod(n, new PEReader(File.OpenRead(Path.Combine(dir, n + ".dll"))))).ToList();
// Global index: "Ns.Type" -> (mod, handle)
var types = new Dictionary<string, (Mod m, TypeDefinitionHandle h)>();
foreach (var m in mods) foreach (var h in m.R.TypeDefinitions) types.TryAdd(m.FullName(h), (m, h));
var reach = new HashSet<(Mod, MethodDefinitionHandle)>(); var work = new Queue<(Mod, MethodDefinitionHandle)>();
var inst = new HashSet<string>(); var vcalls = new HashSet<(string type, string name)>();
var hits = new Dictionary<string, SortedSet<string>>();
void Add(Mod m, MethodDefinitionHandle h) { if (reach.Add((m, h))) work.Enqueue((m, h)); }
void AddByName(string type, string name) {
    if (!types.TryGetValue(type, out var t)) return;
    foreach (var mh in t.m.R.GetTypeDefinition(t.h).GetMethods()) { var n = t.m.R.GetString(t.m.R.GetMethodDefinition(mh).Name); if (n == name || n.EndsWith("." + name)) Add(t.m, mh); }
}
void Instantiate(string type) {
    if (!inst.Add(type) || !types.TryGetValue(type, out var t)) return;
    AddByName(type, ".cctor");
    foreach (var (vt, vn) in vcalls.ToList()) if (Derives(type, vt)) AddByName(type, vn);
}
bool Derives(string type, string baseType) {
    for (int depth = 0; depth < 20 && type != null; depth++) {
        if (type == baseType) return true;
        if (!types.TryGetValue(type, out var t)) return false;
        var td = t.m.R.GetTypeDefinition(t.h);
        foreach (var ih in td.GetInterfaceImplementations()) if (t.m.TypeName(t.m.R.GetInterfaceImplementation(ih).Interface) is string i && (i == baseType || Derives(i, baseType))) return true;
        type = td.BaseType.IsNil ? null : t.m.TypeName(td.BaseType);
    }
    return false;
}
foreach (var m in mods.Take(1)) foreach (var h in m.R.MethodDefinitions) Add(m, h);
foreach (var t in types.Keys.Where(k => k.StartsWith("Program") || !k.Contains('.'))) { }
while (work.Count > 0) {
    var (m, h) = work.Dequeue(); var md = m.R.GetMethodDefinition(h);
    string owner = m.FullName(md.GetDeclaringType()); string self = m.R.GetString(md.Name);
    // state machines / iterator / local function classes named after this method
    foreach (var k in types.Keys.Where(k => k.StartsWith(owner + "/<" + self + ">"))) { Instantiate(k); foreach (var mh in types[k].m.R.GetTypeDefinition(types[k].h).GetMethods()) Add(types[k].m, mh); }
    if (md.RelativeVirtualAddress == 0) continue;
    var il = m.PE.GetMethodBody(md.RelativeVirtualAddress).GetILReader();
    while (il.RemainingBytes > 0) {
        int op = il.ReadByte(); if (op == 0xFE) op = 0xFE00 | il.ReadByte();
        int size = Operand(op, ref il);
        if (size != -4) { il.Offset += size; continue; }
        int token = il.ReadInt32(); if (op is 0x72 or 0x29) continue; var handle = MetadataTokens.EntityHandle(token);
        if (op is 0x28 or 0x6F or 0x73 or 0xFE06 or 0xFE07) { // call callvirt newobj ldftn ldvirtftn
            var (type, name) = m.MethodTarget(handle);
            if (only != null && (owner + "." + self) == only) Console.Error.WriteLine($"  IL_{il.Offset:x4} {op:x} {type}.{name}");
            if (type == null) continue;
            if (type.StartsWith("OpenSteamworks.Generated.IClient") && !owner.EndsWith("_Impl")) {
                string key = type.Substring("OpenSteamworks.Generated.".Length) + "." + name;
                if (!hits.TryGetValue(key, out var s)) hits[key] = s = new();
                s.Add(owner + "." + self);
            }
            if (op == 0x73) Instantiate(type);
            AddByName(type, name);
            if (op is 0x6F or 0xFE07) { if (vcalls.Add((type, name))) foreach (var it in inst.ToList()) if (Derives(it, type)) AddByName(it, name); }
        } else if (op == 0x7E || op == 0x80 || op == 0x7B || op == 0x7D) { // ldsfld etc: static ctor of declaring type
            if (m.FieldOwner(handle) is string ft) { AddByName(ft, ".cctor"); }
        } else if (op is 0xD0 or 0x8D or 0xFE15 or 0x74 or 0x75 or 0x8C or 0xA5 or 0x79) { // ldtoken newarr initobj castclass isinst box unbox.any unbox
            if (m.TypeName(handle) is string tt) Instantiate(tt);
        }
    }
}
foreach (var (k, v) in hits.OrderBy(x => x.Key)) Console.WriteLine(k + "\t" + string.Join(",", v.Take(3)));

static int Operand(int op, ref BlobReader il) {
    switch (op) {
        case 0x20: case 0x22: return 4; case 0x21: case 0x23: return 8; // ldc.i4 r4 i8 r8
        case 0x1F: case 0x0E: case 0x0F: case 0x10: case 0x11: case 0x12: case 0x13: case 0xDE: return 1;
        case >= 0x2B and <= 0x37: return 1;
        case >= 0x38 and <= 0x44: return 4;
        case 0xDD: return 4;
        case 0x45: { int n = il.ReadInt32(); return n * 4; }
        case 0xFE09: case 0xFE0A: case 0xFE0B: case 0xFE0C: case 0xFE0D: case 0xFE0E: return 2;
        case 0xFE12: case 0xFE19: case 0xFE1D: return 1; // unaligned no. readonly-prefix? (readonly 0xFE1E has none)
        case 0x27: case 0x28: case 0x29: case 0x6F: case 0x73: case 0x74: case 0x75: case 0x79: case 0x7B: case 0x7C: case 0x7D: case 0x7E: case 0x7F: case 0x80:
        case 0x81: case 0x8C: case 0x8D: case 0x8F: case 0xA3: case 0xA4: case 0xA5: case 0xC2: case 0xC6: case 0xD0: case 0x72: case 0x70: case 0x71:
        case 0xFE06: case 0xFE07: case 0xFE15: case 0xFE16: case 0xFE1C: return -4;
        default: return 0;
    }
}
class Mod(string name, PEReader pe) {
    public PEReader PE = pe; public MetadataReader R = pe.GetMetadataReader(); public string Name = name;
    public string FullName(TypeDefinitionHandle h) {
        var t = R.GetTypeDefinition(h); var n = R.GetString(t.Name);
        if (t.IsNested) return FullName(t.GetDeclaringType()) + "/" + n;
        var ns = R.GetString(t.Namespace); return ns.Length == 0 ? n : ns + "." + n;
    }
    public string TypeName(EntityHandle h) {
        switch (h.Kind) {
            case HandleKind.TypeDefinition: return FullName((TypeDefinitionHandle)h);
            case HandleKind.TypeReference: {
                var r = R.GetTypeReference((TypeReferenceHandle)h); var n = R.GetString(r.Name);
                if (r.ResolutionScope.Kind == HandleKind.TypeReference) return TypeName((TypeReferenceHandle)r.ResolutionScope) + "/" + n;
                var ns = R.GetString(r.Namespace); return ns.Length == 0 ? n : ns + "." + n; }
            case HandleKind.TypeSpecification: {
                var b = R.GetBlobReader(R.GetTypeSpecification((TypeSpecificationHandle)h).Signature);
                var code = b.ReadSignatureTypeCode();
                if (code == SignatureTypeCode.GenericTypeInstance) { b.ReadSignatureTypeCode(); return TypeName(b.ReadTypeHandle()); }
                return null; }
        }
        return null;
    }
    public (string, string) MethodTarget(EntityHandle h) {
        switch (h.Kind) {
            case HandleKind.MethodDefinition: { var d = R.GetMethodDefinition((MethodDefinitionHandle)h); return (FullName(d.GetDeclaringType()), R.GetString(d.Name)); }
            case HandleKind.MemberReference: { var r = R.GetMemberReference((MemberReferenceHandle)h); return (TypeName(r.Parent), R.GetString(r.Name)); }
            case HandleKind.MethodSpecification: { var s = R.GetMethodSpecification((MethodSpecificationHandle)h); return MethodTarget(s.Method); }
        }
        return (null, null);
    }
    public string FieldOwner(EntityHandle h) => h.Kind switch {
        HandleKind.FieldDefinition => FullName(R.GetFieldDefinition((FieldDefinitionHandle)h).GetDeclaringType()),
        HandleKind.MemberReference => TypeName(R.GetMemberReference((MemberReferenceHandle)h).Parent), _ => null };
}
