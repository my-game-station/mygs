# mygs-store-steam

MIT Steam discovery, connected owned catalogue, local installation jobs and owned
launch planning for the MyGS library.

Installed discovery reads `libraryfolders.vdf` and `appmanifest_*.acf`, preserves
explicit owner recipes and reconciles authenticated launch metadata with existing
installations. The host builds native or shared-Proton recipes only for ready
installations. Existing Steam-owned files remain managed through Steam.

The Rust service supervises the packaged [protocol helper](helper/README.md) over
bounded local JSON IPC. The helper pins MIT `steam-user` 5.3.0 and `steam-session`
1.9.4 and compiles with the build machine's Bun, recorded in its provenance
. Build-time source/provenance and all
runtime notices ship with it. It needs no user-installed Node or Bun.

Private state defaults to `$XDG_CONFIG_HOME/mygs/steam` or `~/.config/mygs/steam`.
The helper receives this directory as `MYGS_STEAM_ROOT`; its session never borrows
the official client's credentials. Credential-free `library.json` and retained
`installed-library.json` feed discovery. Steam/Epic jobs share the persistent
`mygs-downloads` scheduler at the common configuration root.

Long-lived refresh tokens are stored in the desktop Secret Service through
`/usr/bin/secret-tool`; `session.json` version 2 contains account metadata and an
opaque credential reference only. Account metadata and consent status never unlock
or query the keyring. Explicit connection/sync/download and core preparation read
an already unlocked item over private pipes. Locked or missing keyrings fail closed,
without a plaintext fallback.

This protects credentials at rest, not against arbitrary code running as the same
OS user. Such code can access an unlocked Secret Service, app memory or other
applications' credentials. Wine's Z: mapping is unchanged; execution isolation is
a separate policy.


Update, Verify and Uninstall of MyGS-owned files require Steam to be closed.
Shared runtimes, scripts, symlink depots and overlapping files can remain
explicitly non-ready. The official client may start quietly outside the game's
process group; its account and services remain independent of the MyGS connection.

Purchasing is excluded.

`SteamStore` (`src/contract.rs`) puts this service behind the shared store contract
(`stores/contract`). It adapts `SteamService` and adds no Steam behaviour.
Sign-in maps the account notice, the QR or password choice, Steam Guard codes and
confirmations to contract steps; failures carry the shared contract codes of
`mygs_store_contract::codes`. The host registers it in `host_daemon/store_registry.rs`; Steam's
own status, game policy, pending cloud and runtime operations (`host_daemon/steam_control.rs`)
and the owned-library sync still call `SteamService`. `tests/contract.rs` runs the shared contract suite over a scripted helper and a
temporary Steam root.
