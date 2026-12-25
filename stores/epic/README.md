# Epic source

This MIT crate supplies Epic ownership metadata, installed game discovery,
download operations and launch recipes for MyGS. The desktop packages a separate,
GPL-licensed [Legendary](https://github.com/legendary-gl/legendary) executable. No
Legendary or Heroic implementation is copied into MyGS's MIT source.

Legendary is GPL licensed and remains a separate program. The adapter was written
from its external command and JSON interfaces. References:

- [Legendary command documentation](https://github.com/derrod/legendary#usage)
- [CLI arguments and launch JSON output](https://github.com/derrod/legendary/blob/master/legendary/cli.py)
- [Configuration directory environment variable](https://github.com/derrod/legendary/blob/master/legendary/lfs/lgndry.py)
- [Game metadata and launch JSON field definitions](https://github.com/derrod/legendary/blob/master/legendary/models/game.py)
- [UMU launch environment](https://github.com/Open-Wine-Components/umu-launcher#how-do-i-use-it)
- [GE-Proton outside Steam](https://github.com/GloriousEggroll/proton-ge-custom#ge-proton)

`EpicStore` (`src/contract.rs`) puts this service behind the shared store contract
(`stores/contract`); the host registers it in `host_daemon/store_registry.rs`.

`EpicService` clones share a single bounded queue. The default state directory is
`$XDG_CONFIG_HOME/mygs/epic` or `~/.config/mygs/epic`. Legendary receives the separate
`legendary/` directory through `LEGENDARY_CONFIG_PATH`. MyGS does not import another
launcher's credentials or configuration. State directories have mode 0700 and
files mode 0600. Child processes receive umask 077.

The desktop app uses the Legendary executable shipped with MyGS. The host receives
that path from its owning app or detects the companion beside its own executable.
Packaged mode ignores obsolete manually configured helper paths. Standalone
adapter users can still select an explicit helper, a managed copy or PATH.
This crate never downloads helpers implicitly; MyGS packaging stages and verifies
the companion before installation.

The adapter's legacy login URL remains `https://legendary.gl/epiclogin`. The desktop
instead obtains a code through its embedded login view's native navigation interception and calls the
same adapter login operation. The adapter sends the code to `legendary auth
--disable-webview` over stdin. MyGS does not collect passwords. Account status
reports the presence of a cached session; sync and online launch establish
whether that session still works. Helper stdout and stderr never reach the UI.
Signing out cancels active downloads and clears the account's MyGS catalog while
preserving installed game files. A successful sign in requires a fresh library
sync, so a previous account's ownership cannot authorize a new account's launch.
An already connected account must be signed out before a new code is accepted.

`library.json` contains only selected game metadata, including owned games which
are not installed. `config.json`, `settings.json` and `jobs.json` persist adapter
configuration, per-game runtime settings and resumable queue entries. The shared
`mygs-downloads` scheduler stores host settings and queue intent under
`$XDG_CONFIG_HOME/mygs/downloads/state.json` (or the corresponding custom host root).
It defaults to three parallel transfers across stores, pauses the oldest active
job for a new user request, and resumes automatically paused jobs in order.
Manual pauses survive gameplay ending, available slots and host restart. Gameplay
pausing defaults on; the host supplies combined local and streamed game activity.
Automatic updates default off. After opt-in, sync and an authenticated 15-minute
refresh enqueue available updates without preempting requested downloads. Explicit
Update promotes an existing background job to user priority. Required updates
are not downloaded by launch preparation.

Interrupted jobs reattach to durable queue intent when the adapter initializes.
Graceful host shutdown preserves this intent. Sign-out and explicit cancellation
end that intent while retaining partial files. Pausing and cancellation send
SIGINT to the owned process group so Legendary's separate download manager can
checkpoint. The guardian ignores INT and TERM and remains alive throughout the
grace period. MyGS waits for the group's workers, including managers which outlive
the top-level helper, before releasing capacity. Bounded group TERM/KILL fallbacks
stop unresponsive workers. Resuming a paused job keeps its identity; retrying cancelled or failed
work creates a new job. Only owned process groups are terminated.

Legendary holds its installed-data lock throughout installation, so concurrent
jobs use separate `transfers/<app>/legendary/` state directories. Their resume
and repair checkpoints remain there. Authentication is copied privately for an
attempt and removed after helper exit; sign-out removes crash remnants too.
After success, MyGS publishes manifests and merges only that app's installed
record under Legendary's canonical `installed.json.lock`. Other jobs' completed
records remain intact. A per-title shared content lease follows the owned game
from preparation through guard and descendant cleanup. Download workers take the
same lease exclusively until their helper has stopped and publication finishes.
This protection applies even when bulk download pausing while gaming is off;
other titles can still transfer. This design follows the external file and command
contracts documented in [Legendary's state interface](https://github.com/derrod/legendary/blob/master/legendary/lfs/lgndry.py),
[checkpoint selection](https://github.com/derrod/legendary/blob/master/legendary/core.py)
and [interrupt cleanup](https://github.com/derrod/legendary/blob/master/legendary/cli.py);
no upstream implementation is embedded in MyGS.
Each helper invocation has a small native guardian which watches a MyGS-owned
pipe. If MyGS exits abruptly, including SIGKILL, the guardian terminates its group
and all Legendary workers. It stays alive throughout graceful cancellation.
Repair uses Legendary's install repair operation, which verifies files and
downloads missing or corrupt data. Install uses `--yes`, which makes Legendary
skip prerequisite execution.

Uninstall uses Legendary 0.21.1's installed `list-files APP --json` manifest as
ownership input. MyGS first persists that manifest and its selected install tags,
then removes only regular files whose current size and SHA1 match the original.
Modified files, untracked saves, symbolic-link objects and directories containing
user data are retained. Descriptor-relative traversal and a durable quarantine
checkpoint prevent a replaced path from being deleted accidentally. A cancelled
or failed uninstall retains its original authority for an explicit retry.
Legendary is then called with `uninstall --keep-files --skip-uninstaller` to remove
registration only; the plan is cleared after canonical publication succeeds.
The pending plan blocks launch and conflicting installation work until settled.
The external method/format was checked against the separately packaged
[pinned Legendary CLI](https://github.com/legendary-gl/legendary/blob/42f6bdeadde3a9526dc8eb713763476999ac217b/legendary/cli.py)
and its [file-removal behavior](https://github.com/legendary-gl/legendary/blob/42f6bdeadde3a9526dc8eb713763476999ac217b/legendary/lfs/utils.py).
MyGS implements its own hash-aware filesystem transaction; no upstream code was copied.

Launch preparation opens only the private directories and reads the effective
settings. It never restores jobs, creates a scheduler, publishes tool references,
or starts download workers or the automatic-update loop. Cached library discovery
is read-only too. The host keeps one Epic service per root (`host_daemon/stores.rs`,
`epic_service`); launches reuse it and its initialization does the rest.
Tool-reference publication protects removal and belongs to service initialization,
so launch preparation does not publish another snapshot.

The pinned Legendary 0.21.1 source was inspected at commit
`42f6bdeadde3a9526dc8eb713763476999ac217b`. Its
[launch/login interface](https://github.com/legendary-gl/legendary/blob/42f6bdeadde3a9526dc8eb713763476999ac217b/legendary/cli.py)
and [authentication errors](https://github.com/legendary-gl/legendary/blob/42f6bdeadde3a9526dc8eb713763476999ac217b/legendary/core.py)
provide separate update-required, missing/expired session, and connection-failure
messages; other failures retain the generic message. These classes apply only to
launch. Download classification, retry policy and user messages are unchanged.
Stderr is drained, redacted and rate limited by the shared local log helper;
progress lines are omitted. The last 50 redacted diagnostic lines (at most 300
bytes each) classify failures. Each newly failed job logs its job/app identity,
progress, underlying diagnostic and user message once.

Direct concurrent `legendary launch` and `legendary install` in a single config
directory cannot be assumed safe. Upstream
[state handling](https://github.com/legendary-gl/legendary/blob/42f6bdeadde3a9526dc8eb713763476999ac217b/legendary/lfs/lgndry.py)
locks credential refresh and installed-record writers, but installed-record reads
and assets/config writes do not form an atomic shared transaction. MyGS already
uses per-app transfer config directories and publishes installations under a lock.
One queue owns all transfers.

Launch preparation uses `legendary launch APP --json --no-wine`. This returns
launch metadata without starting the game. MyGS passes each argument directly to
the supervised game process. A recipe may contain a short lived Epic exchange
token and must never be logged, serialized to the UI, or retained in a persistent
file. The host may pass it through its private, one-use guardian launch transport.
Native, Wine and Proton launch paths are separate. Proton uses a configured
`umuExecutable`, MyGS managed UMU, or `umu-run` on PATH when available. UMU receives
the selected Proton directory through `PROTONPATH`, the game's `WINEPREFIX`,
`GAMEID=umu-default` and `STORE=egs`. MyGS-managed UMU uses explicitly installed
support runtimes with automatic runtime updating disabled during game launch.
Missing support is handled through the shared tool queue. GE-Proton's
supported non-Steam launch path uses UMU. Without UMU, the direct Proton fallback
requires an existing Steam client directory and receives `run`,
`STEAM_COMPAT_DATA_PATH` and `STEAM_COMPAT_CLIENT_INSTALL_PATH`. Per-game settings
support custom runtime paths, prefixes, offline mode, arguments, language, esync
and fsync. Pre-launch shell commands and Legendary wrappers are rejected.

Runtime discovery checks system Wine, Steam and Flatpak Steam compatibility tools,
MyGS managed runtimes, and explicitly configured custom paths. Runtime downloads
and removal are managed separately by `mygs-runners`.

Verification: `cargo test -p mygs-store-epic` uses a local executable fixture. It
covers private authentication state, credentials kept out of arguments and errors,
account sign out, owned and uninstalled metadata, native, Proton and UMU recipes,
responsive queue status, pause, cancel, resume, queue restoration, opt-in update
policy, active-title content leases independent of bulk gaming pause,
hash-aware uninstall preservation and retry after registration failure,
three simultaneous local helper processes, oldest-job preemption,
checkpoint resumption, concurrent installed-record publication, owned process group
interrupts reaching a separate downloader child before slot release,
timeouts, abrupt owner death, owner death during cancellation, unsuccessful helper
operations, platform-specific versions and missing dependency errors. It does not use an Epic account,
the network, Wine or Proton, or a real game. Live Epic login, downloads, game
prerequisites and streaming require testing through the installed host launch path.

These checks use fake executables on the Linux host, not Epic credentials or games.
