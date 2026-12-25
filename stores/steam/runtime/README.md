# MyGS Steam runtime

This Linux x86-64 sidecar loads Valve's genuine `steamclient.so` through
[OpenSteamworks 1.2.2](https://www.nuget.org/packages/OpenSteamworks/1.2.2).
Standalone mode creates the global client user and authenticates with a SteamClient refresh
token. Attached mode connects only to an existing, verified client and uses its
playing account. It does not start Valve's desktop executable or implement substitute
Steamworks interfaces. The MIT bindings are pinned with `packages.lock.json`.
Valve's binaries retain their own license and are downloaded separately.

Build a fresh bundle with a .NET 10 SDK and multilib C/C++ compilers. The app build
(`package_steam_core.py`) uses the pinned SDK that `dependencies/dotnet/fetch.py` downloads;
`build-package.sh` takes the SDK named by `DOTNET`, or `dotnet` on PATH. The bundle pins the .NET runtime set by `RuntimeFrameworkVersion` in
`MygsSteamRuntime.csproj`, includes native helpers and copies dependency licenses,
third-party notices, provenance and file checksums. End users need no SDK or
compiler:

```sh
sh stores/steam/runtime/build-package.sh /absolute/empty-helper-output
# Copy helper-output/native into the separately provisioned managed runtime.
python3 stores/steam/runtime/smoke-test.py /absolute/helper-output/mygs-steam-runtime
```

The provisioner supplies this managed runtime layout from Valve's latest client build
: the build Valve's live `steam_client_ubuntu12` manifest names, each archive
checked against that manifest's SHA-256. Before Valve's library is loaded, the core probes it
(`SteamClientProbe.cs`; `--probe-library <path>` runs only the probe) and refuses a build whose
called vtable slots moved:

```text
runtime/
  package/steam_client_ubuntu12.manifest
  linux64/steamclient.so
  linux32/steamclient.so
  ubuntu12_32/steamservice.so
  ubuntu12_32/steam-runtime/run.sh
  ubuntu12_32/steam-runtime/...
  ubuntu12_32/...
  ubuntu12_64/...
  native/steamserviced
  native/libmygs-steam-bootstrap64.so
  native/libmygs-steam-bootstrap32.so
  native/sdk64/steamclient.so (the Steam shim: forwards linux64, answers Steam Input)
managed-home/.steam/
  root -> runtime
  steam -> runtime
  sdk64 -> runtime/native/sdk64
  sdk32 -> runtime/linux32
```

`--check-layout` checks this layout and manifest stamp without loading Valve code,
authenticating or creating a PID file. Archive integrity belongs to the
provisioner. Runtime startup re-executes once to install the Scout library paths,
bootstrap exports and isolated HOME/XDG paths before the dynamic loader starts.
The managed root and HOME must be private directories (mode 0700). Games must
receive the same managed HOME and SDK paths. This intentionally uses
separate comparison saves. Never copy these over the owner's newer saves.

Run `mygs-steam-runtime --runtime-root /absolute/runtime --home /absolute/managed-home`.
It accepts newline JSON requests, with one reply per request:

```json
{"id":"1","operation":"status","payload":{}}
{"id":"2","operation":"login","payload":{"accountName":"ACCOUNT","refreshToken":"TOKEN_FROM_PRIVATE_STDIN","steamId":"EXPECTED_STEAM_ID"}}
{"id":"3","operation":"logoff","payload":{}}
{"id":"4","operation":"quit","payload":{}}
```

Replies contain `id`, `ok`, `result`, and `error`. Successful readiness uses
`authenticated` and `steam_id`. A login succeeds only when Valve reports an online
session for the expected account. Tokens only enter through stdin, with all
native stdout and binding logs suppressed before loading the core; native stderr goes to
the private `logs/mygs-core-stderr.txt`, whose tail the host logs after an abnormal exit.
Status distinguishes a loaded unauthenticated core from an authenticated session.

Native sign-in uses durable Rust admission before a fresh core starts. The private
per-account budget permits at most six attempts in five minutes, retains an
in-flight cooldown across crashes, and backs off transient/rate-limit failures.
A successful request does not reset the rolling cap. Only rejected credentials
ask for Sign out and Sign in; network and timeout errors retain the saved token.
A source-owned coordinator keeps one authenticated account core across Play and
Cloud recovery. A cleanly released lease retains the idle core for at most five
minutes. Account changes, explicit sign-out, shutdown, lost service or interrupted
operations drain it. The catalogue helper and native core share the same rolling
six-attempt/five-minute budget and kernel lock; reconnect never resets it.

A failed, timed-out or cancelled RPC cannot be reused: the Rust channel is poisoned.
The coordinator retains the core before awaiting logon. A private owner-local
Unix socket grants one exclusive Play/Cloud lease; all callers authenticate with
its private capability and kernel peer identity. A cancelled lease requests
graceful shutdown and drains pinned kernel process handles before its connection
closes. The guard waits for this EOF before completing cleanup. Drop
also starts bounded graceful cleanup; a recycled numeric process group is never
a signal target. Creator PID and birth are preserved across reexec, and stdin uses
cancellable polling so a stray inherited writer cannot keep a core alive.


Hybrid mode starts the same helper with
`--attach-existing --runtime-root /absolute/official-steam-root --home /absolute/playing-home`.
It uses only OpenSteamworks `ExistingClient`, with no fallback to `NewClient`.
There is no bootstrap, service process, PID-file ownership, login or logoff in
this mode. The `status` result adds `attached` and `client_pid`; `steam_id` comes
from the playing client's online account and can differ from the MyGS catalog
account. `login` and `logoff` return `attached_client_auth_owned_by_steam` before
reading any credentials. Normal detach releases only this helper's callback pump,
user and pipe handles. It never calls the SDK's global-shutdown method. A native
SIGTERM exit can use status 143; the owner must remain running.

Attachment reads the installed manifest's one build number, probes the 64-bit
library's interface slots, and checks same-user live PID and process start time,
the owner's mapped client library and HOME/XDG mapping before native access. Any
Valve build whose called slots are in place is accepted; a build
change while attached invalidates the attachment (`official_client_replaced`).
Upstream NuGet and the current source still expose OpenSteamworks `1.2.2`. Custom or
mismatched XDG paths return `official_client_xdg_mapping_unverified`.

Cloud requests use the same private pipe. Their payload binds `appId`, `steamId`,
`contentPath`, `home`, `platform` (`linux_native` or `proton`) and nullable
`compatDataPath` to the actual launch. `backend` defaults to `standalone` and must
be `hybrid` for an attached helper. Cross-backend payloads are refused. `cloud.sync` additionally accepts
`direction` (`download` or `upload`); `cloud.resolve` accepts `choice` (`local` or
`remote`). Replies contain `state` and an optional sanitized `reason`. States are
`disabled`, `up_to_date`, `syncing`, `conflict`, `pending_upload`, `failed` and
`unavailable`. Unknown or unsupported mappings are never reported as disabled.

Standalone Cloud uses a protected one-app reference view. Rust validates the
selected installation manifest, account, public UFS rules and independent prefix
before authentication. Bubblewrap gives only the owned core/service a private
manifest index, read-only content and prefix views, and writable declared save
directories. The game stays outside that namespace and uses verified host-visible
aliases for SDK paths. Original Steam content is never adopted. Native checks use
pinned directory device/inode identities and the visible kernel mount ID, so a
symlink or hidden older read-only mount cannot establish authority. The supervisor
revalidates outside the namespace before and after every Cloud operation and
retires only unchanged owned aliases after verified writer shutdown. Missing or
unsupported mappings offer Retry or Play offline.

An authenticated capability check precedes content registration. Ready app
metadata, a genuine licence query and a successful zero quota can establish no
Cloud support. Preference-disabled and unsupported remain separate. Missing or
failed queries stay unavailable. A verified unsupported game can play while all
older pending/conflict journal records remain intact.

The native adapter checks the online account, managed HOME, core installation
state and canonical registered content directory before touching storage. It reads
UFS rules and compares every active API/Auto-Cloud root with the genuine core's
`IClientRemoteStorage::ResolvePath` result. A compatibility-tool Boolean does not
establish those paths. Native Linux and supported Proton mappings call the pinned
`SynchronizeApp` binding with `Down` /
`AutoCloud_Launch` or `Up` / `AutoCloud_Exit`. It subscribes before entry and needs
the corresponding `RemoteStorageAppSyncedClient_t` or
`RemoteStorageAppSyncedServer_t` success callback, matching app ID, then rechecks
account, terminal state and latest-local-files state. A cached synchronized flag
does not complete a request. Requests time out after 45 seconds. An uncertain
request cannot be retried in that helper because the native callbacks have no
operation ID; the supervisor retains shutdown ownership.

Proton rules use the launch's selected prefix and Windows platform filters. Their
expected Windows roots must match `ResolvePath`; a conventional prefix location
alone does not establish the core's mapping. The read-only private `cloud.inspect`
operation returns the binding validation reason and expected/actual active roots
for diagnosis. Its paths must not enter the UI. Supported root names are case
insensitive. Configured sibling extensions are included in conflict preservation.
Only proven inactive OS equality overrides are skipped (for example a MacOS-only
override on a Linux/Proton host). Active or unknown overrides remain unavailable. Conflict resolution first captures local API saves and
supported UFS rules, then downloads the independent remote version through the core's existing authenticated shared
CM connection. The native core remains the only writer. Both versions are bounded,
hashed, flushed to private storage and checked again before `ResolveSyncConflict`.
Remote verification precedes the final local check. Running games, unknown UFS
roots, root overrides, unsafe paths, changed files and non-public download destinations
are refused. The host must also enforce its own game-session inactivity guard.
Archives live beside the managed HOME in standalone mode and under
`HOME/.local/share/mygs/cloud-conflicts` when attached. Private manifests contain
the exact account, backend and local-root mapping. Safe local reads require Linux
`openat2`; unsupported kernels refuse preservation. API-save roots use the
startup-verified owner installation because the attached stub's `GetInstallPath`
can report the `linux64` directory. Authenticated download/upload, conflicts and
official-client callbacks still require approved owned-game runtime tests.

A cached synchronized flag does not establish the initial save baseline. The
native coordinator archives both independent versions before unknown or changed
baselines and before downloads. It permits matching versions or downloading into
empty local roots; any other divergence needs the host's decision. The read-only
`cloud.compare` operation lists both sides (Cloud names, sizes, SHA-1, and each side's
newest save time as optional `localSaved`/`remoteSaved` unix seconds) for the host's
last-sync record (`mygs_library::cloud_record`); a later `cloud.sync` with
`compared: true` may apply that one-sided change only while a fresh archive of both
sides still equals the listing. Archives equal to the newest copy of a game are not
stored again, and the newest 3 per game are kept (`conflict-<app>-<ticks>-<id>`). Confirmed
remote versions are recorded only after the real SDK callback and final binding,
state and version checks. The read-only private `cloud.archive` operation returns
`manifest`, `verified`, `filesEquivalent`, `localEmpty` and `remoteVersion` without
applying either side. It also works through an unregistered account lease for
preflight backups. Archive paths and raw save names stay out of the UI.
An upload (`cloud.sync` with `direction: upload`, `cloud.resolve` with `choice: local`)
adds to its reply, whatever its outcome, `files`: the whole local side as the transfer
left it, in the form `cloud.compare` lists it, and after an acknowledged upload
`remoteVersion`. Both are left out when no game-free, complete listing was possible; a
host that does not know them ignores them.

The startup baseline no longer requires equal versions: it proves only that local
progress did not change since the archive, and the registered core then decides.

The Rust supervisor's `standalone::cloud::SaveJournal` stores private, atomic,
account/app-bound pending and failure records. Launch mapping changes cannot
overwrite earlier work. Reading a terminal failure does not retry it. Callers
mark pending before gameplay and clear only after an acknowledged upload; they
must carry the core through that upload or retain the pending record before
shutdown. The journal contains no credentials and does not replace save backups.

Credential-free checks:

```sh
dotnet run --project stores/steam/runtime/tests/CloudTests.csproj -c Release
cargo test -p mygs-store-steam --lib standalone::cloud
python3 stores/steam/runtime/smoke-test.py /absolute/helper/mygs-steam-runtime /absolute/runtime /absolute/managed-home
# Disposable, unauthenticated pinned fixture only, never an owner's Steam directories:
python3 stores/steam/runtime/attach-smoke-test.py /absolute/helper/mygs-steam-runtime /tmp/fixture-root /tmp/fixture-home
```

The status reply's `runtime_library_path` contains the actual absolute library search paths from
the re-executed helper. The supervisor validates these paths before setting
`LD_LIBRARY_PATH` and `STEAM_RUNTIME_LIBRARY_PATH` for native Steam games. Games
also receive the managed HOME/XDG paths, `SteamAppId`, `SteamGameId`,
`SteamClientLaunch=1`, `STEAM_RUNTIME=1`, and
`STEAM_COMPAT_CLIENT_INSTALL_PATH` pointing to the managed root. The bootstrap
`LD_PRELOAD` belongs only to the core and service processes; do not inject it into
games. Preserve capture preloads needed by MyGS.

Proton's Windows Steamworks ABI bridge uses the genuine Valve `legacycompat`
DLLs in the managed runtime and its existing `lsteamclient` bridge to the native
core. Current Proton source loads `~/.steam/sdk32/steamclient.so` or
`~/.steam/sdk64/steamclient.so` on Linux; setting only
`STEAM_COMPAT_CLIENT_INSTALL_PATH` does not replace these discovery links.
Both pinned native core architectures export `Steam_IsKnownInterface` and
`Steam_NotifyMissingInterface`, which current Proton requires. This establishes
the exported ABI prerequisites, not game compatibility.
EOF, SIGTERM and SIGINT initiate shutdown. The supervisor must enforce a shutdown
deadline because upstream native shutdown can hang. The helper only terminates
its owned service process tree, never games or another Steam client.

Only one global core may use the shared Steam service port 57344. A private
per-user lifetime lock excludes other MyGS cores. Before loading the client core,
startup verifies that the listening socket inode belongs to the exact spawned
service PID/birth; a foreign listener is never trusted. Standalone startup refuses
a live owner Steam PID, a live managed PID, or an occupied service port. It never changes
the owner's `.steam` links. Standalone mode cannot run concurrently with an official
client; attached mode owns no service port. This helper does not launch games, supply overlay UI, Steam Input
configuration, HTMLSurface rendering or VAC support. Individual game-facing API,
DRM, Cloud, achievements, multiplayer and Proton compatibility still require
owned-game tests. A credential-free load establishes only that the real core
and service can initialize.

`native/steamserviced.cpp` is adapted from
[OpenSteamworks.Native commit aa95ea1494a2bf4469e51d6d6b83185286f8acb2](https://github.com/OpenSteamClient/OpenSteamworks.Native/blob/aa95ea1494a2bf4469e51d6d6b83185286f8acb2/serviced/main.cpp)
under its adjacent MIT license. MyGS adds process-based parent monitoring and
bounded ELF section handling. The private function/signature mechanism is otherwise
unchanged and version-sensitive. Its signature is restricted to this exact
verified Valve build. `native/bootstrap.c` follows the same project's bootstrap
export contract and describes only runtime paths/version. No dummy Valve
signature or fake service implementation is built.

Sign-out removes only recognized MyGS-managed login caches (global config/login VDFs,
sentry files, direct logs and that account's registry cache). It requires an idle
managed core and rejects official Steam roots. `userdata`, content, prefixes,
shader caches and other accounts' homes remain untouched. The allowlist is covered
by fixtures and unauthenticated core-write observation; authenticated Valve cache
writes still need a real-account audit. Secret Service remains an at-rest boundary,
not a sandbox against arbitrary code running as the same user.

Cloud journal records retain transfer direction. An interrupted download can only
be restored through a new explicit download decision; it never authorizes uploading
partial local bytes. Unsupported Proton local-only play does not create pending
upload work. Legacy receivers cannot initiate slow standalone/Cloud preparation
inside their old guard deadline: supported disabled-Cloud hybrid paths remain
available, while other paths request a receiver update before save transfers.

The coordinator queries live catalogue providers over private authenticated IPC
when no native core is active. These read-only callbacks inspect the existing
steam-user connection only: they never restore credentials or initiate sign-in.
Persisted account metadata is not authenticated status. Consent receipts retain
prior authenticated accounts across sign-out; another account still requires the
current policy acknowledgement before native/catalogue access.

Connected/disconnected native callbacks and the pinned `BIsOtherSessionPlaying`
query produce fixed session status. A competing playing session closes only MyGS's
owned attempt and preserves local progress. No `BKickOtherPlayingSession`, idling,
achievement or simulated playing activity is invoked. Native error output uses a
fixed code allowlist; fixture canaries cover helper, Rust and C# boundaries.

Binding limits checked against upstream OpenSteamworks commit
`d0abbe85f4b8314607836e1c588bb48813f642a4` and published package 1.2.2:
`IClientCompat` identifies a tool and starts/releases a compatibility session, but
provides no verified active compat-data path getter or setter. The narrow pinned
`IClientRemoteStorage::ResolvePath` binding supplies read-only root proof instead.
All relevant active roots must match the actual account, content, HOME and selected
prefix. An unmatched custom prefix remains `prefix_mapping_unverified`; creating a
conventional path or symlink alone does not authorize synchronization. The official
client version gate remains unchanged because there is no verified newer upstream
binding. No installed Steam downgrade is performed.

Normal lease release certifies that its work ended and preserves a healthy idle
core. Explicit quiescence for prefix mutation/recovery drains that idle core.
A durable per-profile writer fence and a retained per-app content lease cover
interrupted work. Fences retain boot identity and verified native/service PID
births. Incomplete same-boot writer evidence cannot authorize recovery: the error
requires restarting the host, then explicit recovery. A different boot proves the
old processes cannot survive; no numeric PID check alone releases ownership.
Unreadable fences and failed survivor publication remain quarantined.

Cloud download compression is decoded with .NET streams only. The single-entry ZIP
container method was checked against [GameNative's SteamAutoCloud reference](https://github.com/utkarshdalal/GameNative/blob/master/app/src/main/java/app/gamenative/service/SteamAutoCloud.kt).
No upstream implementation was copied. Archive entry names never select an output
path; wire/raw sizes, final SHA-1 and independent remote version checks remain required.

Cloud object DNS authorities come only from the account/app-bound authenticated
CM response. Transport always uses HTTPS, preserves that hostname for TLS, and
resolves once in the actual socket callback. Private, loopback, link-local, CGNAT
and special addresses are refused before connection. Provider suffix lists are
not used: Steam legitimately selects GCS, regional S3 and OSS. Redirects, proxies,
cookies and caller authorization headers remain disabled.
