# Local host control

`myhost host` owns these commands. The desktop app uses the private same-user
`$XDG_RUNTIME_DIR/mygs-host/control.sock`, never a remote feature call. Send one
newline-terminated JSON request. Read the JSON reply header, then exactly its
`length` body bytes. Bodies below are JSON. Failure is `{"ok":false,"error":"..."}`, or
a typed error (see Typed errors in `bridge/API.md`). This page covers a few families;
the op list is `host/src/host_daemon/control.rs::handle` and its `*_control.rs` modules.

The app starts `myhost host` itself (next to the app, else
`~/.local/opt/mygs/libexec/myhost`; `MYGS_HOST_BINARY` overrides) and stops it with
`{"type":"shutdown"}`.

`stop-after-game` queues shutdown after the current game's ownership cleanup and
refuses new launches meanwhile. `cancel-stop-after-game` cancels it without
interrupting the current game. `status` exposes `stop_after_game`,
`running_game_id` and `playing_device`; these describe local hosting, independently
of a remote Activity page. The desktop checks the control socket peer PID against
its owned child before stopping it.

## Emulators

Emulators are extensions installed on this device. The old
`get-emulator-preferences`, `set-emulator-preferences`, `get-additional-content`
and `check-emulator-update` ops are gone (`unknown-request`).

- `extensions.list` returns `extensions`: `id`, `name`, `version`, `license`,
  `status` (`ready` or `error`) and `schema` (the adapter's `settings.schema`
  fields). Paired devices read the same list, without setting values, from
  `GET /mygs/v1/extensions`.
- `extensions.inspect {url}` reads a repository URL on GitHub, GitLab, Bitbucket or a
  Forgejo or Gitea server and returns `summary` (repository, commit, id, name, version,
  license, and the release package with its SHA-256, the recomp asset and programs, or the
  exact build and stage commands) and `runs_as_user: true`. Nothing is installed.
- `extensions.install {url, commit, confirm_runs_as_user: true}` installs what was
  inspected. It fails without the confirmation and when the repository moved to
  another commit since `inspect`.
- `extensions.remove {id}` removes the package from this device and keeps its
  data folder. It is refused while a game owns the host.
- `extensions.releases`, `extensions.install_release`, `extensions.set_channel`,
  `extensions.skip_update`, `extensions.check_updates`, `extensions.rollback` and
  `extensions.set_enabled` handle updates from the manifest's `[[channels]]`.
- `page.get {game|extension}`, `page.set {game|extension, section, revision, values}`
  and `page.run {game|extension, item}` read, write and run the page the adapter
  describes. The app draws it; the removed `extensions.actions`,
  `extensions.run_action` and `extensions.settings.*` ops are gone.

The app exports an emulator's configuration as
`{"extension": id, "values": {...}}` and imports it through `page.set`.

## Local play

`{"type":"start-local-game","game":"<game id>"}` launches any library game on this
host: store games through their store's launch route, extension games through the
adapter, local games directly, each under the game's guardian. Optional fields:
`stream_target`, `launch_action`, `runtime_runner_id`, `preparation_progress`,
`take_over` and `take_over_from`; any other field is refused. The response waits for
the guardian's spawned event. `stop-game` waits for owned guardian cleanup. One game per
host: a held host is refused with `host-busy`. Library entries report `local_running`.

## Storage cleanup

`{"type":"storage.sweep","dry":true}` reports what an automatic cleanup pass would
remove; `"dry":false` runs one pass now. Refused with `host-busy` while a game or stream
is active (and a real pass while the clock is not synchronised), and `sweep-running` while a pass runs.
