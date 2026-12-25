# MyGS Steam protocol helper

MIT MyGS code around the maintained `steam-user` and `steam-session` packages. It
uses Steam client authentication and package licences, including private owned
libraries. It does not use a public profile, OpenID, an API key, SteamCMD or copied
DepotDownloader/SteamKit code.

Build with `bun install --frozen-lockfile`, `bun run check`, `bun test` and
`bun run build` in this directory. The output is `dist/mygs-steam-helper`. The
compiled Linux binary runs without Node, Bun or a `node_modules` directory. It
requires the host's util-linux `flock` and `cat` commands. Install
`THIRD_PARTY_NOTICES.txt` beside the helper's distributed notices, together with
Bun runtime notices. `bun run scripts/notices.ts` regenerates the JavaScript
notices from the pinned runtime dependency tree.

The runtime compatibility adapter uses synchronous `update`/`final` AES APIs
because Bun 1.4.0 does not satisfy upstream steam-crypto's synchronous cipher
stream `end`/`read` assumption for multi-block payloads. A local CDN contract test
uses the actual pinned SteamUser download method through HTTP, AES, ZIP, SHA1 and
SteamNetwork, including its actual `{chunk}` promise response shape.

The build plugin statically binds upstream's optional LZMA loader to
`src/lzma-pool.ts`, which decodes on up to eight worker threads (`src/lzma-worker.ts`,
embedded as a second entrypoint) with the system liblzma through `bun:ffi`
(`src/lzma-native.ts`), falling back to the MIT pure JavaScript decoder when
`liblzma.so.5` does not load. It does
not patch installed dependencies or copy their implementation. A subprocess fixture builds the helper, moves its execution to a
fresh directory and checks its actual stdio protocol.

## Process and protocol

Start the binary with `MYGS_STEAM_ROOT` set to an absolute directory owned by the
current user. The directory is mode 0700, session files mode 0600. Credentials are
accepted only through stdin. No credentials or tokens belong in arguments,
stdout, stderr or MyGS UI state. Upstream debug events are never forwarded.

Linux account access requires a running Secret Service (for example GNOME Keyring
or KWallet's compatible service) and `/usr/bin/secret-tool` from libsecret tools.
`session.json` v2 holds `{version, steamId, accountName, credentialRef}`. The token
is stored under profile/account/reference attributes in the keyring. Copying the
metadata to another profile cannot redeem its item. Session updates and consent
read-modify-write operations take kernel locks across helper/core processes.

`status`, `account.state` and consent inspection read metadata only. They do not
authenticate or show a keyring unlock prompt. `account.resume` (the host's automatic
reconnect), Reconnect, Sync, Download or Play accesses the stored secret when
required. A dropped connection is not an error: `account.resume` or the next catalogue
request signs in again within the sign-in budget. Only a rejected saved session sets
`needs_sign_in` and stops further attempts until a new sign-in. Retrieval uses `secret-tool search` without `--unlock`;
locked items produce an actionable error. Explicit sign-in may store an
item, with a bounded timeout. Secret bytes use stdin/stdout pipes, never command
arguments or the environment. This follows the public
[libsecret command contract](https://github.com/GNOME/libsecret/blob/main/tool/secret-tool.c);
no upstream implementation is copied.

Secret Service is not a sandbox against malicious same-UID
code. Games/mods/installers with those OS permissions can still access an unlocked
keyring or process memory; restricting Wine Z: alone would not establish isolation.


Keep stdin open while sending newline-delimited JSON requests:

```json
{"id":"1","operation":"status","payload":{}}
```

Responses are exactly one of:

```json
{"id":"1","ok":true,"result":{}}
{"id":"1","ok":false,"error":"Actionable sanitized message"}
```

Transfers and sync can additionally emit:

```json
{"event":"progress","request_id":"1","progress":0.5,"message":"Downloading"}
```

The status result additionally has `playing_account:null|{verified:true,steam_id,display_name}`.

IDs must be nonempty strings of at most 128 characters. Payloads must be objects.
Requests are bounded to 1 MiB. Operations may overlap. A `cancel` request is
processed while another request is waiting for the network. Cancellation retains
verified partial bytes. Publication is a short non-cancellable phase with a
recoverable journal. A complete synced temporary manifest is published with an
exclusive atomic hard link. Recovery after publication treats it as an existing
Steam installation. Interrupted uninstalls retain a durable recovery marker. EOF and termination cancel work, await publication, close
Steam connections and release advisory locks.

| Operation | Payload | Result |
| --- | --- | --- |
| `status` | `{}` | `{available,authenticated,steam_id,display_name,error,session_saved,login_active}` |
| `account.state` | `{}` | Connection state without signing in, plus `login_active` |
| `account.resume` | `{}` | The host's automatic reconnect: one budgeted sign-in attempt |
| `reconnect` | `{}` | Connection state after an explicit reconnect |
| `account.identity`, `account.verify` | `{}` | Signed-in identity; `verify` may sign in |
| `consent.status`, `consent.accept` | `{}`, `{version}` | Account notice consent |
| `login.start` | `{method:"qr"}` or `{method:"password",username,password}` | Login state |
| `login.status` | `{id}` | Login state |
| `login.submit` | `{id,code}` | Login state |
| `login.cancel` | `{id}` | Cancelled login state |
| `logout` | `{}` | `{authenticated:false}` after active work settles |
| `sync`, `library` | `{}` | `{games:[...],synced_at}` from the authenticated licence list |
| `install` | `{appId,installDir,platform?,language?}` | Installed game metadata |
| `install_shared` | `{app,game,path}` | `{app,install_dir,install_scripts}` with install progress events |
| `shared_status` | `{app,game}` | `{installed,current,install_dir?,install_scripts?,depot_manifests?}` |
| `update`, `verify` | `{appId,installDir?,platform?,language?}` | Installed game metadata |
| `import` | `{appId,sourceDir,destinationLibrary,platform?}` | Imported game metadata |
| `import.discard` | `{appId}` | Detaches an unfinished import, keeping its partial files |
| `install.forget` | `{appId}` | Storage cleanup: drops an install that never published once its staged files are gone |
| `cancel` | `{request_id}` | `{cancelled:boolean}` |
| `uninstall` | `{appId}` | `{uninstalled:true,preserved_saves:true}` |

`steam_id`, `display_name` and `error` are nullable in status. Authentication means
an active authenticated Steam connection with its ownership cache populated.

`install_shared` requires an installed MyGS Windows game whose metadata names the
app as a shared prerequisite. Pass the game's Steam library root as `path`.
The helper keeps one private install record and directory per app per library,
with the games using the copy recorded in `usedBy`. The installed depots are the
union of those games' references that match their platform, architecture and
language. Script paths come from app metadata and files flagged as install
scripts in the depot manifests. They are relative to `install_dir` and use `/`
separators. `shared_status` checks the requesting game's library, current depot
manifests and the presence of recorded files. It returns a map of installed depot
IDs to manifest IDs for the shared copy. Uninstalling the last game that
needs a copy removes its managed files.
A saved session by itself does not establish current server access. The refresh
token is private and remains outside every protocol result.

Login state is `{id,state,guards,expires_at,qr_url?,error?}`. States are `pending`,
`guard`, `authenticated`, `error`, `cancelled`, `expired`. Guards use upstream enum
names such as `EmailCode`, `DeviceCode`, `DeviceConfirmation` and
`EmailConfirmation`. Expiry and sync timestamps are UNIX seconds. Each process
keeps one login attempt. New attempts cancel the preceding attempt. Sign out
before connecting another account. The independent, randomized Steam logon ID
avoids intentionally replacing the official client's session.

## Catalogue and launch metadata

The additional read-only command `mygs-steam-helper --playing-account` prints one
JSON `{verified:true,steam_id,display_name:null}` object or `null` and exits. It
works without `MYGS_STEAM_ROOT` and never opens or refreshes a MyGS authentication
session. Stdio status also includes `playing_account` and can enrich the name
from live authenticated Steam persona data without delaying the launch probe.

The detector reads only `registry.vdf` ActiveProcess PID/account values, requires
a live same-user `steam` executable, and corroborates the account through a live
same-user `steamwebhelper` executable whose `-steampid` and `-steamid` flags match.
It checks process start identity and registry values again before returning.
Cached registry alone, login history, recency, absent processes, conflicting
identities and inaccessible process namespaces all remain unknown. It never
reads `loginusers.vdf` or imports the official client's credentials. This path has
synthetic `/proc` fixtures; current real-client account reporting was not tested.
The host must use its own probe result for remotely hosted play, not the receiver's
local Steam identity, and must keep any account notice nonblocking.

The credential-free cache is `MYGS_STEAM_ROOT/library.json`, with the same
`{games,synced_at}` shape as sync. Each game has:

- `app_id`, `title`, `installed`, `managed`, `platform` (`linux` or `windows`),
  `install_size`. `managed` records private MyGS registration ownership, including
  retained partial/reinstall records. Mutating installed-game actions also need
  `installed`; foreign installations have no helper ownership record.
- `available_version`, official portrait `cover_url` and hero `background_url`.
- Optional `description` when Steam appinfo contains one. There is no store-page
  scrape or invented description fallback.
- `launch_configs`, preserving Steam's executable, raw arguments, working
  directory, platform and architecture configuration.
- `required_prerequisites`, optional declared `required_runtime`, optional
  `recommended_runtime`, and `launch_readiness`. Steam Deck runtime recommendations
  remain recommendations and do not override the selected global Proton version.
- For an installed game: `install_path`, `version`, optional `executable` and
  `launch:{executable,args,cwd,env}`. Arguments are parsed without a shell. The
  environment supplies `SteamAppId` and `SteamGameId`.

`launch_readiness` is `uninstalled`, `publishing`, `ready` or
`requires_prerequisites`. Callers must require `ready` before creating an
executable launch recipe. The executable must be an existing regular file and its working directory must
exist inside the canonical installation. Linux executables must be executable.
An executable name alone is insufficient. Windows launch
metadata requires the host's shared Proton/runtime planner; the helper does not
start a game or choose a user prefix. The official Steam client determines actual
playing account, licence access and Steam services. The helper does not claim
Cloud, achievement, Steam Input or game compatibility from metadata alone.

## Installation boundaries

`installDir` must be an absolute, normalized path in a Steam library under
`steamapps/common/<folder>`. Register a newly selected library with Steam through
the host's library integration before using it. The helper writes a client-readable
`steamapps/appmanifest_<appid>.acf` with build and installed depot manifests.
It never edits the official client's account or `libraryfolders.vdf`.

The connected account must own the requested app. Selection uses public branch,
English, selected platform, and the matching 32-bit or 64-bit architecture. Shared
`depotfromapp` references are resolved through their originating appinfo. Owned
DLC depots can be included; unowned DLC is excluded. Chunks and complete files are
SHA1 checked. Verified chunks are reread on resume, so corrupt partial bytes are
repaired rather than trusted. Files are staged separately, free space is checked,
and executable flags are retained. Verify uses the registered installed build,
depot manifest IDs and file set, so checking integrity never opts into a newer
build. Explicit Update selects current public manifests. User configuration flags preserve existing
configuration content.

A single helper process holds an advisory root lock. Each app mutation also holds
an advisory lock. Kernel locks release after a crash, so a stale PID file does not
prevent restart. Newly created game directories can download and publish while
Steam runs. Existing MyGS installations require Steam to be closed for update,
verify and uninstall. Sync reconciles non-content Steam manifest changes, such as LastPlayed, only
when app ID, install directory, fully installed state, build and every installed
depot manifest remain identical. Content changes stop management and require
management in Steam; they are not silently adopted as helper-owned files. This conservative rule does not control Steam's independent
updater or establish simultaneous mutation support.

Existing external Steam installations remain the Rust adapter's responsibility.
The helper refuses to adopt, overwrite or delete arbitrary existing directories
or app manifests. Symlink parents, depot traversal and absolute depot paths are
rejected. Uninstall deletes only registered files whose current checksum still
matches helper-owned content. Changed files, saves, user prefixes and unrelated
files remain. A private registration remains so reinstall can reuse the preserved
directory. Staging data survives cancellation.

Known unsupported cases fail or remain explicitly non-ready:

- Symbolic-link depots, overlapping depot files needing install ordering,
  password-protected branches and unsupported manifest layouts.
- Shared installations (`sharedinstall=1`), which belong in a separate source
  app's directory, are exposed as `steam_shared_app:<appid>` prerequisites instead
  of being incorrectly merged into game content.
- Install scripts and redistributable installers are exposed as prerequisites;
  this helper does not execute arbitrary installer commands or silently claim
  that their effects have occurred.
- A matching launch configuration with safe paths is required. Native runtime
  dependencies and Windows prerequisites still need the host runtime planner.

These limits intentionally prevent incomplete bytes from becoming a ready launch.
They are not a general Steam compatibility claim.

## Evidence and upstream references

`bun test` covers private token persistence, QR/Guard state fixtures, late login
cancellation, protocol cancellation/error sanitization, platform/shared depot
selection, traversal and symlink rejection, resumable verified chunks, corrupt
chunk repair, executable permissions, crash recovery, stale staging, official
manifest conflicts, new installs while Steam runs, save-preserving uninstall and
the relocated compiled process. Strict TypeScript checking is separate.

`bun run probe:public` is a 45-second anonymous Steam connection proof. It creates
and removes its own temporary protocol cache and requests only public app 440
metadata.
It downloads no game files and does not read an owner's credentials.

Pinned packages: `steam-user` 5.3.0, `steam-session` 1.9.4. Both are MIT and their
upstream repositories were not archived at inspection; both last pushed on
2025-12-04. CDN support is described as experimental by its maintainer.

- [SteamUser maintainer documentation](https://github.com/DoctorMcKay/node-steam-user)
- [Steam CDN Client methods](https://github.com/DoctorMcKay/node-steam-user/wiki/Steam-CDN-Client)
- [Steam Session Manager](https://github.com/DoctorMcKay/node-steam-session)
- [Valve Steam authentication](https://partner.steamgames.com/doc/features/auth)

No GPL Steam client or depot downloader implementation was used in this MIT code.
