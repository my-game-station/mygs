# MyNav

[Cross-build the helper](../../docs/BUILDING.md#mynav)
and run it in the game's prefix without arguments. It reads combined controller
states from stdin and reports the foreground window, highlight rectangles and
diagnostics on stdout using [protocol 2](PROTOCOL.md). Closing stdin stops it.
The host follows the selected runtime's launcher policy for Windows launches and sends [highlights](STREAMSCOPE.md)
to Streamscope. Stock Xalia is the fallback when the binary is absent.
MyNav reads Xalia’s GUDL rule format
and ports its behaviour under the [MIT licence](LICENSE-Xalia).

The Rust library embeds Proton's [main.gudl](tests/fixtures/main.gudl).
Preserve its mixed line endings and [notices](tests/fixtures/NOTICE).
`gudl` parses selectors and expressions. `dom` evaluates declarations,
relationships, assignments and virtual children. `ui` and `input` handle
timers, controller bindings, targeting and scrolling. Time is supplied in
monotonic milliseconds. The Linux tests use fake controls and a manual clock.

The host runs `myguardian --mynav` in the game's controller view.
The guardian reads `MYGS_NAV_DIAGNOSTIC` and removes it from the game environment. The highlight socket
keeps Streamscope's `MYGS_STREAMSCOPE_HIGHLIGHT_SOCKET` interface.

## Provider integration

Implement [Provider](src/provider.rs) on the COM thread. Attach providers in
lookup order. Node 0 is the desktop. Populate children in navigation order
with `Dom::add` or `Dom::populate`. Use `Dom::remove` to retire a subtree.
Return `Undefined` to defer lookup. Queue notifications outside callbacks,
update the provider cache, then call `Ui::refresh_at` for a batch. Call `Ui::update`
on input and timer ticks. Call `Ui::foreground_changed` to release keys on
a window switch and `Ui::disconnect` when ending the session.

## HWND adapter

The [Win32 connection](src/native/hwnd/connection.rs) pumps out-of-context
WinEvents on the owning thread. Events coalesce into one dirty flag. The
next pass rebuilds a bounded snapshot and restores assignments by identity.
If the hook cannot be installed, the helper falls back to a 350 ms scan.
List and tree extended styles have a 500 ms poll. Trackbar line size has a
2 s poll. A changed result invalidates the snapshot.

[Control providers](src/native/hwnd/) decode roles and styles. The
[provider](src/native/hwnd/provider.rs) supplies window properties and
methods before the [child pass](src/native/hwnd/children.rs) evaluates
recursion choices. [Actions](src/native/hwnd/actions.rs) handle messages,
focus, selection, scrolling and value adjustments before input fallback.
The [command worker](src/native/hwnd/command_thread.rs) prioritizes user
requests over text queries and polls. COM references stay on the main thread.

[Common control buffers](src/native/hwnd/remote_process_memory.rs) use the
target process's pointer width. A timeout can leave a control using its
buffer. The helper leaves its 8 KiB page for process exit and waits five
seconds before retrying that control with a fresh page. At 64 outstanding
pages it waits for a recipient to exit before allocating again.

The adapter still merges accessibility records by rectangle. Reordering or
overlap can affect item identity. Windows-only tests use hidden controls.
Wine event delivery, cross-process access, DPI conversion and live launcher
parity still need a device check.

## Windows accessibility

The adapter walks the foreground window on a COM STA. WinEvents and UI
Automation property and structure events invalidate the snapshot. UIA event
registration and removal run on a separate MTA. Only window handles and a
dirty flag cross threads. The HWND and MSAA providers share one WinEvent hook.
Rules can request a 200 ms poll for state, location or UIA properties.
Explicit traversal changes take effect on the next scan. Each accessibility
walk stops at depth 32 or 2,048 entries. UIA runtime IDs and IA2 unique IDs
preserve identity across snapshots where available. Controls without stable
IDs can still change identity when reordered.

The following names come from the three Win32 providers in Xalia 499fcfc.
The tables in the linked files give the role and state predicates.

| Provider | GUDL names |
| --- | --- |
| [MSAA](src/native/msaa.rs) | `is_msaa_element`, `msaa_role`, `msaa_state` (integer), `msaa_state_names`, `msaa_name`, `msaa_x`, `msaa_y`, `msaa_width`, `msaa_height`, `msaa_default_action`, `msaa_do_default_action` |
| [IAccessible2](src/native/accessible2.rs) | `is_accessible2_element`, `ia2_role` |
| [UI Automation](src/native/uia.rs) | `is_uia_element`, `is_uia_fragment`, `uia_automation_id`, `uia_class_name`, `uia_control_type`, `uia_framework_id`, `uia_is_enabled`, `uia_is_offscreen`, `uia_x`, `uia_y`, `uia_width`, `uia_height` |

Aliases include `role`, `control_type`, `name`, `enabled`, `disabled`, `visible`,
`offscreen`, `x`, `y`, `width`, `height`, `default_action`, `do_default_action`,
`automation_id`, `class_name` and `framework_id`. Children inherit the owning
window's handle, element, thread and process properties. The `recurse_method`
values are `msaa`, `msaa_enum`, `msaa_child`, `msaa_navigate` and `uia`.
`poll_msaa_location` and `poll_msaa_state` control polling. Xalia uses
`msaa_location` and `uia_bounding_rectangle` as internal change notifications.
Here the scan refreshes the four coordinates together.

Additional rule support includes `msaa_value`, `acc2_toolkit_name`, `toolkit`,
`acc2_toolkit_version`, `acc2_app_name`, `acc2_app_version`, `ia2_attributes`,
`ia2_attribute("tag")`, `ia2_relations` and `ia2_relation("labelledBy", 0)`.
Only targets in the current snapshot with IA2 IDs can be resolved.
UIA exposes name, focus, orientation, selection, toggle, expansion and value
properties. Actions include `uia_invoke`, `uia_toggle`, `uia_select`,
`uia_expand`, `uia_collapse`, `set_focus`, `set_value`, `adjust_value` and
`uia_adjust_scroll_container`. Target movement tries ScrollItem before
scrolling a containing view. Missing UIA interfaces leave MSAA available.

The application fixtures check synthetic trees. Live parity with Xalia on
Wine Wayland and X11 remains unverified.

## Windows tests

Use the [cross-build environment](../../docs/BUILDING.md#mynav)
with a disposable prefix and an isolated graphical display for Wine. The HWND
tests use hidden fixtures. Never use a game prefix.

```sh
export WINEPREFIX=$(mktemp -d)
export CARGO_TARGET_X86_64_PC_WINDOWS_GNULLVM_RUNNER=wine
cargo test --locked -p mss-mynav --target x86_64-pc-windows-gnullvm -- --test-threads=1
```
