/* MIT. Bootstrap export contract studied from OpenSteamworks.Native
 * bootstrappershim/main.cpp, Copyright (c) 2024 Onni Kukkonen.
 * These exports describe this process to Valve's core. They provide no game API,
 * tickets, licenses, identity or offline ownership responses.
 */
#include <stdbool.h>
#include <stdlib.h>
#include <stdio.h>

const char *SteamBootstrapper_GetInstallDir(void) {
    const char *root = getenv("MYGS_STEAM_RUNTIME_ROOT");
    return root ? root : ".";
}

const char *SteamBootstrapper_GetLoggingDir(void) {
    static char path[4096];
    snprintf(path, sizeof(path), "%s/logs", SteamBootstrapper_GetInstallDir());
    return path;
}

unsigned int SteamBootstrapper_GetEUniverse(void) { return 1; }
long long GetBootstrapperVersion(void) { return 1745623383LL; }
const char *GetCurrentClientBeta(void) { return "public"; }
bool StartCheckingForUpdates(void) { return true; }
void ClientUpdateRunFrame(void) { }
bool IsClientUpdateAvailable(void) { return false; }
bool CanSetClientBeta(void) { return false; }
