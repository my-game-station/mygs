# External compatibility runtimes

Independent MIT management code for Windows launch construction, game
environments, installer journals and explicit compatibility-tool setup. Packages
include GE-Proton, Wine-GE, UMU, DXVK, VKD3D-Proton and the supported Steam Linux
Runtime variants. Downloaded executables and DLLs retain their upstream licences.
No upstream installation script or implementation is imported into MyGS.

`RuntimeManager` lists verified upstream releases and installs private versions
side by side. GitHub packages require an asset SHA-256 digest or matching published
SHA-512 checksum. Valve support packages use a concrete build directory and its
published `SHA256SUMS`. Archives are checked before extraction and publication;
installation does not replace an existing version. UI operations accept catalogue
kind/version identities, never arbitrary URLs or shell commands.

Call `initialize()` when the management service starts. Durable `tool_jobs()` use
the shared download scheduler's `tools` source, including manual pauses, gaming
holds and oldest-active preemption. A revoked transfer is stopped and reaped before
its slot is acknowledged. Partial bytes remain available for an explicit retry,
are bound to the release identity and are checked before use. Automatic updates
require the shared opt-in and do not retry a failed version without user action.

UMU receives an explicit Proton directory and `UMU_RUNTIME_UPDATE=0`. Its declared
support runtime must already be installed; Play cannot bootstrap an unqueued
download. Managed support packages are verified with their `pv-verify` before
publication. UMU itself must pass a bounded `--help` check with temporary HOME/XDG
roots and user Python packages disabled.

`EnvironmentStore` keeps small private records in the configuration root and
prefixes in the data root. Adoption is explicit and retains the original prefix.
Removing a record never removes prefix data. Game, installer, component and
migration leases are durable and include PID/birth identity. Owner death does not
clear a lease automatically. The host guardian owns acquisition, transfer and
release after descendant cleanup.

`LaunchRecipe` is intentionally neither serializable nor printable with `Debug`:
provider arguments and environment values can carry short-lived credentials.
`InstallerStore` records EXE/MSI operations and uses the same Windows resolver;
the host owns processes. Successful installer exit leads to explicit executable
selection, never automatic registration of the setup executable.

Graphics packages remain immutable. Plain-Wine application verifies both the
package architecture and prefix architecture, rejects unowned DLL conflicts,
backs up recognized originals, and journals each replacement. Interrupted changes
block Play until explicit recovery. Recovery touches only this operation's DLLs
and configuration; changed user files and newer saves are retained. DLL overrides
are applied in the launch environment instead of modifying global Wine settings.
Separate graphics overrides are rejected for Proton and Steam-owned prefixes.

Runner-family migration currently has durable lease/state records only. It does
not yet implement a prefix backup transaction or authorize a runner-family change.
The host preparation layer must provide that migration workflow before presenting
it as a supported operation.

Run the local
archive/removal/release-selection fixtures with `cargo test -p mygs-runners`.
Component, queue, lease and support-runtime tests use fixtures; those results do not
establish real game or hardware behavior.

Upstreams:

- [Legendary](https://github.com/legendary-gl/legendary)
- [GE-Proton](https://github.com/GloriousEggroll/proton-ge-custom)
- [Wine-GE](https://github.com/GloriousEggroll/wine-ge-custom)
- [UMU](https://github.com/Open-Wine-Components/umu-launcher)
- [UMU runtime controls](https://github.com/Open-Wine-Components/umu-launcher/blob/main/docs/umu.1.scd)
- [DXVK](https://github.com/doitsujin/dxvk)
- [VKD3D-Proton](https://github.com/HansKristian-Work/vkd3d-proton)
- [Valve runtime packages](https://repo.steampowered.com/steamrt3/images/)
