# MyGS engineering standards

How MyGS code is organised, written and tested. See [architecture](ARCHITECTURE.md)
for ownership and interfaces, [design](design.md) for UI rules and [building](BUILDING.md)
for the commands.

## 1. Organisation

- Code goes by purpose at the repository root: `host/`, `mss/` (streaming crates only), `input/`, `platform/`, `core/`, `stores/<store>/`, `apps/`, `bridge/`, `packaging/`, `tools/`, `dependencies/`. No per-crate wrapper folders.
- Run `cargo build --release` and `cargo test --workspace --no-fail-fast` at the root.
  The desktop app (`apps/desktop-native/`) is a separate workspace.
  Use Bun for the Steam helper.
- **Dependency direction:** clients depend on the host's interfaces, never on its internals. `host/` depends on `stores/`, `platform/` and `core/`. `stores/` depend on `platform/` and `core/`. `platform/` and `core/` never depend on `stores/` or `host/`. Store-specific code lives only in `stores/<store>/`; shared crates contain no store names or store checks.
- **Business logic belongs in the host.** Clients present, navigate and collect input. A rule needed by two clients is in the host.
- **File size:** a file over about 1,000 lines is split by responsibility when it is next changed substantially. Edit large files with targeted changes, never by rewriting them whole.
- **Shared helpers:** filesystem safety (private directories, link checks, atomic writes), JSON persistence, process supervision and logging exist once, in the crate that owns the concern, and are reused.

Keep bridge dispatch in `bridge/src/bridge/` (crate `mygs-bridge`) and desktop view models
in `apps/desktop-native/src/state/`, free of iced types.
The store registry lives in `host/src/host_daemon/store_registry.rs`.

## 2. Errors

- Errors cross process and module boundaries as **typed categories** with a stable code: temporary, account, storage, integrity, unsupported, conflict, cancelled, internal. The user-facing message is chosen from the code, not parsed from text.
- Inside a crate, `anyhow` with context is fine; at a boundary the error is converted to its category.
- Never discard the cause of an error. If an error is turned into a friendly message, the original is logged (redacted) at the same point.
- Temporary failures are retried by the component that owns the operation, with bounded backoff, before reaching the user.
- A failure is reported once, by the owner of the operation, as the notification kind in [design.md](design.md) section 6.

Use `mygs_store_contract::codes` for shared error codes and keep the desktop's
code-to-message mapping covered by its tests.

## 3. Logging

- Every MyGS process writes through the shared log helper: one line per event, RFC 3339 UTC timestamp with milliseconds, process and pid, component, message; at most 4 KiB per line; one write per line.
- Child-process stderr is captured, bounded and redacted, never sent to `/dev/null` for helpers MyGS manages.
- Never log credentials, tokens, pairing secrets or full environments. Account ids appear only as short hashes. Redaction is a shared function with tests.
- Launches and long operations log stage timings with a correlation id.
- Logging failure never stops a launch or a download.
- Diagnostic export remains allowlisted and never includes log lines. The one way to log lines from outside is `log_report.rs`: paired devices only, redacted again, without paths.

## 4. Configuration and state

- Durable state has one owner ([ARCHITECTURE.md](ARCHITECTURE.md) section 2) and one file format with a version field. Writes are atomic (temporary file, fsync, rename, directory fsync).
- Files that hold private state are created 0600 in 0700 directories; links and foreign owners are refused.
- Secrets live in the Secret Service, never in configuration files.
- Define standard settings in `core/src/settings_registry.rs`. Generate
  Android's `RegistryDefaults.kt` and the bundled Settings pages with `MYGS_WRITE_SETTINGS_DEFINITIONS=1 cargo test
  --manifest-path bridge/Cargo.toml --lib`. Extension pages declare
  support and permitted values. The host resolves stored standard values.
- Migrations are idempotent, keep the source until the result is verified, and are tested with real fixtures from the previous format.
- Paths come from explicit inputs (configuration roots passed in), not from the process environment deep inside a module, so tests can isolate them.
- Home and XDG directories come only from `mygs_library::home::get()`, never from `HOME` or `XDG_*` read elsewhere (`core/tests/env_reads.rs`). Tests pin it with `home::pin` before anything resolves a path, and give child processes the pinned directories.

## 5. Processes

- Child processes start with argument arrays, never shell strings; inputs that reach a command line are validated.
- Every child has an owner that supervises it, drains its pipes and guarantees teardown (process groups, parent-death signal). Never kill by process name.
- Workers keep no state that is not in the coordinator's records; stopping a worker at any time loses nothing.
- Credentials are passed over stdin or private pipes, never on command lines or in environment variables visible to games.

## 6. Interfaces

- Version host interfaces. Make new fields optional and gate new behaviour by
  capability where needed. The paired permission allowlist is in `mss/transport/src/feature.rs`.
- The desktop calls the bridge in process. Add operations to `ACTIONS` in
  `bridge/src/lib.rs` and route them through the bridge dispatch.
- Owner-only actions are checked on the host, never only in a client.
- Paired devices get only what their permission allows; never host paths or raw internal errors.
- New behaviour that affects a store goes through the store contract ([ARCHITECTURE.md](ARCHITECTURE.md) section 6), not a store-specific bridge command.

## 7. Testing

- Every non-trivial behaviour has at least one automated test that fails if it breaks.
- Tests are hermetic: no dependence on the real home directory, `TMPDIR`, installed games, network or time of day. Fixtures are passed in explicitly.
- Rust unit tests live beside the code and integration tests in each crate's
  `tests/`. Run the desktop app's own `cargo test` (its workspace), `bun test`
  and `bun run check` for the Steam helper, and the affected Gradle
  `testDebugUnitTest` tasks for Android.
- UI behaviour (focus, navigation, dialogs) is tested headless on the iced app's tiny-skia renderer, driving the same navigation entry point the controller uses. Verification scripts are kept passing or marked with the hardware they need.
- Hardware-only tests are `#[ignore = "<hardware>"]`, the reason naming the hardware.
- A failure is not called pre-existing without comparing against the base (a scratch worktree, never `git stash`).
- Test and debug hooks and test-only logging sit behind a build-time switch that is off by default. Android: the Gradle property `-PmygsTestHooks=true` sets `BuildConfig.TEST_HOOKS` in the phone and TV apps; development builds may pass it, release builds do not. The stream test receivers (`app.mygs.phone.STREAM_MATRIX`, `app.mygs.receiver.STREAM_MATRIX`) and the join-by-address receivers (`app.mygs.phone.GROUP_ASK`, `app.mygs.receiver.GROUP_ASK`) exist only with it, and so does the pairing cards' PNG renderer (`JoinPanelShots`, Robolectric, in each app's `src/testHooks/`). Streamscope: the Meson option `mygs_test_hooks` (default `false`), set by `dependencies/gamescope-pts/build.py --test-hooks` and recorded as `test_hooks` in the build manifest; it adds diagnostic logging such as the held release-point report.
- Real-device and gameplay evidence is recorded separately from automated results, naming the device, build and what was not tested.

### Frame budget of the desktop app

Run it from the repository root. It drives the real app with fixture
replies on an offscreen 1280 × 820 hardware target.

```sh
cargo build --locked --release --manifest-path apps/desktop-native/Cargo.toml \
  --features frame-benchmark
FRAME_GUARD=1 apps/desktop-native/target/release/mygs --frame-benchmark
```

It prints p50, p95 and the maximum in milliseconds at 60 and 120 Hz: input, widget tree, layout,
draw commands and wgpu submission, without the wait for the GPU, window presentation or host calls.
The guard fails when p95 exceeds 80% of a refresh interval, a frame exceeds 125%, or a settled
screen keeps redrawing. The `grid-real-art` scenarios are capped at 16.6 and 8.3 ms.
`FRAME_SCENARIO` picks one scenario, `FRAME_CYCLES` the number of measured cycles.

`MYGS_FRAME_LOG=1` makes the desktop app log each transition's first redraw and redraw intervals in
milliseconds.

## 8. Formatting and lint

- `cargo fmt` and `cargo clippy --all-targets -- -D warnings`, in the root and the desktop workspace.
- Files a change touches must not add warnings or formatting differences. Existing debt is reduced when a file is changed substantially, never in unrelated commits.

## 9. Dependencies

- Prefer the standard library, then an existing workspace dependency, then a new one. A new dependency needs a reason in its commit and an entry in [DEPENDENCIES.md](DEPENDENCIES.md).
- External tools and runtimes MyGS downloads or bundles (Legendary, Proton, the Valve core, the Steam helper's packages, the .NET 10 SDK that builds the Valve core through `dependencies/dotnet/fetch.py`) are pinned by version and verified by hash before use.
- Licences: new MyGS code is MIT; GPL code is never copied or translated into MIT parts; references to GPL methods are noted in the commit or document.

## 10. Extending MyGS

- **A new store:** a `stores/<store>/` crate implementing the store contract; no new top-level settings, screens, bridge commands or job formats.
- **A new emulator:** an extension following the [extension standard](extensions/STANDARD.md); never code in this repository.
- **A new setting:** first ask whether MyGS can decide it automatically; if not, define it once with its scope, place it per [design.md](design.md) section 5, and add it to settings search.
- **A new notification:** choose its kind per [design.md](design.md) section 6; routine states are status, not notifications.
- **A new screen or control:** use the shared UI components; if none fits, extend the component library rather than adding a one-off.
- **A change of behaviour** updates [what MyGS does](FEATURES.md) in the same change.
