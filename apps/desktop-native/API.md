# Native desktop process lifecycle

The same executable starts the launcher or its windowless tray. The default
instance and the standalone instance have distinct locks and session bus names.
Each role holds its own exclusive `flock` in `XDG_RUNTIME_DIR` until it exits.
A missing or relative runtime directory or a lock that cannot be opened prevents
startup. The launcher and tray use the same lock names as their Tauri counterparts.

| Invocation | Effect |
| --- | --- |
| No flags | Open or raise the launcher. A new launcher starts the tray with `--tray --from-app` if needed and handles host startup itself. |
| `--notification <id>` | Open Notifications after bootstrap and focus the matching row if available. |
| `--tray`, `--start-minimized` | Start the tray and host without a window. A duplicate tray start does nothing. |
| `--overlay` | Route to the tray. Toggle the live overlay during local play. |
| `--quit` | Request launcher exit through the settings check. Leave the tray and host running. |
| `--tray --quit` | Exit MyGS. Wait for the launcher to close before stopping the host and exiting the tray. |

For a second start, the native client calls `app.mygs.Instance1.Forward` on
`/app/mygs/Instance` at the role's application ID with the suffix `.Instance`.
The command is `raise`, `notification:<id>`, `quit` or `overlay`. A primary can
run without the bus name, but forwarding then fails. The native client cannot
forward to Tauri's single-instance plugin.

## Script results

Both quit forms check an existing lock before starting any window or tray.

- A free lock prints `No running MyGS instance.` and returns 0.
- A held lock requires forwarding and observed lock release. On release the
  command prints `MyGS shutdown confirmed.` and returns 0.
- A missing or inaccessible lock, forwarding failure or timeout returns 1 and
  logs the cause. No replacement lock is created. Forwarding and lock release
  share one deadline. Native forwarding is bounded to five seconds.
  The overall limit is 45 seconds for
  the launcher and 45 seconds plus the host stop budget and 15 seconds for
  the tray. An unanswered dialog can make the command time out.

## Closing and local play

Closing the window runs the same app-only exit checks as `--quit`, with or
without a tray. On both X11 and Wayland the launcher process exits and the
host and tray stay running. Open in the tray or the desktop entry starts a
fresh launcher if needed. A second launch forwards Raise to a running window.

Raise queries the window's minimized state. On X11, a minimized window
gets `XMapRaised` and `XFlush` on winit's existing display before iced
requests activation with `minimize(false)`. In winit 0.30.13 that call
sends `_NET_ACTIVE_WINDOW` even if the window manager still reports an
iconic window. It does not map the window itself. An already restored
window only needs a focus request. Neither path changes fullscreen.
The window manager decides whether to grant focus.

On Wayland, winit reports no minimized state and cannot unminimize.
Raise requests informational attention where the compositor supports
xdg-activation. Forwarding supplies no activation token for focus, so the
owner may need to select the window in the compositor.

The controller loan watcher, removal poll and activity report run only for
the lifetime of the launcher. The removal poll always receives visible=true.
Exit waits up to three seconds for settings writes. A failed or unfinished
write opens the unsaved-exit dialog. Exit never asks about Cloud. App-only
exit leaves Cloud recovery, upload retries and environment preparation running
on the host. Only Exit MyGS refuses to interrupt that work
(`management-active`, conflict). A host stop failure returns
`host-shutdown-failed` (temporary).

The tray publishes its icon registration in a private runtime file after
ksni registers with the watcher, including a watcher that starts late.
Diagnostics and close handling report a visible tray only while both the
registration and tray process are live.
The tray lock alone only establishes that the tray process is running.

The tray handles Exit MyGS from the menu, a forwarded quit or SIGTERM. If the launcher stays
open or host shutdown fails, the tray stays available for another attempt.
Exit MyGS cancels polling and excludes launcher startup from the app check
through tray exit. An inaccessible launcher lock refuses shutdown. A concurrent
launcher logs its refusal and exits. Icon startup, hosting changes and host startup
run independently of quit handling. Icon shutdown and runtime teardown each
have a one-second limit.

The launcher stays open while a game plays. The tray checks every five
seconds and shows notifications only while the launcher is closed.

## Live overlay

The CLI and shortcut both use the tray's Overlay command. The tray starts a
single child of the same executable with the private `--live-overlay-window`
argument. It owns the writer of the child's stdin pipe. A second press closes
that pipe, waits up to one second and terminates that child if needed. Loss of
the tray also closes the pipe. The tray reaps an independent close or crash.
The child never claims a launcher lock or starts a host.

The child runs an iced daemon. A positive local running status with an id
opens a fixed, undecorated 480 × 520 logical pixel window on Resume. An
unreachable host shows a retrying error. A negative status exits without
opening a window. Resume, B, Escape, window close or the end of play exits
the child. The window manager chooses the next active surface. The shared
overlay pad reader runs only for focused navigation. A change of game id or
generation clears the rows and pending edits before reloading.

Only `settings.get` (saved settings), `settings.resolve`, `settings.set`,
`status`, `page.get`, `session.settings.apply`, `receiver.status` and
`app.pick-file` cross the overlay bridge. Page buttons cannot run actions.
No generic bridge dispatcher is exposed to the served page.

### Window manager limits

- X11 uses a hidden, managed window. Before mapping it sets the EWMH Skip
  Taskbar and Above hints and requests the centre of the RandR monitor with
  the largest intersection with the active window. It falls back to the
  pointer if the active window is unknown. An active window other than the
  game can therefore select a different monitor. Without RandR 1.5 the window
  manager chooses placement. Focus is requested on show. The manager can
  override any request, especially for exclusive fullscreen.
- On native Wayland, [iced 0.14](https://docs.rs/iced/0.14.0/iced/window/struct.Settings.html)
  and [winit 0.30.13](https://docs.rs/winit/0.30.13/winit/window/struct.Window.html)
  use a normal toplevel. Positioning, forcing focus, hiding an existing
  surface, skipping the taskbar and keeping it above fullscreen are unavailable
  through this interface. The tray forwards no activation token. The compositor
  chooses the output, stacking, task list and activation. Destruction dismisses
  the surface. On KDE a [KWin rule](https://docs.kde.org/stable_kf6/en/kwin/kcontrol/windowspecific/attributes.html)
  can match the exact title `MyGS Live Overlay` for Keep Above, Skip Taskbar
  and placement. GNOME does not use KWin rules. Users may need to select or
  move the window. MyGS changes no desktop rules and never forces XWayland.
