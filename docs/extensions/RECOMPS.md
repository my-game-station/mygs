# Recomps: the built-in `recomplauncher.json` reader

A recomp is a native PC port that describes itself with a `recomplauncher.json` file in its
releases. MyGS reads that file with a built-in compatibility reader, so a recomp can be
installed, set up, played and backed up with no adapter code from its developer. The reader is
temporary: it exists until recomps adopt the MyGS extension standard, and it can be removed
without touching the rest of MyGS.

The reader is the `mygs-recomp` crate (`platform/recomp`), the installer branch
`platform/extension/src/install_recomp.rs` (which has its own `recomplauncher.json` parser and
asset picker, and the fallback in `prepare_ref`) with `recomp_changes.rs` beside it, and the one
registration branch in `host/src/host_library/mod.rs`. Removing the reader means removing those three, with the host's
recomp branches that call them. Everything it needs from the host is a general feature of
[STANDARD.md](STANDARD.md).

## Recognition and install

A repository with `recomplauncher.json` at its root and no `myextension.toml` inspects as a
recomp. The file must be format 1, at most 256 KiB. The extension id is the repository name
lowercased, with characters other than lowercase letters, digits and `-` replaced by `-`,
trimmed, and cut to 32 characters. A reserved id, an id already installed from another
repository, or a game folder already used by another extension or game is refused with
`extension-id-taken`.

A release archive must hold a regular `recomplauncher.json` at its root; otherwise the install
is refused with `recomp-file-missing`. An archive packed in one top folder is unwrapped first: when
its only top entry is a folder with a regular `recomplauncher.json` directly in it, the folder's
content becomes the root. Any other layout stays as it is. The archive checks run on the tree before
and after the move, so a link that leads outside the release in either is refused.

Install compares the release file's `start`, `prepare`, `inputs`, `game`, `settings` and `config` with
the file that was inspected. Only `prepare.label`, the text shown during setup, may differ (an AppImage may
also [name itself](#appimages)); the rest of the file (`name`, `saves`, `folders` and so on) is not
compared. A difference is [asked about](#when-the-release-has-another-file). The release's own
`recomplauncher.json` is copied into the extension version folder and used from then on. A download
that does not match its checksum is refused with `release-checksum-mismatch`, and a damaged, too
large or unsafe archive with `release-archive-unsafe`, for every extension release.

### When the release has another file

Such a release is not installed. It ends as `recomp-file-changed` with the list of what differs, and
installs only after the owner's yes for exactly that file. Until then nothing of the download runs,
and an installed version, its data and its state stay as they are; the staging and the download are
removed. The list and its fields are in [the bridge reference](../../bridge/API.md#a-recomps-changes).

- The list is made only when the release's own file was compared: after the checksum, the archive
  checks and the launcher file check. A file that was never inspected, one the repository changed
  since, and one the reader cannot use give the code alone.
- Programs, arguments, environment and setup options are always shown whole. When they need more than 200 items or
  64 KiB of text there is no list, so there is nothing to accept.
- The arguments a setup option or a setting's choice adds are such arguments too, each named by its
  option or setting. A setting never sets a variable: its values go to the config file `in` names,
  or, when `in` is `args`, its `args` go to the game. Values for a config file stay with the setting.
- A changed setting whose `in` is `args` in either file is shown whole too, with its arguments, because
  any change can make the reader accept a setting it dropped before.
- A new order of setup options, or of the settings that pass arguments, is always shown. One of other
  settings, required files or `config` files can be left out of a long list.
- Each `config` file that differs is one item, named by its file. A long config value can be shortened,
  and the item is then marked (`cut`).
- The yes names the SHA-256 of the release's own file. The host downloads and compares again. It
  installs when the file has that hash and the owner was asked about it for the same repository, tag,
  commit and package checksum. Anything else asks again.
- A yes covers one install. A reinstall, a repair or the next release asks again.
- `extensions.install` keeps what was asked in memory. A job keeps it in its record and waits with
  `needs_owner`, also across a restart of the host. Paired devices see the job's code, never the list,
  and can neither say yes nor resume or pause a job that waits for the answer (`owner-only`). They can
  cancel it.

On Forgejo and Gitea the installer reads the file and the commit through the API: the raw
endpoint `/api/v1/repos/<owner>/<repo>/raw/<path>?ref=<commit>` and the commits endpoint
`/api/v1/repos/<owner>/<repo>/commits?sha=<ref>&limit=1`. The latest stable release comes from
`/releases/latest` and a named tag from `/releases/tags/<tag>`, so a long run of newer
pre-releases never hides them. A project without a stable release installs a test release,
numbered ones first, marked (see [STANDARD.md section 4.2](STANDARD.md#42-release-channels-and-updates)).

The release asset is chosen by its name, whatever order the forge lists the assets in:

- It ends in `.zip`, `.tar.zst`, `.tar.gz`, `.tar.xz` or `.AppImage`. Other formats (`.7z`, `.rar`,
  `.deb`, `.rpm`, `.flatpak`) are never picked.
- It names the OS as a word or the start of one (`linux`, `linux64`). `.AppImage` means Linux.
- A name that states another processor is never picked. One that states none may be.
- Names with `symbols`, `debug`, `dbg`, `debuginfo`, `source`, `sources`, `src`, `patch`,
  `patches`, `server`, `patcher`, `dumper`, `extractor`, `arm64v8a`, `rpi4` or `switch` as
  words, and `.sha256`, `.json`, `.sig` or `SHA256SUMS` assets, are skipped.
- Of the rest, the order is: a name ending in `-recomplauncher.zip`, then a name without a word
  ending in `tool`, `tools`, `relay` or `converter`, then one that shares a word with the
  repository name, then one that states this processor, then an archive before an AppImage, then
  the name with the fewest words, then alphabetical order.

Checksums follow the order in [STANDARD.md section 3](STANDARD.md#3-release-package).

### AppImages

An AppImage, as the asset itself or as the only one at the release root, is unpacked to
`{install}/AppDir/` and the file is dropped. In an archive whose `recomplauncher.json` lists no
`.AppImage` program it stays a file and is not looked at. It is never run, and neither is anything
inside it. The folder name has no version, so files a game makes there stay across updates; updates, the
update journal and `kept` files treat it like any other release files.

Only type 2 AppImages for 64-bit little-endian Linux with a gzip, xz or zstd squashfs are read.
The rules are those of release archives: no path outside the folder, no devices, sockets or pipes,
setuid and setgid bits dropped, and at most 4 GiB unpacked with the rest of the release. An image
may also hold at most 200,000 entries, 64 folder levels and 64 MiB of file tables. Every refusal is
`recomp-appimage-refused`.

Unlike in an archive, a bad link does not refuse an image. Links are made last, and one that is
absolute, leaves `AppDir` at any point or leads nowhere, also through other links, is left out; the
log has one line with the count. The image is still refused when `AppRun`, its `recomplauncher.json` or a file
that one declares (programs, arguments, `done`, config and save files) is such a link or passes
through one.

An AppImage release without a `recomplauncher.json` at its root uses the one at the root of the
image, else the file inspected in the repository at the release commit. `extensions.install`
refuses a recomp with `recomp-file-changed` when the repository's file is not, byte for byte, the
one the owner was shown since the host started, and says to inspect it first when none was. A
release picked by tag (`extensions.install_release`) and an update make that check only for a commit that was inspected.

When the asset itself is an AppImage, its own `recomplauncher.json` may also name it: a `prepare` or
`start` program that differs is no change when it is the asset's exact file name, or that name
without the release's version, beside programs the inspected file has. The step then runs the image's
`AppRun`, whatever else it lists. That holds after a yes too, for every step whose changed programs
name the AppImage. This difference and one in `prepare.label` are logged in one line with both texts.
Any other `.AppImage` name is a change to ask about.

A program entry ending in `.AppImage` runs `AppDir/AppRun`. An entry with the unpacked AppImage's
name, apart from version, OS and processor words, takes its place in the program list
(`Sample.AppImage` for `Sample-1.2-x86_64.AppImage`). One with another name is passed over, and
runs `AppRun` only when no other listed program is there. A relative program that is not in
`{install}` but is in `AppDir` runs from there. A link such as `AppRun` is followed only to a file
inside `AppDir`. Each gets `APPDIR` (the folder), `OWD` (`{install}`) and `ARGV0` (the AppImage's
old path). A program started without `AppRun` also gets `LD_LIBRARY_PATH` with the image's library
folders.

The synthesized extension has protocol 3, role `launcher`, `recomp = true`, the name from the
file (or the id), the release tag as version, license `Unknown`, and two channels: Stable for
full releases and Beta for pre-releases. An installed test release follows Stable like any other
recomp: while the project has no stable release it is offered newer test releases, and an update
whose file differs asks as above. It installs only through `extensions.inspect`,
`extensions.install` or `extensions.install_release`; there is no second installer or updater.

## Where a recomp lives

The release unpacks into a MyGS game location, not the extension folder:

- `{install}` is `<game location>/Recomps/<id>/`.
- `{data}` is `<game location>/Recomps/<id>.data/`, mode 0700.

The `Recomps` folder is made in the existing game location with the no-symlink helper, so a
recomp never competes with a hand-made `<game location>/<id>/` folder. Staging and the previous
release sit beside them in `Recomps/`. A per-source folder the owner sets in the game location
settings still wins, as for other sources.

Both paths are absolute and stored in the reader's state at install. Changing the game location
setting does not move an installed recomp. A missing folder makes the extension unavailable; it
never makes a new empty folder. Moving a recomp needs a later move operation.

The `{install}` folder carries a marker file `.mygs-recomp` holding the repository identity. The
installer refuses a folder that exists, is not empty and lacks a matching marker
(`recomp-folder-taken`), refuses a symlink at `<id>`, `<id>.data`, `<id>.staging` or
`<id>.previous-release`, and deletes staging or previous-release folders only when they carry
the marker. Reinstalling into a folder made by hand therefore needs that folder removed first.

A failed or cancelled first install can be tried again. A removed recomp installs again over the
files it left when its game folder still carries this repository's marker
. Saves, settings, builds, the data
folder and every file the release does not ship stay. The release's files are replaced: an equal one
is not touched, and one that differs moves to `{data}/kept/<version>/` unless it is a program or
file that always comes from the release (see Updates). The build is marked stale only when a release
file changed.

The swap has its own journal, `.reinstall.json` in the extension folder: what stands in the way
moves to `<id>.previous-release` first. After a stop, the next scan or install puts everything back,
or finishes when the version marker was already written. The same journal serves a first install.

Without that marker files are refused with `recomp-files-kept` (another repository's recomp, or
saves whose game folder is gone) or `recomp-folder-taken`, and nothing is changed.

The extension version folder holds the synthesized `myextension.toml`, the release's
`recomplauncher.json` and `reader-state.json`. The reader state is private and atomic. It holds
the absolute install and data paths, the repository identity, the list of files the current
release shipped, whether the build is stale, the chosen argument settings, the ticked setup
options, the name of the unpacked AppImage and any pending update journal. It may be up to 32 MiB;
a release whose file list is over 8 MiB is refused.

Every recomp runs with its own HOME and XDG folders under its data folder:
`HOME={data}/home`, `XDG_CONFIG_HOME={data}/home/.config`,
`XDG_DATA_HOME={data}/home/.local/share` and `XDG_CACHE_HOME={data}/cache`. Nothing a recomp or
its setup writes lands in the owner's home or another launcher's folders.

## What it reads

The reader reads format 1 of `recomplauncher.json`. Unknown fields are ignored and a bad entry
is dropped with a warning in the log. It reads:

- `name`.
- `inputs`: `id`, `label`, `help`, `role`, `optional`, `formats` (`type` `file` or `folder`,
  and `extensions`) and `check` (`file` or `nup_build_id`). Up to 32 inputs. Each becomes a
  game input with role, optional, help and file extensions (see
  [STANDARD.md section 11.2](STANDARD.md#112-librarylist-additions)). A picked file whose
  extension is not listed is refused with `input-wrong-type`.
  - `formats` with a file and a folder entry makes the input kind `any`: a file or a folder.
  - A label over 64 characters ends in `label` at the last whole part that fits: before a bracket, or
    at a punctuation mark outside brackets and quotes. Without one it ends after a whole word, with
    `…`. The full text is in `help`.
  - `check.nup_build_id` with a file format that lists no extension implies `.nup`.
  - An input named by a format's `requires` is optional, and `help` says which formats need it;
    setup's `wrong-input` refuses it when it is missing.
  - The legacy top-level `game` field becomes the input `game` (and `update` when given);
    `{game}` reads as `{input:game}`.
- `start`: `program`, `args` and `env`. The first program that exists in `{install}` or its unpacked
  AppImage and is not `.exe`, `.cmd` or `.bat` is used.
- `prepare`: `program`, `args`, `env`, `label`, `done` and `options` (`id`, `label`, `note`,
  `args`, `os`, `gpu`, `default`, `required`, and `license` with a name and an `https` link).
  Options are shown for the host's OS and GPU only. A licence option starts off, shows its
  licence name and link in its help, and its arguments are passed only when the owner turns it on.
  A required option without a licence is locked on; a required option with a licence refuses
  setup until ticked (`recomp-required-option`).
- `config`: `id`, `format` (`ini`, `toml` or `json`), `file` (a place or an `if` fallback list),
  `ensure`, `always`, `new` and `game_path`. Only INI is applied now. TOML and JSON are parsed
  and skipped with a warning. INI edits line by line, keeping comments, order and spacing.
  `new` applies when the file is absent, `ensure` fills a missing or empty key, `always` sets
  the key every launch, and `game_path` writes the chosen game input's path. Keys or values with
  CR or LF are refused, as are files outside `{install}` or `{data}` or paths through a link.
- `settings`: `id`, `label`, `help`, `group`, `advanced`, `choices` (`label`, `set` of several
  keys, `args`), `defaults` and `in`. Up to 512 settings, each a `choice` item on the game page.
  A choice writes all its `set` keys to the INI file named by `in`, or adds its `args` to the
  launch when `in` is `args`. The current choice is read back from the file against the choice
  keys and defaults; an unknown value in the file is shown as its own choice. `group` makes a
  section and `advanced` places it on the Advanced tab.
- `saves`: a place or an `if` fallback list. Each resolves inside `{install}` or `{data}` and
  reaches the launch plan as `saves` ([STANDARD.md section 5.4](STANDARD.md#54-methods)).
- `folders` and `actions`: read and kept; they are not shown or run yet.
- `exit_codes`: exit code to one-line message, or `ok`. They reach the launch plan as
  `exit_codes`.

A relative path that starts with `recompdata/` resolves under `{data}`.

Paths use `{install}`, `{data}`, `{home}`, `{config}`, `{local}` (and `{appdata}`),
`{documents}`, `{input:id}` and `{pad}`. A path that climbs out with `..` is refused, and a
write or backup path can only be inside `{install}` or `{data}`; a picked input may be read.
A place list `[{path, if}]` uses the first entry whose `if` path exists, else the last entry
without an `if`; a list with no available entry is refused.

## The `.nup` check

For an input with `check.nup_build_id`, the wanted value is 8 to 64 hex digits (compared as a
prefix, ignoring case).

- A folder is checked by reading `exefs/main`. It must be an NSO file (`NSO0` magic), and its
  32-byte module id at offset `0x40`, with trailing zero padding trimmed, is compared as
  lowercase hex. A wrong build is refused with `input-wrong-copy` and a message naming the
  found and expected builds.
- A `.nup` file is stored unchecked: its container layout is not publicly documented, so the
  input returns the state `unsupported` with the message that the copy is checked when the game
  is built, and the recomp's own builder refuses a wrong copy. A wrong `.nup` is therefore
  caught at setup, not when picked.
- A non-`.nup` file returns `input-not-nup`; an unreadable copy returns `input-unreadable`. Both,
  like `recomp-required-option` and `recomp-no-linux-build`, reach the owner with their code.

Pick a read-only copy of the `.nup`: the reader never writes into a picked input, but a recomp's
own build may, and a read-only copy keeps the original safe.

A `check.file` entry requires that name to be a regular file in the picked folder.

## Setup, settings and launch

The recomp is one game with the extension's id. Its title is `name`, its platform is `pc`, and
its inputs and build state appear on the library entry. The build state is `missing` until every
`prepare.done` path exists, `built` once they all exist, and `stale` after an update until a
build job completes.

The build job is planned for the `build` or `rebuild` action. Its program is followed by the
`prepare` arguments and the arguments of every ticked option, with placeholders filled. Its
environment is `prepare.env` plus `RECOMPLAUNCHER=1`, `RECOMPLAUNCHER_VERSION`,
`RECOMPLAUNCHER_DATA={data}` and the HOME and XDG variables. The working folder is `{install}`,
and `{install}` and `{data}` are writable. It uses progress mode `lines` and the
`prepare.done` files, so exit 0 succeeds only when they exist. A recomp with no Linux program
to run is refused with `recomp-no-linux-build`.

A launch applies the INI configs first, then builds the plan from `start.program` and
`start.args`, the arguments of `in: "args"` settings, and `start.env`. The reader owns the
`RECOMPLAUNCHER_` variables: keys starting with that prefix in the file are ignored. It sets
`RECOMPLAUNCHER=1`, `RECOMPLAUNCHER_VERSION`, `RECOMPLAUNCHER_DATA={data}`,
`RECOMPLAUNCHER_MODE` and `RECOMPLAUNCHER_PAD`, plus the HOME and XDG variables above.

`RECOMPLAUNCHER_MODE` is `bigpicture` for a stream and `desktop` for local play. Launch
parameters do not carry a TV flag yet, so a local play on a TV-connected host shows `desktop`.
`RECOMPLAUNCHER_PAD` is `playstation` when a DualSense is in the launch controllers, else
`xbox`.

## Updates and rollback

An update unpacks the new release into `<id>.staging` and swaps it into `{install}` file by
file. Files the previous release shipped move to `<id>.previous-release`, new release files are
placed, and files the recomp made are kept. If a file the recomp made has the same path as a file
the new release ships, the made file is moved to `{data}/kept/<new tag>/<path>` before the
release file is placed. `{data}/kept/` is never deleted automatically.

The player's settings and saves stay where they are. In the places that `config` files and
`saves` name inside `{install}` (by the installed release or the new one, never `{install}`
itself), a file changed since the old release shipped it, or made there by the game, is neither
moved nor replaced, also when the new release ships its own. An unchanged one is replaced like
any other; the reader state's `player_files` holds the hashes that tell. Without a hash (installed
before they were recorded, or in a place only the new release names) the file is moved to
`{data}/kept/<new tag>/` when the new release ships it, and stays when it does not. A kept file is
never replaced: a second one goes to `<new tag>-2`.

`recomplauncher.json`, an AppImage's `AppRun`, the programs `prepare` and `start` name and the
links to them always come from the new release, whatever the places say: the owner accepted them.
A script named only in `args` does not: the player's copy stays if it is in one of those places
and was changed, so keep scripts out of them.

An update journal in the reader state (old file list, new file list, staging folder and phase)
is written before the swap. If a crash stops an update halfway, the next scan finishes it
forward from the kept staging folder; the version marker flips in the same critical section
after the files. The current build is marked `stale` until a build job completes. The
`.previous-release` folder exists only for crash safety: it is kept until the first successful
launch and then removed when its marker names this repository.

Rollback is refused for now with `recomp-rollback-unsupported`, both from `extensions.rollback`
and when installing the version `.previous` names.
