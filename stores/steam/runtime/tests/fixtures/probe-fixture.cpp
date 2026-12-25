// A tiny stand-in for steamclient.so for SteamClientProbeTests. Rebuild with:
// c++ -shared -fPIC -O2 -fvisibility=hidden -o probe-fixture.so probe-fixture.cpp
extern "C" int ipc(const char *method, int value);

// An IPC proxy: each named method loads its own name, like Valve's IClientXxxMap classes.
struct IClientDemoMap {
    virtual int First(int value);
    virtual int Unnamed(int value);
    virtual int Third(int value);
};
int IClientDemoMap::First(int value) { return ipc("First", value); }
int IClientDemoMap::Third(int value) { return ipc("Third", value); }

// A class with two bases has a secondary vtable; the probe must pick the primary one.
struct IFixtureEngine { virtual int CreatePipe(int value) = 0; };
struct IFixtureOther { virtual int Other(int value) = 0; };
struct CFixtureEngine : IFixtureEngine, IFixtureOther {
    int CreatePipe(int value) override;
    int Other(int value) override;
    virtual int Extra(int value);
};
int CFixtureEngine::CreatePipe(int value) { return ipc("Steam3Master", value); }
int CFixtureEngine::Other(int value) { return ipc("OtherName", value); }
int CFixtureEngine::Extra(int value) { return value + 1; }

extern "C" __attribute__((visibility("default"))) void *fixture_objects(int which) {
    if (which) return new CFixtureEngine();
    return new IClientDemoMap();
}
extern "C" __attribute__((visibility("default"))) const char *const fixture_versions[] = {
    "SteamClient022", "SteamClient023", "SteamClient02x"};

// In its own section, after every named method, so none follows it within the probe's scan window.
__attribute__((section(".text.zz"))) int IClientDemoMap::Unnamed(int value) { return value * 3; }
