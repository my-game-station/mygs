/* A stand-in for Valve's steamclient.so in the forwarding tests. MIT.
 * Exports return 100 * sentinel + first argument. SteamClient objects answer
 * slot i with 100 + i when called with their own `this`, and -1 otherwise. */
#include <string.h>

struct fake_client { const long *vtable; };
static struct fake_client client;

#define SLOT(i) \
    static long slot_##i(void *self, long a, long b, const char *c) { \
        (void)a; (void)b; (void)c; return self == &client ? 100 + i : -1; }
#define TEN(t) SLOT(t##0) SLOT(t##1) SLOT(t##2) SLOT(t##3) SLOT(t##4) \
    SLOT(t##5) SLOT(t##6) SLOT(t##7) SLOT(t##8) SLOT(t##9)
SLOT(0) SLOT(1) SLOT(2) SLOT(3) SLOT(4) SLOT(5) SLOT(6) SLOT(7) SLOT(8) SLOT(9)
TEN(1) TEN(2) TEN(3) SLOT(40) SLOT(41)

/* GetISteamGenericInterface echoes the name it was asked for. */
static long generic(void *self, long user, long pipe, const char *name) {
    (void)user; (void)pipe; return self == &client ? (long)name : -1; }

#define P(i) (long)slot_##i
#define PTEN(t) P(t##0), P(t##1), P(t##2), P(t##3), P(t##4), \
    P(t##5), P(t##6), P(t##7), P(t##8), P(t##9)
/* The SteamClient020 order: GetISteamGenericInterface is slot 12. */
static const long vtable[42] = {
    P(0), P(1), P(2), P(3), P(4), P(5), P(6), P(7), P(8), P(9),
    P(10), P(11), (long)generic, P(13), P(14), P(15), P(16), P(17), P(18), P(19),
    PTEN(2), PTEN(3), P(40), P(41),
};
static struct fake_client client = { vtable };

void *CreateInterface(const char *name, int *rc) {
    if (rc) *rc = 0;
    if (strncmp(name, "SteamClient", 11) == 0) return &client;
    return (void *)name;
}
long Steam_BGetCallback(long a) { return 700 + a; }
long Steam_GetAPICallResult(long a) { return 200 + a; }
long Steam_FreeLastCallback(long a) { return 300 + a; }
long Steam_ReleaseThreadLocalMemory(long a) { return 400 + a; }
long Steam_IsKnownInterface(long a) { return 500 + a; }
long Steam_NotifyMissingInterface(long a) { return 600 + a; }
long Breakpad_SteamMiniDumpInit(long a) { return 800 + a; }
long Breakpad_SteamSetAppID(long a) { return 900 + a; }
long Breakpad_SteamSetSteamID(long a) { return 1000 + a; }
long Breakpad_SteamWriteMiniDumpSetComment(long a) { return 1100 + a; }
long Breakpad_SteamWriteMiniDumpUsingExceptionInfoWithBuildId(long a) { return 1200 + a; }
long Breakpad_SteamSendMiniDump(long a) { return 1300 + a; }
