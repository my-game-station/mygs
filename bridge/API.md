# Desktop bridge

MIT. The desktop app calls `mygs_bridge::bridge::dispatch(operation, payload)` in process. Errors return a readable string, or a typed failure (see Typed errors). No shell commands or persisted credentials are returned to the UI. Sign-in inputs cross only local IPC; session tokens never enter UI state. `hostId` is `local` or a saved profile ID.

This page documents the bridge's own behaviour for the main operations. The full list is
`ACTIONS` (see Action registry); most other operations forward to the host's control op of
the same family.

| Operation | Payload | Result |
| --- | --- | --- |
| app.sound | {notes:[{frequency,end?,delay,duration,level}],volume} | {ok:true}; bounded synthesized UI cue on a persistent native PulseAudio stream |
| bootstrap | {} | {profiles,settings,receiver:{running},localAvailable}; `profiles` is null when the host did not say who is in the group |
| library | {hostId} | {games:[{id,title,source,hostId,online,…}],online,error?}; cached on failure |
| status / metrics | {hostId} | native status / feature metrics JSON |
| devices.stream.get | {hostId,id?} | the host's reply `{ok,values,fields}`: this device's per-device stream overrides and their setting definitions; `id` (a paired device) is used only for `hostId` local, through the owner socket; a saved host gets `device_stream_get` with an 8 s timeout |
| devices.stream.set | {hostId,id?,values} | same shape as devices.stream.get; a `null` value removes that override; a saved host gets `device_stream_set` |
| devices.connection.test | {hostId} | saved host only: `{ok:true,report}` (`highest_clean_mbps`, `jitter_ms`, `steps`, `suggestion.settings`) or `{ok:false,reason}` (`stream-live`, `connection-test-busy`, ...); rejects when the host lacks `connection-test-v1` or cannot be reached |
| feature | {hostId,method,path,body?,if_none_match?} | feature JSON, or {dataUrl,etag} for images |
| profiles.list | {} | profile array |
| profiles.rename | {id,name} | {ok,id,name}; renames a saved host only; the name is cleaned like a host device name (format and control characters dropped, whitespace runs one space), then must be 1 to 64 bytes ("Use 1 to 64 characters."); `name` is the stored name; address, credential and trust links stay |
| group.status | {} | the group, its members with online state and `color` (`#rrggbb`, null for the only one of its kind), this device, waiting requests, a leave in the outbox; read from files while hosting is off |
| group.nearby | {} | alone devices and groups on the home network |
| group.ask | {device} | asks that device (alone, or a member of a group) to join; answers at once and the request runs in the host; the two digits come back through `group.status` |
| group.invite | {device} | a member invites an alone device |
| group.cancel | {request} | withdraws this device's own request |
| group.decide | {request,pick,group_name?} | the approving side's pick; `group_name` is asked when both devices were alone |
| group.leave | {} | signs `leave`; the device is alone at once and the leave waits in the outbox |
| group.remove | {device} | signs `remove` for another member |
| group.rename / device.rename | {name} | renames the group (any member) or this device only |
| profiles.wake | {id} | {online}; sends Wake-on-LAN to a saved host's remembered interfaces, then polls its status for up to a minute; `online:false` when it never answers; fails with "Device access removed." or "No Wake-on-LAN address." |
| settings.get / settings.save | {} / {settings} | saved local UI preferences; merges keys |
| hosting.get | {} | the local host's preferences (`get-preferences`) |
| control | {type,…} | allowlisted local owner RPC (see `host/CONTROL_API.md` for emulator controls) |
| receiver.start | {hostId,gameId,resume?,options?} | {ok:true,pid}; remote native playback, local uses start-local-game |
| receiver.disconnect | {} | {ok:true}; stop this app's receiver, leave host grace policy |
| session.close | {hostId} | authenticated close acknowledgement |
| receiver.status | {} | {running} |
| configuration.export | {id,path} | writes the extension page's device and machine values (`{extension, values}`) to a new owner-only file |
| configuration.import | {id,path} | validates the owner-only snapshot, then `page.set` per page section holding its keys; keys not on the page are skipped |
| discovery | {} | discovery array |
| receiver.start (removed) | | when `myclient` exits with 78 (the host refused this device as `removed` or `not-member`) the error starts with `device-revoked:` and the app clears its group |
| backend.start / backend.stop | {} / {afterGame?:boolean} | {ok:true,stop_after_game?}; only stop owned backend, Start cancels a pending stop |
| app.update-check | {channel} | {version,page,inPlace} for a newer release, else {}. `inPlace`: the release has a file for the way this MyGS was installed |
| app.update-install | {version} | {ok:true} once it is installed or ready for the restart. Errors are codes (`update-download-failed`, `update-damaged`, `update-save-failed`, `update-not-allowed`, `update-no-permission`, `update-install-failed`, `update-failed`) |
| app.update-status | {} | {step:"download",percent?} or {step:"install"} while an install runs, else null |
| app.update-restart | {} | {ok:true}; quits MyGS with its tray and host and starts the new version. Refused with `update-game-runs`, `update-downloads-run`, `management-active` or `update-restart-failed` |
| shutdown | {} | {ok:true}; terminate owned receiver/backend with acknowledged exit |

`bridge::play::watch()` (not an action) keeps control `{"type":"play.watch"}` open: the host writes one snapshot line `{"playing":[{"hostId":"local"|<member device id>,"gameId","device","deviceId","yours","state":"starting"|"playing"}]}` at once and one full line per change, with no header, until the bridge closes. The stream yields each snapshot; while the host is unreachable it yields nothing and connects again after 1 s.

The `group.*` actions go to the control socket as they are (`bridge::group`); owner-only, same user. The bridge also uses three control ops that are not in `ACTIONS`: `group.device-key` (this device's key, held in memory only), `group.peer {device}` (certificate, hints and reach key for one member) and `group.sync {device}`. A connection to a member uses mutual TLS with that key and ALPN `mygs/2`; a `not-member` verdict makes the bridge ask `group.sync` and retry once. Every
connection to a saved host goes through `mss_transport::reach::find` (`bridge/remote.rs`): the saved endpoint, the
addresses the host reported (`reach`), its Tailscale names (`reach_names`) and the LAN
search by this hour's and the previous hour's rotating find name, all within 6 s. After a
miss it asks the other saved hosts what they last saw (`GET /mygs/v1/reach/<fingerprint>`,
1.5 s each). Every answer must prove the pinned certificate. A found address replaces a
saved address endpoint; a saved name stays. The LAN is not searched again within a minute
of a miss unless this device's addresses changed.

## Store operations

Accounts, libraries and installs of every store go to the host as `store.*` with the
store's id (`bridge/stores.rs` `store_dispatch`; the host's `store_ops.rs`). The desktop
names no store: what it shows comes from `store.list`, `store.account` and the store's
`SignInStep`s. They accept only an absent or `local` hostId, except `store.install`,
which goes to a paired host's install route (`POST /mygs/v1/jobs/install {store,id,location?}`).

| Operation | Payload | Result |
| --- | --- | --- |
| store.list | {} | {stores:[{identity:{id,name,icon},capabilities:{supported,cloud},source}]}; `source` is the library source of the store's games |
| store.account | {store} | {state:signed_out\|connected\|expired\|offline\|unavailable,name?,avatar?,message?,synced_at?} |
| store.sign-in | {store,input} | the next `SignInStep` (`notice` with `link?`, `choose`, `web_page`, `qr`, `password`, `code` with `prompt?`/`label?`, `waiting`, `done`); 120 s limit |
| store.sign-out | {store} | {}; the app adds `clientPlaying` (starting or receiving a game), which a store that needs an idle host refuses; an open web sign-in window closes first |
| store.library / store.sync | {store} | the store's games / {} |
| store.install / update / verify / repair / uninstall / import | {store,game,location?,platform?,source?} | {id,kind,store,game,title,phase}; the host queue applies the store's own limit and refusals |
| page.get | {hostId,game or extension or store} | the viewer's page description. Store-wide pages are local owner only |
| page.set | {hostId,game or extension or store,section,revision,values} | the refreshed description after a section write |
| page.run | {hostId,game or extension or store,item} | the refreshed description and an optional message. A paired device can run the game buttons its host permits. The bridge checks the owner description before opening the official Steam client for an advertised desktop command |
| store.web-sign-in.start | {store,name} | sign-in window attempt {id,state,expires_at,error}; the bridge asks the host for the `web_page` step and opens it |
| store.web-sign-in.status / .cancel | {id} | the attempt / cancel and drain it |

A `web_page` step's window may go only where its `navigation` says (the page's own HTTPS
origins, any public HTTPS host when `public_https`, popups on `popup_domains`). The window
intercepts the step's `finish_prefix` address before navigation and hands it, once, to the
host as `store.sign-in {input:{input:"web_page",finish_url}}`, then polls `continue` until
`done`. Attempt states are waiting, exchanging, connected, failed, cancelled and expired;
they never carry the finish address. The main window uses WebKitGTK's standard user
agent. The shared bridge still contains two Epic-specific return helpers that run on
the page's own origins (`bridge/src/web_sign_in/mod.rs`).

Steam-specific launch and owner operations retain their names, including
`steam.status`, `steam.game-policy.save`, `steam.cloud.*`,
`steam.runtime.*` and `steam.native-saves.*`. Store settings, languages, tools and
installed copies come from the page descriptions.

Epic operations run in the host through the packaged Legendary helper. Credentials,
login codes, launch recipes and downloads never cross a paired-host route.

| Operation | Payload | Result |
| --- | --- | --- |
| compatibility.runtime-releases | {kind} | {releases}; verified upstream packages |
| compatibility.runtime-install | {kind,version} | download job |
| compatibility.runtime-jobs | {} | {jobs,installed} |
| compatibility.runtime-remove | {id} | {ok:true}; refuses configured or running runtimes |

Library entries use `source: "epicgames"`, `source_id: <app_name>` and SHA-256 of
`epicgames:<app_name>` as their stable game ID. Owned, uninstalled titles stay in
the library with `launch_ready:false`. Legendary is packaged with MyGS; the desktop
refuses its manual install/update/removal operations. External runtimes retain their
upstream licenses.

Steam operations also accept only an absent or `local` hostId. Rust supervises
the packaged `mygs-steam-helper` with bounded newline-delimited JSON stdin/stdout;
credentials and tokens never cross a paired-host route or appear in results,
arguments or diagnostics. Default private state is `$XDG_CONFIG_HOME/mygs/steam`
or `~/.config/mygs/steam`. The helper uses that root through `MYGS_STEAM_ROOT`.
Its session belongs to MyGS and never imports the official client's credentials.

| Operation | Payload | Result |
| --- | --- | --- |
| steam.status | {} | {available,authenticated,session_saved,needs_sign_in,steam_id,display_name,error,playing_account?,library_paths}; the launch compares the playing account |
| downloads.activity | {gaming:boolean} | {ok:true,activity_pending?}; combines receiver activity with host/game state |

Steam signs in through `store.sign-in`: a notice (consent, with the Steam Subscriber
Agreement link) once per notice version, then QR (default) or password, a Steam Guard
`code` (the store's `prompt` and `label`) or a `waiting` confirmation. Connected means a
current authenticated network session with populated ownership, not just a saved token.
A saved session that is not connected is `offline` and reconnects on its own.

Store jobs are host job records (`jobs.list`) keyed `<store>:<game>`. The persisted scheduler is shared by both stores at the common
`mygs` configuration root: parallelDownloads is 1–32, default 3; gaming pause
is on by default, automatic updates off. New user requests preempt the oldest
active job after it checkpoints. Automatic updates wait for a slot. Automatically
paused jobs resume FIFO only after every hold clears; manual pauses remain.

`steam.status.library_paths` lists discovered registered storage. Install accepts
a library root or a path under `steamapps/common`; prefer registered locations.
Steam-owned existing installations expose an empty `install_capabilities` array
and Manage in Steam. MyGS-owned installations expose Update, Verify and Uninstall,
which require Steam to be closed. Root/per-installation mutation locks and
publication recovery guards prevent launch during writes. Verify checks the
installed build rather than opting into an update. Uninstall preserves modified
files, saves, prefixes and unrelated content.

Credential-free Steam catalogue/cache entries reconcile with installed manifests
using the stable `steam:<appid>` identity (SHA-256 for host IDs). Safe native or
Proton launch recipes can be built from ready metadata; unresolved scripts,
shared runtimes or unsupported depot layouts remain non-ready. The official
client can start quietly in its own process group without changing its account.
A verified `playing_account` can trigger a brief different-account notice; unknown
identity stays null and no notice delays Play or takes focus. Runtime metadata
does not establish Cloud, achievement or Steam Input compatibility.

Public Steam CDN artwork is a credential-free fallback behind the host image
route and cache. The UI requests viewport covers with at most two requests in
flight; catalogue sync does not fetch every cover. See the
[helper protocol](../stores/steam/helper/README.md) for package provenance,
exact helper wire format and real account/game acceptance limits.

Receiver options are checked by `receiver_args` (`bridge/processes.rs`) and become `myclient` flags: width and height (64 to 8192, even), fps (30 to 360, sent as at most 240), bitrateKbps (0 automatic, otherwise 1000 to 360000), maxBitrateMbps, videoCodec (auto/h264/hevc/av1), audioCodec (opus/pcm/dolby, sent as opus on the desktop), audioChannels, fec (adaptive/on/off), latency (low/balanced/quality), capture (auto/compositor/compositor_gpu/direct), chroma, aspect, vsync, zeroCopy, hdr and the other switches, controller (empty automatic or /dev/input/eventN), windowed (boolean). Values MyGS decides are sent fixed: UDP video, request recovery, single frame cap, pacing on, and a late window that follows Latency. `settings.receiver` supplies defaults. Enrollment and imports preserve pins and credentials outside the UI store. Failed network refresh retains offline cached games; playback is never started automatically.

The local feature socket omits `client`, invoking the documented existing desktop scope; the UI cannot inject any client identity. Remote identity is read from the pinned profile by Rust. Images and libraries are cached per host; failed image requests can return `cached:true`. `backend.start` runs `myhost host` directly: the binary named by an absolute, executable `MYGS_HOST_BINARY`, else `myhost` beside the app (dev builds), else `~/.local/opt/mygs/libexec/myhost` (the first that is an executable file). `capture-station`, `myguardian` and `vulkan-layer/` (the Vulkan and OpenGL capture layers) are found beside `myhost`. `tools/install.py` installs them into `~/.local/opt/mygs/libexec/`; `tools/install_host.sh` replaces them there. Startup should call `backend.start` once if `bootstrap.localAvailable` is false.

Installations can set `MYGS_CLIENT_BINARY` to the existing absolute `myclient` binary. The bridge executes that binary in place, retaining its adjacent HID guard lookup. New UI preferences default to sounds off, volume 15 percent.

Desktops are always the full app; there is no receiver-only mode (only the Android phone and TV client is receiver-only). `bootstrap.localAvailable` is false while the local host is not running or not ready. `status` retains raw local fields and adds `running`, `runningTitle`, `busy`, and `session_id` for consistent Activity display.

`receiver.start` waits for the native launch/resume acknowledgement and rejects on busy/authentication errors. Its `phase:"accepted"` means host admission succeeded, not that media is displaying. Poll `receiver.status` for `{running,phase,error,exitCode}` to observe later codec/playback failures. Process output is drained and diagnostic storage is bounded; explicit Disconnect waits for the exact receiver child to exit.

`hosting.get` carries the hosting switches, including `hosting.remote_install` and `hosting.remote_uninstall`. There is no password, pairing switch or verifier any more.

`backend.stop {afterGame:true}` asks the owned daemon to refuse new launches and
stop after current game ownership cleanup. `control status` reports
`stop_after_game`, `running_game_id` and `playing_device`. The desktop polls this
local hosting state separately from remote Activity. `backend.start` cancels a
queued stop; immediate stop still requires the game-aware confirmation dialog.

While a device plays the game on this host's own screen (local take-over) the host reports that device:

- `control status`: `playing_device` is the device's name and `playing_device_id` its
  id. With the game in this host's own window it is `"This host"` with a null id; for a
  streamed game it is the holding device's name and id; with no game, `""` and null.
- `control status` also carries `game_id` and `game_title` for the running game, whoever
  started it (this host's window or a device's stream); `""` with no game.
- The library read for host `local` marks that game `"running": true,
  "local_running": false` while the device plays it.
- `GET /mygs/v1/controller-session` (the `feature` op, hostId `local`) gives the device
  as the screen.
- A plain Play of that game (`receiver.start`, hostId `local`, with or without
  `takeOver`) brings it back to the window as Continue here does, never a second launch.
  A different game is still refused with `host-busy`.

```json
{"playing_device": "Pixel 9", "playing_device_id": "3f1c...e9"}
{"id": "<game>", "running": true, "local_running": false}
{"state": "running", "instance": "<instance>", "game": "Cuphead", "screen": "Pixel 9",
 "screen_yours": false, "joined": false, "players": [], "roster": 3}
{"ok": true, "window": true, "game": "<game>"}
```

With `preparation_progress` the Play reply also has `"phase": "accepted"` and the
current `generation`.


Display options apply before launch. Local `receiver.start` forwards validated
`stream_target:{width,height,fps}` to the owner RPC; remote launch passes the same
selection through the native client. `showHost` and `hostAudio` boolean receiver
options map to `--show-host` and `--host-audio` for remote sessions. Streaming settings
are shared across hosts on this receiving device; retained legacy `receiverProfiles`
data is no longer an override. A game's own values are kept on the host
(`settings.resolve`, `settings.set`). Changes during play
go through `session.settings.apply`.

MyGS's own Settings are served as pages (host-described UI stage 1). Control ops, this
device's own host only (`hostId: "local"`):

- `settings.page.list {form, locale?}` returns `{ok, vocabulary, pages: [{id, title}]}`.
- `settings.page.get {page, form, facts?, deviceValues?, locale?}` returns
  `{ok, page, host}`: one `mygs_page::Description`, localized, and the host's name.
- `settings.page.set {page, form, section, revision, id, value, facts?, deviceValues?, locale?}`
  returns `{ok, page, host, store, value}`. `store: "host"` means the host wrote it through
  `settings.set`; `store: "device"` means the value is checked and the app keeps it where it
  keeps device values. Refusals are `{ok: false, error}` with `page-stale`, `item-unknown`,
  `owner-only`, `value-invalid`, `bad-body` or `storage` (the value is fine, the save failed).

`form` is `desktop`, `phone` or `tv`. `deviceValues` are the device's own values by registry key;
`value` is an option's `value` text for a choice, else the typed value. A paired device uses
`GET /mygs/v1/settings/pages` (body `{form}`), `GET /mygs/v1/settings/pages/<page>` and
`PUT /mygs/v1/settings/pages/<page>` with the same fields in the body; it gets host settings
locked (`locked: "<host>"`, no value) and only ever `store: "device"`.

The host's questions. Control
ops, this device's own host only; for another host use `feature` with its `hostId` on the
routes `GET /mygs/v1/asks`, `GET /mygs/v1/asks/<id>`, `POST /mygs/v1/asks/<id>/answer` and
`POST /mygs/v1/asks/launch`:

- `ask.list {locale?}` returns `{asks: [ask]}`, the open questions, newest first; `ask.get {id,
  locale?}` returns `{ask}`. An `ask` is `{id, revision, game?, game_title?, created, expires?,
  hold, mine, present?, question}`; `core/page/tests/fixtures/asks-served.json` holds samples.
  `present` is `window`, `toast` or `toast_open`; without it the question is only listed.
  `hold`: a game runs on the host, so nothing shows by itself. A question this device may only
  follow has `locked: "<host>"` and no `question`.
- `ask.answer {id, revision, choice, values?, locale?}` returns `{done, message?, kept?, next?,
  then?}`: `next` is the ask that follows, `then: "play"` presses Play again, `kept` is a path
  on the own host only. It can upload saves, so both routes wait up to 12 minutes for it.
- `ask.launch {game, locale?}`, sent before Play of a library entry with `asks: true`, returns
  `{}` or `{ask}` to show first. The host takes at most 5 seconds; an app waits about 6 and
  then plays. Play goes on after any answer, after B and after a failure.
- Refusals are `{error: {code, category}, message}`: `ask-answered`, `ask-changed` (read it
  again), `ask-unknown` (410), `own-request`, `remote-install-off`, `remote-uninstall-off`,
  `choice-not-offered`, `value-invalid`, `action-failed` (the question is open again),
  `invalid-request`, `storage`. A 404, or a 400 without a
  code, is a host that has no questions yet.

Owner configuration import ignores response-only `fields` metadata.

`aspect` (fit/fill/stretch) is a receiver option and maps to `--aspect` plus the
optional session target aspect for local launches. It is separate from stream
resolution and does not rewrite saved emulator settings. `windowed` (boolean) is the one
window choice: it selects the receiver window mode for a stream, and a local launch
forwards `stream_target.fullscreen = !windowed`. `hideCursor` (boolean, default on) is
forwarded as `stream_target.hide_cursor` on a local launch. A stream sends neither, so
capture keeps its own mode. `hdr` maps to `--hdr` for a stream.

## Extension store and sources

Signed sources list extensions; the store merges them. These ops are for the host's own app
only: the bridge refuses a `hostId` other than `local`, and neither the host's paired API
(`host_daemon/api.rs`) nor `FeatureRequest::validate` has a route for them
(`no_paired_route_reaches_the_store`). A request to `/mygs/v1/extensions/store/page` validates as
the page of an extension whose id is `store`, not as a store op. Paired devices reach none of
them. All go to the control socket as `{type, ...}`. Sources are kept per machine. The only one
there by default is the built-in "MyGS Add-ons" source.

A refusal is a normal reply, not a bridge error: `{ok:false, code, error}` with `error` equal to
`code`. The UI picks its words from `code`. No other store or source reply carries raw error
text or a host path. `extensions.store.inspect` is the exception: it passes on the existing
`extensions.inspect` reply, and a failed inspect is the host's refusal, `{ok:false, error}` with
a sentence or a typed error with a code, which can include the fetch's raw error text.

Install timeout (3700 s) applies to `extensions.sources.add`, `extensions.sources.refresh`,
`extensions.store.inspect`, `extensions.store.image` and `extensions.store.about`; the others use the 300 s check timeout.

| Operation | Payload | Result |
| --- | --- | --- |
| extensions.sources.list | {} | `{ok,sources:[source]}`, broken ones included |
| extensions.sources.add | {url} | `{ok,source,warning?}`; `warning` is exactly "Not certified by MyGS. It could be risky." and is present only when the source is not certified. An uncertified source does not list until accepted |
| extensions.sources.accept | {source} | `{ok}`; `source-unknown`. Does nothing to the built-in source |
| extensions.sources.enable | {source,enabled} | `{ok}`; turns the built-in source on or off. `source-unknown`, `source-not-built-in`. A missing or non-boolean `enabled` is refused (a bridge error; at the host `{ok:false,error:"Invalid request."}`) |
| extensions.sources.remove | {source,confirm?} | `{ok}`, or `source-has-installed` (below); `source-built-in` for the built-in source, whatever `confirm` says |
| extensions.sources.refresh | {source?} | the `sources.list` reply after the refresh; no `source` refreshes every accepted one (the built-in source only while it is on) |
| extensions.store.list | {} | `{ok,items:[item],refreshing}` from accepted, unbroken sources; starts a background refresh of sources that are due (last checked 6 hours ago or more, or 10 minutes when failing or broken), and never waits for it. An added source broken by `key-changed` is never checked again. `refreshing` is true while a source that is on is due and not yet checked, so ask again; it is false after a failed check too, and for 10 minutes after the sources file could not be saved |
| extensions.store.choose | {repository,source} | `{ok}`; the source whose details show for that item. `source-unknown`, or `store-source-unavailable` for an unaccepted or broken source |
| extensions.store.inspect | {repository} | the `extensions.inspect` reply for the entry's repository, plus `url` and `store:{source,repository}` when `ok`. Never installs |
| extensions.store.image | {repository,which:"icon"\|"logo"\|"cover"\|"hero"} | `{ok,type:"image/png"\|"image/jpeg"\|"image/webp",base64}`; `source-unknown` when no accepted source lists the repository, `image-unavailable` when the entry has no such image or it could not be fetched or is not a valid image |
| extensions.store.about | {repository} | `{ok,stars,downloads,releases:[{tag,published_at,prerelease,notes}],readme}`, newest first; notes and readme are Markdown. What the site does not answer is null or empty. Kept for an hour |
| identity.about | {name,year?} | `{ok,summary,source:"IGDB"\|"Wikipedia",year?,genres?,pictures:[art id]}` for a game that the library need not have; the identity errors otherwise |

`source`: `{id,url,name,publisher,fingerprint,certified,accepted,built_in,enabled,broken,failing,refreshed_unix,count}`.
`id` is 12 hex characters for an added source and `mygs-extensions` for the built-in one.
`built_in` marks that source; `enabled` says whether it is on (for an added source it is
whether the owner accepted it). `accepted` is always `true` for the built-in source, also when
it is off, because `accepted: false` means "needs the uncertified warning". `broken` is `null`
or a code from the list below. `failing` is `null` or the code of a failure that may pass by
itself: the source still lists unless `broken` is set too. `refreshed_unix`
is the last check, good or failed. A broken source keeps its last good entries, which stay out
of the store listing; installed extensions are not touched.

`item`: `{repository,id,name,publisher,type,description,tags,game,origin,source,source_name,sources:[{id,name}],installed,updated}`.
`type` is `emulator`, `launcher`, `store` or `recomp`; `description`, `game` and `origin` may
be null. For a recomp entry, `game` names the game and `origin` its console. The store search
is client-side today; `game` gives it the game to search by. `source` is the source whose
details show, `sources` every source that lists the repository.

**Repository identity.** It is the lowercase `host/owner/repo` (for example
`github.com/owner/repo`). Clients pass back the exact `repository` value that `store.list` or
`store.inspect` returned, never one they build. The same repository on two sources is one item.
Entries on GitHub, GitLab, Bitbucket or a Forgejo or Gitea server all list and install through
their forge; Bitbucket installs from source only.

**Recomp inspect reply.** A repository whose release has `recomplauncher.json` at its root and
no `myextension.toml` inspects as a recomp: `summary.kind` is `"recomp"` and
`summary.method.kind` is `"recomp"`. `summary.method` carries `asset`, `size`, `sha256`,
`programs` (the non-Windows program names `prepare` and `start` will run), `prepare` and
`start`. The programs are the confirmation shown before installing. A release whose own
`recomplauncher.json` differs from the inspected one is [asked about](#a-recomps-changes).

**Inspect refusals.** `extensions.inspect`, and so `extensions.store.inspect`, refuses with these
codes (category `unsupported`), as `{ok:false, message, error:{category,code,message}}`.

| Code | Meaning |
| --- | --- |
| release-missing | no release was found at this address and there is nothing to build from source. That is a repository with no stable release (with `testReleases`, no release at all), or an address naming a tag that has none |
| release-package-missing | a release has no package for this machine, and there is no source build |
| extension-manifest-missing | neither `myextension.toml` nor `recomplauncher.json` at the release |
| release-checksum-missing | a release asset has no checksum |

#### A recomp's changes

When a recomp's release has another `recomplauncher.json` than the inspected one, in what decides a
run, `extensions.install` replies in the text form with the list of changes. An update that starts
other programs than the installed version asks in the same way, compared with the installed file:

```json
{"ok": false, "code": "recomp-file-changed", "error": "recomp-file-changed",
 "changes": {
   "file": "<sha256 of the release's own file, 64 lowercase hex>",
   "against": "shown",
   "items": [{"kind": "arguments", "step": "setup", "label": null,
              "old": "--prepare --disc {game}", "new": "--prepare --game={input:game}", "cut": false,
              "setting": null, "option": null},
             {"kind": "arguments", "step": "start", "label": "Intro",
              "old": "Play: none; Skip: (--skip)", "new": "Play: none; Skip: (--no-intro)", "cut": false,
              "setting": 1, "option": null},
             {"kind": "setting", "step": null, "label": "Intro",
              "old": "help: none", "new": "help: \"Leaves out the film\"", "cut": false,
              "setting": 1, "option": null}],
   "more": 0,
   "settings": 1}}
```

| Field | Meaning |
| --- | --- |
| against | what `old` is of: `shown`, the file that was inspected, or `installed`, the installed version's (only in a job, for an update). A question from an older host has none: that means `shown` |
| kind | `programs`, `arguments`, `environment`, `required_file`, `setup_option` or `setting`, in this order |
| step | `setup`, `start` or null. Arguments a setup option adds have `setup`, those a setting adds `start` |
| label | the name of the variable, file, option, setting or other setup field, or null. Names can repeat: use `setting` and `option` to group items |
| old, new | plain text to show as it is; null when the entry was added or removed. An entry of a list that is empty or holds a space or a quote is quoted. Hidden characters are written out (`\u{202e}`), and a backslash of the text itself is doubled |
| cut | a text was cut to 200 characters around the first difference. Only for `required_file` and `setting`, and never for a setting whose `in` is `args` in either file |
| setting, option | an integer that all items of one setting, or of one setup option, share; null on every other item, also one that only says the order changed (that of the settings is the first `setting` item). It means nothing outside this reply |
| more | how many items the list leaves out. Only the items that can be cut can be left out: they fill the list up to 100. The others are all there, at most 200 items and 64 KiB of text, else there is no `changes` |
| settings | how many settings have a change, also those left out. A new order and `config` files are not counted, so it can be 0 beside `setting` items, and a setting with a new id counts as two: one removed, one added |

In a field's text a list has brackets, a missing field is `none`, and a text that could be read as
something else is quoted. A setting's arguments are listed by choice; `in` stands before them when it
is new or differs, and they are passed only when it is `args`. When such a setting changes in anything
else, its `setting` item ends with `arguments: (...)`, since the change can switch it on. A new order
of the settings that pass arguments is an `arguments` item without a label; both texts begin with
`order of settings: `.

A job (`extensions.install_release`) goes to `needs_owner` with `last_error_code`
`recomp-file-changed` and the same `changes` on its `jobs.list` row. Rows of another device never
have it.

The owner's yes is the `file` hash as `accept_file`: `extensions.install` again with the same fields
and `accept_file`, or `jobs.resume {id, accept_file}`. The host downloads and compares again, and
installs only that file of that release. Anything else gives new `changes` or a refusal. Without
`accept_file` both ask again. The yes counts once. A value that is not 64 lowercase hex, or an
`accept_file` for a job that does not wait for this, is refused with "Invalid request."; one with a
saved `hostId` is refused by the bridge, and by the other host. A paired device that resumes or pauses a job that
waits for this answer gets 403 `owner-only`.

Without `changes` the reply is the usual one (`{ok:false, message, error:{category,code,message}}`)
and there is nothing to accept.

**Installing from the store.** Call `extensions.store.inspect {repository}`, show the result, then
call `extensions.install` with the `url` and `summary.agreed` (as `agreed`) from the inspect reply, `confirmRunsAsUser:true`
and `store:{source,repository}` as `store.inspect` returned it. Without `store` the install is a
pasted one and records no source. A `store` that is not two strings, `source` and `repository`, is refused by the bridge first, as a bridge error ("invalid store entry"), not a code. There is no second installer. Install refusals, before anything
is written:

| Code | Meaning |
| --- | --- |
| store-id-mismatch | the repository's `myextension.toml` id differs from the entry's id |
| store-source-unavailable | the source is unknown, unaccepted or broken, it no longer lists the repository, or the url is not that repository |
| extension-id-taken | the extension id is reserved, is already installed from another repository, or another extension or game uses its game folder |
| release-checksum-mismatch | the downloaded file does not match its published checksum |
| release-archive-unsafe | the downloaded archive is damaged, too large or holds something unsafe |
| recomp-appimage-refused | the release's AppImage is damaged, too large, not a supported type or holds something unsafe, or a file it needs is behind a broken link |
| recomp-file-missing | the release archive has no regular `recomplauncher.json` at its root |
| recomp-file-changed | the release's `recomplauncher.json` differs from the inspected file. With `changes` the owner can [accept it](#a-recomps-changes); without, inspect again |
| release-changed | the release is not the one in [`agreed`](#what-the-owner-agreed-to), or `agreed` is missing or unreadable; inspect again |
| recomp-files-kept | files of a removed recomp are in its game, data or extension folder, and the game folder does not carry this repository's marker; the install is refused so none is lost |
| recomp-folder-taken | the recomp game folder exists without this repository's marker, is not a folder, or a folder or link is where it cannot be |
| recomp-rollback-unsupported | rollback of a recomp is refused for now |
| source-state-invalid | the sources file could not be read |

`game.saves.check` (`game`, `path`) looks in a picked folder for the saves of an installed recomp and
writes nothing: `{found: {files, bytes, newest}, existing: the same or null, token}`, `newest` in Unix
seconds. `game.saves.bring` (`game`, `path`, `token`) copies exactly those in and answers
`{backup: id or null}`, a backup `progress.backups.restore` puts back. Refusals: `saves-not-found`,
`saves-changed` (check again), `saves-unsafe`, `saves-too-large`, `saves-setup-first`, `busy` and
`host-busy`. This host only.

`game.input.set` refuses a picked file whose extension is not listed for the input with
`input-wrong-type`, and keeps an adapter's `input-wrong-copy` and its message when the game copy
is not the build the game expects. A recomp's own refusals keep their code and message too:
`input-not-nup` and `input-unreadable` from `inputs.check`, and `recomp-required-option` and
`recomp-no-linux-build` from the job and launch plans.

**Removing a source.** `extensions.sources.remove {source}` with extensions still installed from
it answers `{ok:false, code:"source-has-installed", error:"source-has-installed", installed:[{id,name}]}`
and changes nothing. The client lists them and lets the owner decide. To remove one, the client
calls `extensions.remove` for it (with its own saves question). Then it calls
`extensions.sources.remove {source, confirm:true}`. Extensions the owner keeps keep working and
updating from their repositories, and `extensions.list` shows their source as gone.

**Test releases.** `prerelease` is always present on `summary` in the `extensions.inspect` reply (the
release to be installed), on each `extensions.list` item (the installed version) and on its `update`
(the offered version), on each checked item of `extensions.check_updates`, on `update` of
`extensions.releases` and its sibling replies, and in the target of an `extension_update`
notification. True means the Git host marks that release as a pre-release: show it as
"Test release". The same field on a channel or a listed release is unchanged.

| Operation | Optional field | Meaning |
| --- | --- | --- |
| extensions.inspect, extensions.store.inspect | testReleases | `true`: this app marks test releases, so a project that has only those is shown its test release. Without it that project is refused with `release-missing` (or shown as a source build of its default branch, when it has one). A project with a stable release answers the same either way |

The bridge passes it on as `test_releases` and leaves out a missing one; the host refuses another
type with "Invalid request.". An app that does not mark test releases also gets none in the
`releases` of an inspect.

#### What the owner agreed to

The owner agrees to one release: these files of this commit under this tag. `agreed` says which. The
host makes it, the app keeps it with what is on screen and sends it back unchanged:

```json
{"repository": "github.com/owner/name", "tag": "v1.2.0", "commit": "<full commit>",
 "method": "recomp", "prerelease": false,
 "file": {"name": "example.zip", "sha256": "<64 lowercase hex>"}, "launcher": "<sha256>"}
```

| Where | |
| --- | --- |
| extensions.inspect, extensions.store.inspect | `summary.agreed`. One release is inspected with `url` and `tag`, or `id` and `tag` for an installed extension |
| `update` of extensions.list, extensions.releases and its siblings, extensions.check_updates | `update.agreed`. Null when the release could not be read, before the first check and after an install refused it: inspect `id` and `tag` first |
| target of an `extension_update` notification | `agreed`, null as above; a notification of an older host has none |
| extensions.install, extensions.install_release | `agreed` is required. `tag` of `extensions.install_release` must be the one in it |

`tag` is null for a build of the default branch, `file` for a build from source, and `launcher` for
anything but a recomp. In an offer of a recomp `launcher` is null when the release starts other
programs than the installed version: its job [asks](#a-recomps-changes), once. Only an update may
send it as null.

The host reads the release again straight before the download and refuses any difference, and a
missing or unreadable `agreed`, with the code `release-changed` (category `conflict`). Nothing is
downloaded or changed. A job compares at every run, also a retry and after a restart, and fails with
it as `last_error_code`. One difference is none: shown as a test release and stable now.

In `releases`, a test release that no channel takes has `channel: null`. An older app shows such
entries without a mark in the version list of an extension that was built from source, or whose
project withdrew its stable releases.

`extensions.list` items gain `store_source`: `{id,name}` when the recorded source exists,
`{id,gone:true}` when it was removed, and no key at all when the extension has no source (a
pasted install). Read an absent key as none.

Source codes: `source-url-invalid`, `source-exists`, `source-unknown`, `image-unavailable`, `source-unreachable`,
`source-signature-invalid`, `source-format-unsupported`, `source-url-mismatch`,
`source-index-invalid`, `source-state-invalid`, `source-has-installed`, `source-built-in`,
`source-not-built-in`. A refresh sets `broken` to one of `key-changed`, `source-rollback`,
`source-signature-invalid`, `source-unreachable`, `source-format-unsupported`,
`source-url-mismatch` or `source-index-invalid`. `source-unreachable`, `source-signature-invalid` and `source-rollback`
set `failing` first. `broken` follows when a check still fails with `source-signature-invalid` or
`source-rollback` an hour after that code was first seen, or with any of the three a week after
the first of them with no good check between. `key-changed` stays on an added source until it
is removed and added again; on the built-in source, and for the other codes, a good refresh
clears it.

## Typed errors

A failure the host or a store typed (the codes and categories of
`stores/contract/src/codes.rs`) keeps its code on every hop. The desktop decides by `code`
and `category`, never by the sentence; the sentence is only shown.

- Host control replies (`host/src/host_daemon/errors.rs`):
  `{"ok":false,"message":"<sentence>","error":{"category","code","message"},"choice"?}`.
  `message` repeats the sentence at the top level, so an older desktop or remote reader that
  takes `error` as a string falls back to `message` (the older bridge already did). A
  store's `detail` is never sent; the host logs it, redacted. Failures nothing typed keep
  `{"ok":false,"error":"<sentence>"}`. The store family (`steam.*`, `epic.*`, `store.*`,
  `downloads.*`, `compatibility.*`) is always typed: the alias maps the failure through its
  store's adapter, other failures are `internal`/`store-failed`. A refused
  `start-local-game` is typed when the launcher's text carries a store's launch code, with
  its launch-time `choice`; `host-busy` (conflict) marks a host another game or host
  operation holds (admission). A store's own `busy` (a download, a sign-in) is not that:
  only `host-busy` from a launch opens the desktop's "host is busy" Launch dialog, and only a
  launch's failure becomes a launch-strip choice.
- Host status adds `local_game_error_code` and `local_game_error_category` beside
  `local_game_error` (null when the failure has no store code); `local_game_choice` is the
  launch-time choice.
- `dispatch` rejects with `{message, code, category, choice?}` for a typed failure and with
  the plain sentence otherwise. Launch failures that arrive as text (a remote host's refusal
  through the receiver, an older host) are typed by the store that wrote their launch code;
  the few refusals older hosts and the receiver name only in text (a held host, an open
  progress choice) are typed in `text_error`, the one place that reads such text.
- `receiver.status` adds `errorCode`, `errorCategory` and `errorChoice` beside `error`.

## Process lifecycle

`--quit` is reliable for scripts. The running primary holds an exclusive advisory
lock (`flock`) on `$XDG_RUNTIME_DIR/mygs-desktop.lock` for its whole lifetime; the
OS releases it on exit. A `--quit` invocation uses that lock as the liveness
signal (it never kills by name):

- An existing lock is free: it prints `No running MyGS instance.` and exits 0 without
  creating any window or tray (handled before the app builds).
- A primary is running: the single-instance plugin forwards `--quit`, the primary
  emits `mygs-exit-requested` to the frontend, and the second instance waits up to
  45s for the primary to release the lock. On release it prints
  `MyGS shutdown confirmed.` and exits 0; on timeout it prints an error and exits
  nonzero.

The event payload contains `requestId`. Before flushing saves, the frontend calls
`app.exit-acknowledge {requestId}` to acknowledge receipt. This disarms that
request's four-second watchdog independently of exit approval. Slow saves and the
unsaved-changes dialog (including Stay) cannot trigger the watchdog. An older
request's timer or delayed acknowledgement cannot affect a newer request.
Only a frontend that does not acknowledge receipt gets the owned Rust shutdown
fallback (`exit_owned`). After acknowledging, the frontend flushes saves and
calls `app.exit` on success, or lets the user explicitly discard unsaved changes.
A user who stays open can make the script time out with a nonzero status.

A primary must acquire the runtime lock before startup completes. Missing or
relative `XDG_RUNTIME_DIR`, lock-open failures, and lock contention reject startup.
Quit preflight and confirmation fail nonzero when the runtime directory or
existing lock cannot be opened, including a missing lock file. They do not create
a replacement lock or report shutdown confirmed when liveness is unverifiable.

## Autostart

`app.autostart {enabled}` writes `$XDG_CONFIG_HOME/autostart/mygs.desktop`
atomically (temp file + rename). The `Exec` line runs the launcher wrapper so the
autostart inherits the wrapper environment (`MYGS_CLIENT_BINARY`, `TMPDIR`). The wrapper is read from
`MYGS_LAUNCHER_WRAPPER` (the installer exports it, e.g.
`$HOME/.local/bin/mygs-desktop`) only when it is an absolute path to a
user-owned executable regular file; otherwise it falls back to the current
executable. The Exec target is shell-quoted. An app started from an AppImage writes the
AppImage file itself, which an update replaces, never its build's copy in
`~/.local/opt/mygs-appimage/`. At start it also points an autostart entry or game shortcut
(`mygs-play-*.desktop`) that names such a copy, or an AppImage file that is gone, at itself.

## Hardening and consistency notes

- `configuration.export` reuses the hardened `export_private` path: absolute
  destination, no symlink ancestors, a user-owned non-world-writable parent, and
  it never clobbers an existing file.
- `private_read` refusals name the offending file and suggest `chmod 600 <file>`.
- First-run import of the Qt launcher's receiver settings (the `receiver` object
  of `$XDG_CONFIG_HOME/mygs/remote-hosts.json`) maps snake_case keys to the app's
  camelCase names and validates each value through the same rules `receiver_args`
  enforces; invalid or unknown values are dropped, keeping the shipped default.
  The Qt file is only read, never modified.

## Action registry

`ACTIONS` in `bridge/src/lib.rs` is the one list of action names; the desktop app
refuses any other operation.

## Lockfile consistency

The bridge is a member of the root Cargo workspace and shares its `Cargo.lock`.
The native desktop app keeps its own workspace and lock; its test
`apps/desktop-native/tests/lockfile_consistency.rs` checks that the transport, QUIC and TLS
crates there match the root lock.

Native interface sounds use `libpulse-simple` (`libpulse0` at runtime, `libpulse-dev` to build). The frontend applies the sound preference, volume and hover throttle; explicit Preview sound remains available while navigation sounds are off. Native controller events do not need a DOM activation gesture. `python3 tools/check_ui_sound_native.py` checks this worker through its isolated audio-server sink-input monitor. It verifies PCM signal delivery, not subjective headset audibility.

## Unified game management

Compatibility actions use `compatibility.*`. Runtime choices belong to shared
compatibility settings and game overrides.

| Operation | Payload | Result / boundary |
| --- | --- | --- |
| compatibility.runtime-suggestion | {family,failedVersion} | {alternative:null or {kind,version,name}}; no install or launch |
| compatibility.storage | {} | {items:[{id,kind,bytes,canRemove,reason}]} |
| compatibility.storage.remove | {storageId,confirmed:true} | Removes only reviewed unused tool data; refuses active/retryable/recovery dependencies |
| local.disc.mount/list/unmount | {image,confirmed:true} / {} / {mountId,confirmed:true} | Owner-recorded read-only media; refuses stale boot/allocation/mount identities and foreign devices |
| host.preparation.recover | {confirmed:true} | {recovered}; releases only a proven-stopped owned preparation |

`receiver.start` also accepts `launchAction`, `runtimeRunnerId` and the owner-local
one-attempt `steamBackend:"standalone"`. Temporary choices survive explicit retry
steps but never write a game preference. Keeping a backend or runtime uses its
separate explicit action. Current preferences, package installs and recovery are
not permission to bypass known unsupported services.

Environment, component and save mutation adapters use the private host
`management-operation {operation,payload}` service. The host owns admission and
worker lifetime even if a desktop read times out. Status exposes typed
`management_operations_active` and `preparation_blocked` booleans. General control
forwarding does not grant remote pairing clients this management authority.
