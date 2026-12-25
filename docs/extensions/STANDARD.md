# MyGS extension standard

This document covers adapter protocol 3 and protocol 2, which MyGS still accepts unchanged.
"Must" is a requirement and "may" is optional. It is written for an author who knows nothing
about MyGS.

## 1. Overview

An extension is a program in its own repository, with its own license, that a user installs
on one machine from a repository URL on GitHub, GitLab, Bitbucket or a Forgejo or Gitea server
(or, for its author, from a local folder). MyGS never builds or links extension code. It runs
the downloaded or built files as separate processes.

An extension has two programs:

- The game program it manages: an emulator, a port or a store's game. MyGS starts it to play a
  game and gives it the launch arguments, environment and working directory from
  `launch.plan`.
- The adapter. A small program that describes the extension to MyGS: games, settings, extra
  actions, jobs and how to launch. It never runs the game.

MyGS runs the game, owns the window, capture, streaming, controllers, the Downloads queue, the
update decision and all UI. The adapter only answers questions and plans work MyGS starts.

A program that cannot provide an adapter must be forked and adapted. There is no basic mode
without one. A repository that ships `recomplauncher.json` instead of `myextension.toml` is
served by a built-in, temporary reader described in [RECOMPS.md](RECOMPS.md).

### 1.1 Types

An extension declares one or more types in the manifest and in `hello`, under the key `roles`
(the wire keeps that word). Sections 1 to 10 are the common core every type follows. The
shared game features (section 11) work for every type's games.

| Type | What it is | Required methods | Optional methods |
| --- | --- | --- | --- |
| `emulator` | Runs games for another platform, for example KytyPS5. | `hello`, `library.list`, `launch.plan` | `page.describe`, `values.*`, `action.run`, `job.plan`, the shared features (section 11) |
| `launcher` | A port manager for one game or a few: builds the game from the owner's dump, keeps versions on update channels, manages mods and settings. For example AstroPort. | `hello`, `library.list`, `launch.plan` | as `emulator`; `inputs.check`, `versions.list`, `updates.check`, `mods.list` and `job.plan` with the `build`, `rebuild`, `clean` and `update` actions are expected of a port (protocol 3) |
| `store` | An account, a library of owned games and store jobs, for example GOG or Amazon Games (protocol 3 only, section 12). | `hello` with its `store` block, `account.get`, `account.sign_in_step`, `account.sign_out`, `store.library`, `store.sync`, `store.plan_install`, `job.plan`, `launch.plan` | `store.readiness`, `store.route_facts`, `store.cloud`, `store.select_installation`, `page.describe`, `action.run` |

A feature an adapter declares in `hello` (`library`, `page`, `values`, `actions`, `jobs`,
`store.readiness`, `store.route_facts`, ...) makes that feature's methods required. MyGS ignores
unknown types, so a newer extension can declare one an older MyGS does not know yet.

`my-extension-check <extension folder> [data folder]` (built with MyGS, section 15) runs
`hello` and each declared type's read methods once and checks the replies.

## 2. Repository layout and manifest

The repository root holds `myextension.toml`. Everything else is free, except
for the paths the manifest names.

### 2.1 Example

```toml
id = "kytyps5"
name = "KytyPS5"
version = "0.9.3"
license = "GPL-2.0"
protocol = 2
roles = ["emulator"]
adapter = "bin/kytyps5-adapter"

[assets]
icon = "assets/icon.png" # square
logo = "assets/logo.png" # wide
badge = "assets/badge.svg" # monochrome outline for covers
background = "assets/bg.webp" # optional

[[channels]] # optional; see section 4.2
id = "stable"
name = "Stable"
tag = '^v\d+\.\d+\.\d+$'
prerelease = false
default = true

[[channels]]
id = "testing"
name = "Testing"
tag = '^v\d+\.\d+\.\d+-testing\.\d+$'
prerelease = true

[install.release]
asset = "kytyps5-{version}-linux-{arch}.tar.zst"
sha256_asset = "{asset}.sha256"

[install.source]
depends = ["cmake", "ninja", "git", "pkg-config"]
submodules = true
build = [["cmake", "-S", ".", "-B", "build", "-G", "Ninja"], ["cmake", "--build", "build"]]
stage = [["cmake", "--install", "build", "--prefix", "{stage}"]]
```

### 2.2 Fields

| Field | Type | Required | Rule |
| --- | --- | --- | --- |
| `id` | string | yes | Matches `^[a-z0-9][a-z0-9-]{0,31}$`, and is not `steam` or `local`, which the MyGS library uses for its own game sources. A `store` extension's id starts with a letter. Unique per emulator; used in paths and game ids. |
| `name` | string | yes | Display name, 1 to 64 characters. |
| `version` | string | yes | Matches `^[0-9A-Za-z][0-9A-Za-z.+-]{0,31}$`, does not contain `..`, and is not `data` (it collides with the data folder). The first character is alphanumeric so that a version folder never collides with the installer's own dot files (`.current`, `.previous`, `.last-build.log`, `.staging-*`). |
| `license` | string | yes | SPDX expression. Shown to the user before install. |
| `protocol` | integer | yes | `3`, or `2` for an extension written before protocol 3. |
| `roles` | string array | yes | The extension's types (section 1.1): at least one known type, `emulator`, `launcher` or `store` (`store` needs protocol 3). Types must be unique. MyGS ignores unknown types. |
| `adapter` | string | yes | Relative path of the adapter executable inside the install folder. Follows the relative path rule below. |
| `games_folder` | string | no | The folder the extension's games install into inside a game location (`<location>/<games_folder>`), unless the owner chose another folder for it. One folder name of 1 to 64 characters: no `/`, `\`, NUL or control characters, not `.` or `..`, no leading or trailing space or dot. Defaults to the `id`. |
| `[assets].icon` | path | yes | Square image. |
| `[assets].logo` | path | yes | Wide image. |
| `[assets].badge` | path | yes | The mark of the source tag on the covers of the extension's games, in place of the generic mark. Drawn as is (not recoloured) on a dark tag, so a white mark reads best. Shown when it is a PNG or an inert SVG of at most 256 KiB (the icon rules, section 5.4); otherwise the generic mark stays. |
| `[assets].background` | path | no | Page background. |
| `[[channels]]` | array of tables | no | Update channels, in the order the app lists them; at most 8. Without any, the emulator has one Stable channel of full releases. See section 4.2. |
| `[[channels]].id` | string | yes | `[a-z0-9-]`, 1 to 32 characters, unique among the channels. Stored as the owner's choice. |
| `[[channels]].name` | string | yes | Display name, 1 to 32 characters, no control characters. |
| `[[channels]].tag` | string | no | Regular expression (Rust `regex` syntax) on the release tag, at most 256 characters; must compile. Absent takes any tag. |
| `[[channels]].prerelease` | bool | no | When set, the release's pre-release flag must equal it. |
| `[[channels]].default` | bool | no | The channel followed unless the owner chooses another. At most one; the first channel when none is marked. |
| `environments` | string array | no | Protocol 3. Shared Windows environments this extension owns, at most 4. Each key is 1 to 32 characters: a lowercase letter, then lowercase letters, digits, `_` or `-`; unique. MyGS creates `ext-<id>-<key>` once, never deletes it. |
| `[[launcher_for]]` | | | Removed. An older manifest with it still installs; the key is reported as unknown and ignored. |
| `[install.release].asset` | string | yes, if `[install.release]` is present | Release asset file name, after placeholder expansion. Must be a single non-empty file name: no `/`, no `\`, no NUL, and not `.` or `..`. Its suffix selects the archive kind (section 3). |
| `[install.release].sha256_asset` | string | yes, if `[install.release]` is present | Name of the checksum asset, after placeholder expansion. Same file name rule as `asset`. |
| `[install.source].depends` | string array | no | Executable names (`[A-Za-z0-9._+-]`, 1 to 64 characters), each looked up on `PATH`. A source build is refused and the missing names are shown to the user. Library or package names cannot be checked and do not belong here. Never installed by MyGS. |
| `[install.source].submodules` | bool | no | Fetch submodules. Default `false`. |
| `[install.source].build` | array of argument arrays | yes, if `[install.source]` is present | Build commands, run in order. Must not be empty. |
| `[install.source].stage` | array of argument arrays | yes, if `[install.source]` is present | Commands that copy the result into `{stage}`. Must not be empty. |

Relative paths (`adapter`, `[assets]` paths) are made of normal components only:
no `.` or `..`, no empty segments, no leading `/`, and no trailing `/`. `bin/a`
is valid; `./a`, `a/../b`, `a//b`, `/a` and `bin/` are not.

At least one of `[install.release]` and `[install.source]` must be present. Each
command is a non-empty argument array whose first item is not empty. The manifest
is at most 64 KiB.

MyGS ignores unknown manifest keys at any level and logs their names. A release
can include optional keys that an older host does not yet understand.

Placeholders:

| Placeholder | Where | Value |
| --- | --- | --- |
| `{version}` | `asset`, `sha256_asset` | The manifest `version`. |
| `{arch}` | `asset`, `sha256_asset` | `x86_64` or `aarch64`. |
| `{asset}` | `sha256_asset` | The resolved `asset` file name. |
| `{stage}` | `build` and `stage` commands | Absolute path of the staging directory. |

`{stage}` is the only placeholder allowed in commands. Any other placeholder, and
an unclosed `{`, makes the manifest invalid.

Assets: PNG and WebP for `icon`, `logo` and `background`; SVG only for `badge`,
which MyGS renders only through an image element. Each file must be at most 2 MiB.
MyGS caches assets and serves them to remote devices.

### 2.3 Source URL

Version 1 accepts an `https://` repository URL on GitHub, GitLab, Bitbucket or a
Forgejo or Gitea server, optionally with a tag. The path is `/<owner path>/<repo>`:
one owner segment on github.com and on a Forgejo or Gitea server, one to four on GitLab
and other hosts (for example GitLab group paths); a trailing `.git` is accepted.

- github.com, gitlab.com and bitbucket.org are recognised by name with no request.
- Any other host is probed once at inspect: `https://<host>/api/v1/version` answering
  JSON means a Forgejo or Gitea server; else
  `https://<host>/api/v4/projects/<url-encoded owner/repo>` answering JSON means
  GitLab; else the inspect is refused with `forge-unknown`. The forge is kept in
  `.source.json` (`forge`) and updates use it without probing again. An old record
  without `forge` reads as GitHub.
- Tag forms are `/tree/<tag>` or `/releases/tag/<tag>` on GitHub and Forgejo or
  Gitea, and `/-/tree/<tag>` or `/-/releases/<tag>` on GitLab. A tag on the URL is
  the ref.
- Bitbucket has no release list, so a Bitbucket repository installs from source
  only: a release install is refused with `releases-unavailable`, and a source build
  clones `https://bitbucket.org/<owner>/<repo>.git`.
- Without a tag, the forge is asked for its latest full release (not a pre-release). A project
  without one is used through a test release (section 4.2). A tag name follows the same rules as a tag in the URL.

To list an extension in the store, see [SOURCES.md](SOURCES.md).

The manifest, the commit and the release package must all come from one Git ref:

- With a tag, that tag is the ref.
- Without a tag, the tag of the latest stable release is the ref, else that of the test release
  section 4.2 picks.
- Only when the repository has no release (or the named tag has no release) does
  MyGS use the named tag or, with no tag, the default branch HEAD, and then only a
  source build is possible. A default branch name that contains `/` (for example
  `release/x`) is refused, so such a repository must publish a release.

A default branch that is ahead of the latest release is therefore ignored: the
manifest `version` and the package always belong together.

## 3. Release package

- An archive named by `install.release.asset`, attached to the repository's release
  for the tag. Its suffix selects the archive kind: `.tar.zst`, `.tar.gz`, `.tar.xz`
  or `.zip`.
- The archive root holds `myextension.toml`, the adapter and the assets, plus
  whatever else the emulator needs. Nothing is nested under a top folder.
- `{arch}` is `x86_64` or `aarch64`.
- The package asset and its unpacked tree are each at most 4 GiB.
- Checksum sources, in order:
  1. The manifest's `sha256_asset` asset. Its first whitespace-separated token is the
     64-character lowercase hex SHA-256 of the archive; other tokens (a file name)
     are ignored. The file is at most 1 KiB.
  2. A sibling asset named `<asset>.sha256`, with the same content rule and limit.
  3. A sibling asset named `SHA256SUMS`, at most 64 KiB. Each non-empty line is
     `<64 lowercase hex> <name>` with an optional `*` before the name; the name
     must match the asset's file name exactly.
  4. The host's own asset digest, when the forge provides one:
     `sha256:<64 lowercase hex>`.
- A download that does not match its checksum is refused with `release-checksum-mismatch`, and a
  damaged, too large or unsafe archive with `release-archive-unsafe`.
- A release with no checksum from any of those is refused with
  `release-checksum-missing`. Signature files such as `SHA256SUMS.sig` are not
  verified yet, because there is no key to verify against.
- MyGS extracts into a temporary folder with its own readers for all four archive
  kinds, not a tar command. Entry paths must be relative with no `..`; entries that
  are absolute, escape the target, or are hard links, devices, FIFOs or sockets are
  refused. Relative links inside the package are allowed and are created only after
  every regular file and directory, so no entry can be written through a link. Files
  keep only their executable bit. Then MyGS checks the whole tree. The package is
  rejected when:
  - any link is absolute, dangling, looping, or resolves (through its whole chain)
    to a place outside the package;
  - it holds anything other than regular files, directories and links (no devices,
    FIFOs or sockets);
  - an asset named in `[assets]` is not a regular file (a link is rejected) or is
    larger than 2 MiB;
  - the adapter is not an executable file (a link to one is accepted);
  - the packaged `myextension.toml` has a different `id` or `version` than the
    manifest MyGS read from the repository.

MyGS downloads the asset for this architecture and verifies the checksum before
extracting. If the release has no matching asset, MyGS falls back to the source
build when `[install.source]` exists. A release that has the asset but no checksum,
or whose checksum does not match, is an error and does not fall back.

## 4. Source builds

When MyGS installs from source it:

1. Shows the commit and the exact commands from `build` and `stage`, and waits for
   the user to confirm.
2. Clones into a temporary build directory (with submodules when requested) and
   checks out the commit shown.
3. Runs each command as an argument array, never through a shell, as the user,
   never as root, with the root of the clone as working directory. Commands see
   only the environment variables `PATH`, `HOME` and `LANG`. A build that needs
   others (`CC`, `PKG_CONFIG_PATH`, `VULKAN_SDK`) must set them itself, for example
   by running `env` as the command.
4. Runs the `stage` commands, with `{stage}` in every command set to a temporary
   staging directory, then moves that directory to the version folder. The
   commands must put the adapter and every asset at their manifest paths under
   `{stage}`. MyGS copies `myextension.toml` into the staging directory itself.
   The result must pass the package rules in section 3.
5. Refuses the build and reports executables from `depends` that are not on `PATH`, by name. MyGS never installs packages.

### 4.1 Install layout and lifecycle

- Code: `~/.local/share/mygs/extensions/<id>/<version>/`.
- Adapter data: `~/.local/share/mygs/extensions/<id>/data/`.
- Installer files in `~/.local/share/mygs/extensions/<id>/`: `.current` and
  `.previous` (one version string each), `.last-build.log`, and the update files of
  section 4.2 (`.channel`, `.releases.json`, `.update.json`). Staging folders are
  named `.staging-*`.
- The previous version is kept for rollback for 14 days after the current one was
  installed (the modification time of `.current`); the automatic storage cleanup then
  retires it, with the `.staging-*` and `.repair-old-*` leftovers of an interrupted install
  or repair, and never touches `data/` (`mygs_extension::sweep`). Each version folder holds its own
  `.source.json` (written at install); a rollback copies it to `<id>/.source.json`, so
  the record always describes the version in use. A version installed without one keeps
  the repository URL and loses its commit and build method.
- Repair reinstalls the installed version (same summary and runs-as-you confirmation). It needs the
  network, and refuses another commit or package than the record names with `release-changed`. It
  replaces its folder in one swap, keeps `.previous` and rewrites the record. A build of
  the version `.previous` names that is not the kept one takes its place once it is ready (native extensions only: a
  recomp still refuses it); for the
  kept one itself `extensions.install_release` switches back to it (section 4.2). A missing version folder is put back
  with a plain rename; an interrupted swap leaves `.repair-old-<version>`, which the next
  install or repair removes. The host stops the adapter afterwards, so the next call runs
  the new files. Install, update, repair and rollback delete `<id>/.page-cache.json`
  and the old protocol 1 `<id>/.schema-cache.json`. Reading the extension page
  writes the page cache again so a disabled extension still has its settings page.
- `.disabled` holds the `/mygs/v1` ids of the emulator's games from before it was
  disabled, so a launch or action request for one of them answers `extension-disabled`
  after a host restart.
- Installs, updates, rollbacks and removals of one extension must not run at the
  same time. MyGS serializes them.
- After install MyGS starts the adapter once. If `hello` fails, the install is
  rolled back and the error is shown.
- Updates are checked once a day and on request (section 4.2). They are never applied
  automatically.
- Removing an extension keeps the data folder unless the user ticks "Delete
  emulator data" and confirms a second time.

### 4.2 Release channels and updates

MyGS reads the repository's releases from its forge, newest first by publish date: GitHub
(`GET /repos/<owner>/<repo>/releases?per_page=100`), GitLab
(`/api/v4/projects/<owner>/<repo>/releases`) or Forgejo or Gitea
(`/api/v1/repos/<owner>/<repo>/releases?limit=50`). Drafts never count. A release belongs to
the first channel, in manifest order, whose `tag` expression matches its tag and whose
`prerelease` (when set) equals its pre-release flag; a release no channel takes is not
listed at all. A release counts for a channel only when it carries the package asset and at
least one checksum source (section 3); `{version}` there is the tag without a leading `v`
(`v0.8.0-testing.1` gives `0.8.0-testing.1`), and the packaged manifest must have that
version. Bitbucket has no release list, so a release check there finds nothing.

A manifest without `[[channels]]` has one implicit channel:
`{id = "stable", name = "Stable", prerelease = false, default = true}`, so only full
releases are offered.

**Test releases.** A project without any stable release is used through its pre-releases, marked as
test releases:

- An install without a tag asks for the latest stable release. Only when there is none is the
  release list read and one test release taken. A stable release that cannot be installed is refused
  as always. Drafts never count, and a list that cannot be read is an error, not a project without
  releases.
- The mark is the forge's own pre-release flag, never a word such as "beta" in a tag or version. A
  stable release named `v1.0.0-beta.1` is a stable release. GitHub, Forgejo and Gitea have the
  flag. GitLab only knows releases that are not published yet and Bitbucket has no releases, so
  they work as if there were no test releases.
- **Numbered ones first.** A release is numbered when its tag is itself a version: an optional `v`,
  then at least two numbers with dots (`v0.9`, `1.2.3-beta.4`, `2026.12.21`). A version inside a tag
  (`game-1.2`, `nightly-1817-90d2936b`) does not count, and neither does `v12`. The highest numbered
  release that can be installed (a package for this machine and a checksum) is taken. Only when
  there is none is it the latest of the others by publish date. When nothing can be installed, the
  refusal (or the source build) is that of the first in this order.
- Numbered releases go by version: number by number, a missing one counts as 0, and a release above
  its own pre-releases. After the numbers come identifiers separated by `.`, `-` or `_`, compared as
  a word and the number behind it: `1.0.0-beta.2` is older than `1.0.0-beta.10`, `beta9` than
  `beta10`. An identifier that is neither, or that can be a commit (7 to 40 hex characters with a
  digit, also behind a `g`), ends the comparison; a date right behind a word (`beta.20261221`) is
  its number. Publish date and then tag
  decide only between equal versions, so an old release that is published again is not newer. The
  order in which the forge lists releases never matters.
- An installed numbered test release is offered the release an install would take, when that one is
  higher. It is never offered one that is not numbered.
- A test release without `myextension.toml` and `recomplauncher.json` at its tag cannot be installed
  and is passed over, also by an install without a tag.
- An installed test release that is not numbered counts from the publish date of its install
  (`published_at` in `.source.json`), since a nightly is often made again under the same tag. A
  record without it uses the date the list has for the tag now. It is offered that same release when
  it was published later, else a later one of its own kind. Without a recorded date, and when the list does not show the installed
  one (deleted, or beyond the first page), it has no date: it is offered the latest of its own kind, and a numbered
  release only when no other kind is left. A new file behind the same tag shows no update.
- The first stable release published after the installed test release is offered whatever its version
  says, and one with a higher version whatever its date says. Any stable release, also one that
  cannot be installed or has a tag MyGS cannot use, stops the offers of test releases. An installed
  stable release is never offered a test release on the default channel.
- Stable releases and the channels a manifest declares keep their order by date. A project that
  declares channels and has only test releases installs the one above; the chosen and the default
  channel stay as they are. The Beta channel of a recomp follows the order above.
- The owner can install any listed release by hand, also a nightly. Nothing is installed without the
  owner.
- An app says that it marks test releases with `test_releases: true` on the inspect. Without it a
  project that has only test releases is read from its default branch, as one without releases: a
  source build, or `release-missing`. An app that does not mark test releases can still show them
  without a mark in the version list of an installed extension: one that was built from source, or
  whose project withdrew its stable releases.

The channels are read from `myextension.toml` at the tag of the newest listed release, or of the
test release an install would take when there is no stable one (a raw
file read), so a project can add or rename channels with a release. The result is kept for
that tag and read again only when a newer tag appears:

- The file is there: its `[[channels]]` are used. A file MyGS cannot parse, or one that names
  another emulator, counts as absent.
- HTTP 404 (no such file at that tag): the installed manifest's channels are used (for an
  emulator not installed yet, the inspected one's), and the miss is remembered for that tag.
- Any other failure (network error, other HTTP status): the whole check fails like a failed
  release-list read. The stored list and offer stay as they were, and the check is tried
  again as other failed checks are.

What a channel offers ("newer" is a later publish date): the newest release of its own; for
a channel that is not the default, the default channel's newest release when that is newer
(a Testing follower still gets a newer Stable release). A channel with no release of its own
offers nothing and is listed as such.

Old hosts refuse unknown manifest keys (section 2.2), so a manifest with `[[channels]]` is
refused by a host from before channels were declared in the manifest.

Checks:

- The host checks every installed emulator 5 minutes after it starts and then 24 hours after
  that emulator's last check (stored, so a restart does not check again), one emulator at a
  time and only while no game owns the host. While Quiet mode while streaming is on (the
  default) and a stream is live, the daily loop waits and runs the due checks after the last
  stream ends. Quiet mode does not hold checks on request. A failed check is tried again after 10
  minutes, then 30 minutes, then 2 hours, then at the daily time. Checks on request run at
  once but are refused while a game owns the host ("Updates are not checked while a game is
  running."); a channel change then is saved and answered from the stored list.
  `MYGS_EXTENSION_UPDATE_CHECKS=off` turns the daily loop off.
- A check makes one request (the release list), plus a read of `myextension.toml` at the
  newest tag when that tag is new. With an update to offer it also reads that release, for
  `agreed`; one that has no package after all is passed over until the next check. It never downloads a package. On HTTP 403 or 429 no
  request is made until the time the server gives (`retry-after` or `x-ratelimit-reset`, at
  most a day), one hour when it gives none.
- When the list holds only test releases, the latest stable release is asked for too (one request),
  since it can be on a later page. A first page full of test releases without a numbered one is read
  on, five pages at most.
- An update is the newest release of the chosen channel (the default channel's when the
  chosen one offers nothing) when it was published after the installed release and was not
  skipped. The installed release's date comes from every published release, also one no
  channel takes, so an installed release outside the channels is never "updated" to an older
  one; only a version the release list does not show (a source build, or a deleted release)
  is offered any other version.
- A repository without any release is asked for its latest version instead (source builds).
  Releases that exist but that no channel takes offer nothing; the stored list is kept. It posts
  one notification (key `extension-update:<id>`, title "<Name> <version> is available",
  body "<channel name> channel" naming the release's own channel, or "Test release" for one the
  followed channel does not carry, action `extension_update` with
  `{id, tag, version, prerelease, agreed}`). An offer stored by an older host (no `tag`) is notified once.
  Installing an older version offers (and notifies) the newer one again. Installing or
  skipping it, a check that finds nothing newer, or removing the emulator resolves it.

Files in `<id>/`:

- `.channel`: the id of the channel the owner chose. Absent, or an id the emulator no longer
  declares (an old `beta` or `nightly` included), means the default channel. Kept across
  updates and rollback.
- `.releases.json`: the last list read (channels, the releases a channel takes, every
  published release's tag, version, date and mark, `tests`: the test releases while there is no
  stable one, the `myextension.toml` text with the newest
  tag it was read at, or no text when that tag had none, and `refused`: tags an install found without a package of
  their own version, never installable again), so the version list opens without a request.
- `.update.json`: `{available, version, tag, channel, prerelease, agreed?, checked_at, skipped}`. An install or
  rollback keeps `checked_at` and `skipped` and works out the offer again from
  `.releases.json`.
- `.source.json` also records the release `tag` and the `channel` at install (none for a
  first install without a chosen channel), `prerelease: true` for a test release, its `published_at`, and the package as
  `file: {name, sha256}`. It is kept
  per version, so a rollback has the right mark. A cached release list that knows the installed
  release wins over it, so the mark goes when a project makes the same release a stable one.

Control requests (local owner only):

- `extensions.releases {id, refresh?}`: `{channel, channels: [{id, name, default,
  prerelease, newest?: Release}], releases: [Release] (newest first, at most 30),
  installed: {version, prerelease, tag?, channel?}, update?: {version, tag, channel, prerelease, agreed}, skipped?,
  checked_at?, error?}`. `channel` is the id of the channel followed (the default one unless
  the stored choice exists). `channels` lists every declared channel in manifest order, also
  one without releases; `prerelease` is true when its rule asks for pre-releases. A `Release`
  is `{tag, version, channel, published_at, prerelease, installable, notes_url}`, `channel`
  being the id of its own channel, or null for a test release no channel takes. Those are listed
  only while the project has no stable release. The one that is offered and the newest that each channel names
  are always in the list.
  Before the first check `channels` comes from the
  installed manifest. Without `refresh` it answers from the stored files. `error` is `rate-limited`, `unreachable`, or `not-github` when there is
  no repository source to check.
- `extensions.set_channel {id, channel}`: refuses an id the emulator does not declare
  ("Unknown channel."), else saves `.channel`, checks, replies as `releases`.
- `extensions.skip_update {id, version}`: stores `skipped`, replies as `releases`.
- `extensions.check_updates {id?}`: checks one or all; `{updates: {<id>: {available,
  version, tag, channel, prerelease, agreed, checked_at} | null | {error, code}}}`. `extensions.list` gives
  each emulator's stored check as `update: {available, version, tag, channel, prerelease,
  agreed, checked_at, skipped}`, and `prerelease` for the installed version, always present.
- `extensions.inspect {url}` also returns `channels` and `releases` for a repository that is
  not installed yet. `summary.prerelease` is always present: whether the release is a test release. `summary.tag` is the tag of the release used, null for a
  build of the default branch. `test_releases: true` in the request asks for test releases.
- `extensions.inspect {url, tag}` and `extensions.inspect {id, tag}` read one release, with the same
  reply. `summary.agreed` is what the owner agrees to: `{repository, tag, commit, method, prerelease,
  file: {name, sha256} | null, launcher}`.
- `extensions.install` and `extensions.install_release` need that `agreed` back, unchanged. The
  release is read again straight before the download, and anything different, or no `agreed`, is
  refused with `release-changed`. A test release that was made stable meanwhile, with all else equal,
  is not another release. The kept `.previous` is only used when its record names the agreed commit,
  method and package.
- An offered update of a recomp that starts other programs than the installed version has
  `launcher: null`. Its job downloads the package and asks the owner, compared with the installed
  file, before anything is replaced or run. A native extension is not asked about: its update is one
  press, bound to `agreed`.
- `extensions.install_release {id | url, tag, agreed, confirm_runs_as_user: true, channel?}`: starts
  a job of kind `extension-install` and returns `{job_id}`. The job shows in Downloads with
  its step (Preparing, Downloading with bytes, Checking, Installing) and can be cancelled
  until the new version is put in place; a cancel that arrives after that leaves the job
  Completed. It keeps every check of section 3 and the runs-as-you confirmation, and refuses
  to start while a game owns the host. Only the release package of the tag's own version is
  installed: a tag whose packaged manifest names another version, or that has no package,
  fails with "This release has no package MyGS can install." (never a source build) and is
  not offered again. Every run of the job
  compares the release with `agreed`; a refused one takes `agreed` out of the stored offer. Any listed release can be installed, also an older one; the version
  `.previous` names is switched back to from its kept folder when that is the release agreed to. A job admitted by an earlier
  host process is not resumed, except one that waits for the owner: Resume starts it over. `extensions.install` stays for source builds.

## 5. Adapter protocol

### 5.1 Framing

MyGS starts the adapter executable directly. Messages on stdin and stdout are a
4-byte big-endian length followed by that many bytes of UTF-8 JSON. The maximum
message size is 1 MiB. Anything on stderr goes to the MyGS log.

Request, sent by MyGS:

```json
{"id": 7, "method": "library.list", "params": {}}
```

Success response, sent by the adapter:

```json
{"id": 7, "result": {}}
```

Error response:

```json
{"id": 7, "error": {"code": "string", "message": "string"}}
```

`id` is an integer chosen by MyGS; the adapter must echo it. `code` is a short
kebab-case string. Protocol 2 defines `unknown-method`, `invalid-params`,
`not-found` and `failed`. `message` is a sentence for the user.

Notification, sent by the adapter, has no `id` and gets no answer:

```json
{"method": "library.changed"}
```

An unknown method must be answered with an error whose `code` is `unknown-method`.
In every message object, unknown fields are ignored: the adapter ignores them in
`params`, and MyGS ignores them in `result`.

### 5.2 Lifetime

- MyGS starts the adapter on first need, stops it after 10 idle minutes, and
  restarts it with backoff after a crash. The error is shown on the emulator page.
  A crash while the adapter is idle is noticed on the next call, and that first call
  returns an error; MyGS does not restart the adapter transparently inside it.
  Idle adapters are stopped by a 30 s maintenance tick, never while a call is in flight.
- Timeouts: 5 s per call, 60 s for `library.list`. On a timeout MyGS keeps the last
  cached library. A store adapter's calls have their own (section 12).
- After a crash during a call, MyGS restarts the adapter once and asks a read again once:
  `hello`, `library.list`, `page.describe`, `values.get`, `account.get`, `store.library`,
  `store.plan_install`, `inputs.check`, `versions.list`, `updates.check`, `mods.list`. A job or
  launch method (`job.plan`, `launch.plan`, sign-in steps) is never asked again by itself; the
  job or launch fails with a typed code.

### 5.3 Isolation

- The adapter gets a minimal environment (`PATH`, `HOME`, `LANG`). It has no MyGS
  credentials, pairing keys or sockets in its environment. A protocol 3 adapter keeps its own
  secrets through the host (`secret.*`, section 13), never in files.
- Its working directory is the extension data folder.
- Every path the adapter returns must be absolute, exist, and be inside the
  install folder, the data folder or a folder the user added. MyGS rejects anything
  else. `launch.plan` has stricter rules (section 5.4).
- Remote devices never reach an adapter. `myhost` applies its permission scopes
  and forwards allowed requests.

Trust model. This is not a sandbox. Adapters, the install-time `hello` call and
source build commands run as the user, with access to everything that user can read
and write, including MyGS's own key and configuration files on disk. The minimal
environment keeps MyGS secrets out of the process environment, nothing more. The
install-time `hello` runs the package's adapter before the install completes.
Installing an extension therefore means running the repository's code as yourself.
The values the adapter reports for its `machine` settings of type `path` or `path_list`
count as folders the user added, so an adapter can widen the folders its own paths may be
in. This is accepted because the adapter already runs as the user.
MyGS must say so in the install confirmation and show the repository, the commit and,
for a source build, the exact commands.

### 5.4 Methods

| Method | Purpose | Feature |
| --- | --- | --- |
| `hello` | Handshake and feature declaration | Required for every adapter |
| `library.list` | Games | `library` |
| `page.describe` | Game or extension page | `page` |
| `values.get` / `values.set` | Values stored by the adapter | `values` |
| `action.run` | Run an ordinary page button | `actions` |
| `job.plan` | Plan an extension job | `jobs` |
| `ask.describe` / `ask.answer` | A question for the player | `asks` |
| `launch.plan` | Plan a game launch | `library` |
| `session.started` / `session.ended` | Tell the adapter when play starts and ends | Optional |
| `library.changed` | Adapter event for changed library entries | `library` |
| `page.changed` | Adapter event for a changed page | `page` |
| `settings.changed` | Adapter event for changed stored values | `values` |

An adapter must implement `hello` and the methods of each feature it declares.

#### `hello`

MyGS sends these parameters.

| Field | Type | Meaning |
| --- | --- | --- |
| `protocol` | integer | `3`, the highest protocol this MyGS speaks |
| `roles_known` | string array | `emulator`, `launcher`, `store` |
| `device` | object | Protocol 3: this machine's facts (section 11.1) |
| `mygs` | string | MyGS version (also sent as `mygs` until extensions have moved over) |
| `features` | string array | `library`, `page`, `values`, `actions`, `metrics`, `jobs`, `live`, `asks` |
| `item_kinds` | string array | Page item kinds understood by MyGS (section 6.2) |
| `surfaces` | string array | `hero`, `panel`, `menu`, `banner`, `overlay` |
| `environments` | object | Protocol 3, only when the manifest declares `environments`: each key made ready to its environment root (an absolute path). A key that is not ready is left out. |

Use the listed features, kinds and surfaces when describing what the adapter
supports and what its pages contain.

The adapter returns these fields.

| Field | Type | Required | Meaning |
| --- | --- | --- | --- |
| `protocol` | integer | yes | Must equal the manifest's `protocol` (`2` or `3`). |
| `version` | string | yes | 1 to 32 characters. Must equal the manifest `version`. |
| `roles` | string array | yes | The set of known types must match the manifest. |
| `store` | object | for the `store` type | `{"name": string, "capabilities": [string], "cloud": ...}` (section 12). |
| `features` | string array | no | Supported features from the list above. Declare `jobs` to plan jobs (see [Jobs](#jobs)), `live` to accept live settings (section 7) and `asks` to ask questions (below). |
| `controllers` | array | no | Wanted virtual controller kinds, `[{"kind": string, "features": [string]}]` (section 9). |
| `metrics` | array | no | Metrics catalog (section 8). |

MyGS logs and ignores unknown roles and features. An unknown controller kind,
a protocol, version or known-role mismatch, or an invalid metrics catalog
makes the handshake fail.

#### `library.list`

Params: `{}`. Result: `{"games": [GameEntry]}`.

| Field | Type | Required | Rule |
| --- | --- | --- | --- |
| `id` | string | yes | 1 to 128 characters from `[A-Za-z0-9._-]`. Unique within this installation. Never contains `/`. |
| `title` | string | yes | Display title, not blank, at most 200 characters. |
| `platform` | string | yes | Platform name from the platform table below (any case, aliases allowed), for example `PS5`, 1 to 32 characters. An unknown name still works but is searched without a platform. |
| `installed` | bool | yes | Whether the game can be launched now. |
| `identity` | object | no | `{"scheme": string, "value": string}`, stable across machines, for example `ps5-title` / `PPSA21567` or `rom-sha1` / a hash. `scheme` matches `^[a-z][a-z0-9_-]{0,31}$`; an extension may use `steam-app` (a Steam app id) so its entry groups with the Steam copy of the same game. `value` is 1 to 128 characters (counted as characters, not bytes) without control characters. Still accepted; MyGS treats it as one more id. |
| `ids` | object array | no | Every id the game is known by, most specific first, each `{"scheme", "value"}` with the `identity` rules. At most 16, no duplicates. See game ids below. |
| `cover`, `background`, `icon` | path | no | Absolute path to a regular PNG or WebP file of at most 2 MiB, inside the install folder, the data folder or a folder the user added. |
| `badges` | string array | no | Short labels shown on the game. At most 8. The badge `cheats` means a cheat file exists for this game. |
| `version` | string | no | Game version for display, at most 32 characters, no control characters. |

Entries that share any id, in `identity` or `ids`, group as one game across machines and
sources. Without a shared id, MyGS keeps entries separate.

#### Game ids

MyGS owns the id schemes and platform names; an extension never names a metadata service.
MyGS reads `ids` in the order sent, then `identity`, and uses them to find the game's
metadata. A well-formed unknown scheme is kept and still groups copies, but finds no metadata.

| Scheme | Value |
| --- | --- |
| `steam-app` | Steam app id, digits |
| `gog-product` | GOG product id, digits |
| `epic-catalog` | Epic catalog item id, 32 lowercase hex |
| `amazon-adg` | Amazon product id, `amzn1.adg.product.` then hex and `-` |
| `itch` | itch.io game id, digits |
| `ps5-title`, `ps4-title` | title id, four capital letters and five digits, for example `PPSA01325` |
| `rom-sha1` | SHA-1 of the ROM, 40 hex |
| `igdb` | IGDB game id, digits |

| Platform | Aliases |
| --- | --- |
| `pc`, `windows`, `linux`, `macos` | `win`; `mac`, `osx` |
| `ps1`, `ps2`, `ps3`, `ps4`, `ps5` | `psx`, `playstation`; `playstation2` to `playstation5` |
| `psp`, `vita` | `psvita` |
| `xbox`, `xbox360`, `xboxone`, `xboxseries` | `x360`; `xsx` |
| `nes`, `snes`, `n64`, `gamecube`, `wii`, `wiiu`, `switch`, `switch2` | `famicom`; `superfamicom`, `sfc`, `supernintendo`; `nintendo64`; `gc`, `ngc`; `ns`, `nintendoswitch`; `nintendoswitch2` |
| `gb`, `gbc`, `gba`, `nds`, `3ds` | `gameboy`, `gameboycolor`, `gameboyadvance`; `ds`, `nintendods`; `n3ds`, `nintendo3ds` |
| `genesis`, `mastersystem`, `saturn`, `dreamcast`, `gamegear`, `segacd`, `32x` | `megadrive`, `md`; `sms`; `dc`; `gg`; `megacd` |
| `atari2600`, `arcade`, `tg16`, `neogeo` | `2600`; `mame`; `pcengine`, `turbografx16` |

Names compare ignoring case. The lists live in `stores/contract/src/identity.rs`.

Matching order: the owner's own choice first, then each id in the order sent, then the title
on the platform. `steam-app`, `gog-product`, `epic-catalog`, `amazon-adg`, `itch` and `igdb`
find metadata (IGDB may hold Epic offer ids, so `epic-catalog` can miss and fall through to the
title); `ps5-title`, `ps4-title` and `rom-sha1` only group copies. An unknown platform
is logged once and its games are matched by title on any platform. When a game's title,
platform or ids change, it is matched again at once.

#### `page.describe`

Params: `{"game": string}`, or `{}` for the extension's own settings page.
`game` is the adapter's game id. An unknown game returns `not-found`. For a protocol 3 game
with a build, MyGS adds `build_dir`, the folder of the build it runs (section 11.4), so the page
can offer Build or Rebuild.

The result is a source description with `sections` and an optional `standard`
support map (section 6). MyGS checks the description and supplies served fields
such as revisions, resolved values and icon keys.

Items and choices may carry an optional `reach` (section 6.2). Adapters need no
change: a description without it works as before, and MyGS sets the reach of every
item it serves.

**Icons.** An `icon` on a section or button is a path relative to the
install folder: no `..`, no link anywhere on the path, a regular PNG or SVG file of at
most 256 KiB. A missing, unreadable, oversized or otherwise unusable icon means no
icon (MyGS logs it once); it is never an error. An SVG is
unusable too unless it passes an allowlist: an optional leading `<?xml ...?>`, comments without
`<` or `--`, text only inside `title`/`desc`, and only the elements `svg g path circle ellipse
line polyline polygon rect title desc defs linearGradient radialGradient stop clipPath mask symbol
use` with unprefixed names. Attributes are limited to presentation and geometry names
(`d fill stroke transform viewBox href ...`), plus `xmlns` (exactly the SVG namespace),
`xmlns:xlink` (exactly the xlink namespace) and `xlink:href`. Values are quoted; `href` and
`url(` point only to `#...`; `&`, `\` and `image-set(`, `expression(`, `javascript:` are refused. MyGS gives each icon a key (the first
16 hex digits of its SHA-256) and serves the bytes to paired devices by that key. A
path never leaves the host.

#### `values.get` and `values.set`

`values.get` takes `{"scope": "game" | "machine", "game": string}`. Include
`game` only for the `game` scope. The result is `{"values": {item_id: value}}`
for the requested scope.

`values.set` takes the same scope and game plus a `values` map keyed by item
id. A null removes the stored value at that scope. The result has the same
shape as `values.get` and contains all values still stored at that scope after
the write. MyGS checks values against the page items before calling the adapter.
The adapter can refuse a write with `invalid-params`.

#### `action.run`

Params: `{"game": string, "item": string}`. Omit `game` for an extension
page button. MyGS checks the current page for an ordinary `button` with that id
before the call and describes the page again afterwards.

Return `{}` or `{"message": string}` within 5 seconds. MyGS displays the first
line of the message, up to 200 characters. Use a job for longer work. A button
with `job: true` uses `job.plan`. A button with `launch: true` uses `launch.plan`.

#### `job.plan`

Declare the `jobs` feature to return a worker recipe for a job button. See
[Jobs](#jobs) for the request, result and worker lifecycle.

#### `launch.plan`

See [Standard settings](#61-standard-settings) for a request example and the
types used in `standard` and `applied`.

Params:

| Field | Type | Meaning |
| --- | --- | --- |
| `game` | string | The adapter's game id. Empty for the launch button of the extension's own page (section 6.2): the store's launcher opens, not a game. |
| `standard` | object | Resolved standard settings keyed by registry key. |
| `values` | object | Resolved settings keyed by item id. Game page items take precedence over player items with the same id on the extension page. Items with no resolved value are omitted. |
| `capture` | string | Always `gamescope`: every game runs inside Streamscope. Kept so older adapters still read it. |
| `play` | string | `local` or `stream`. |
| `controllers` | string array | One controller kind per player (the index is the player), as MyGS will present them. |
| `variant` | string | Optional id of a `button` with `launch: true` on the game menu, or of the extension page's launch button (then always present). MyGS checks the id before requesting the plan. |

Result:

| Field | Type | Meaning |
| --- | --- | --- |
| `argv` | string array | Executable and arguments. `argv[0]` is an absolute path inside the install folder or to a job-certified executable in the extension's `<data>/generated/` folder. |
| `env` | object | Environment variables to add. |
| `cwd` | path | Working directory. |
| `writable` | path array | Folders the game writes to (saves, caches). |
| `native_frames` | bool | Deprecated and ignored. Games always run inside Streamscope, whatever this says. |
| `controllers` | string array | One controller kind per player (the index is the player) that the game will see. |
| `controller_profile` | object | Optional host mapping profile, version 1. It wins over the game's per-family and default layouts for MyGS-managed seats. |
| `applied` | object | Optional typed report of the standard values the adapter used (section 6.1). |
| `hdr` | bool | Optional, default `false`. The program renders HDR10 when its environment has `MSS_STREAM_HDR=1` (section 6.1). |
| `exit_codes` | object | Protocol 3, optional. Up to 32 exit code to message pairs. A message is one line of at most 200 characters, or `"ok"` for a normal quit. A listed exit code uses that message; signals keep their usual end reason. |
| `saves` | path array | Protocol 3, optional. Up to 16 absolute save paths, each inside a writable folder or the data folder; `*` is allowed in the last part. After the game exits, MyGS backs up the paths that exist. At backup time MyGS checks each path without following links and refuses a path that is a link or goes through one; wildcard matches that are links are skipped. A backup failure is logged and never fails the session. A backup keeps the newest 10 session-end backups for the game. |

MyGS rejects the plan, and does not start the game, when any of these checks fail:

- `argv` is not empty and no argument contains a NUL character. MyGS checks the
  executable path. For a generated executable it also checks the SHA-256 recorded
  after a completed job of this extension. A missing or changed certification
  fails with `generated-changed`. See [Jobs](#jobs).
- `env` names do not start with `MYGS_` or `MSS_`. Those names are reserved for MyGS.
- `env` does not set any of these names, which MyGS owns for the game's session:
  `DISPLAY`, `WAYLAND_DISPLAY`, `WAYLAND_SOCKET`, `XDG_RUNTIME_DIR`,
  `GAMESCOPE_EIS_SOCKET`, `PULSE_SERVER`, `PULSE_SINK`, `PIPEWIRE_REMOTE` and
  `PIPEWIRE_RUNTIME_DIR`. (`MYGS_EMULATOR_LOCK_FD`, `MYGS_EMULATOR_LOCK_PATH`,
  `MSS_SESSION_RUNTIME` and `MSS_SESSION_FPS_FILE` are also reserved, and are
  already covered by the reserved prefixes above.)
- Each `writable` path is an absolute directory inside the data folder or a folder
  the user added. MyGS creates missing directories without following symlinks.
  Writable directories cannot overlap the install folder.
- `cwd` is an existing directory inside the install folder, the data folder or a
  folder the user added.
- `exit_codes` and `saves` need protocol 3. Each `exit_codes` value is one line of 1 to
  200 characters, or `"ok"`, and there are at most 32 entries.
- Each `saves` path is absolute with no `.` or `..` parts, inside a writable folder or the
  data folder, and there are at most 16 paths. `*` may appear only in the last part.
- Each `controllers` item is a kind MyGS can present (section 9).

MyGS starts `argv` itself. The adapter must not start the emulator.

#### `session.started` and `session.ended`

MyGS calls `session.started` when the game runs and `session.ended` after
teardown. Both take `{"game": string, "session": string}` and return `{}`.
`session.ended` also allows an optional integer `exit_code`. MyGS currently
omits it. The same session id appears in both calls. MyGS keeps the adapter
running between the calls. An `unknown-method` reply is allowed. Other failures
are logged and do not stop launch or teardown.

#### Adapter events

Events go from the adapter to MyGS with no `id`. MyGS reads them as they arrive,
including from an idle adapter. A missing `params` is read as `{}`.

| Event | Params | What MyGS does |
| --- | --- | --- |
| `library.changed` | Optional `games` array of up to 1024 adapter game ids | Reloads the extension library. MyGS currently reloads all its entries. |
| `page.changed` | Optional `game` | Drops the cached page for that adapter game id, or all pages for the extension when omitted, and signals clients to refresh. |
| `settings.changed` | `scope` of `game` or `machine`, optional `game` | Invalidates pages as for `page.changed`. At `machine` scope MyGS also reloads the library and reads machine folders again. |

#### `ask.describe` and `ask.answer`

An extension never asks on its own. MyGS asks it for a question at the moments it names, and
only when the adapter's `hello` lists `asks`. MyGS shows the question on the player's devices,
keeps it until it is answered, and hands the answer back.

`ask.describe` params: `{"moment": string, "game": string, "locale": string}`. `moment` is
`after_install` (a `build`, `download` or `import` job of the game completed) or
`before_launch` (every Play). `locale` is `en` or `ar`. Result: `{}` when there is nothing to
ask, else `{"question": Question}`. Reply `{}` at once when the player has answered for good:
the adapter remembers that, not MyGS.

| Question field | Rule |
| --- | --- |
| `id` | Item id grammar. A game has one open question of its extension at a time: a new one takes the place of the old. |
| `title`, `body` | One line of at most 120 and 240 characters. `body` is optional. |
| `choices` | 2 to 4 `{"id", "label"}`, a label of at most 64 characters. Exactly one has `"default": true`; it is focused and shown first, wherever it was sent, and must be harmless. `"role"` is `safe` or `danger` (unknown words count as `danger`, which is never the default). |
| `starts_job` | On a choice: `true` when choosing it may start a job. |
| `items` | Up to 4 value items (section 6.2) without `scope`, `path`, `secret` or `list`. |
| `reach` | `anywhere` (default) or `host`, for the question or one choice. |
| `translations` | `{"ar": {"title", "help"}}`, `help` being the body; on a choice `{"ar": {"label"}}`. |

A question that breaks a rule is dropped and logged. One whose text holds a path is shown on the
host only.

`ask.answer` params: `{"question": id, "choice": id, "values": {}, "moment", "game", "locale"}`.
Result: `{}`, one more `{"question": Question}` (at most 4 follow the first), or
`{"job": item id}`: a `job: true` button of the game's page, which MyGS plans and runs as if it
was pressed. Only a choice with `starts_job` may lead to a job. The job may not keep the game from
starting: its plan sets `runs_while_playing` or `pauses_while_playing`, and neither `blocks_launch`
nor `changes_software`. An error leaves the question open.

`ask.answer` has 5 seconds. `ask.describe` has up to 4, less when the adapter first has to start:
Play never waits longer than 5 in all. Play goes on whatever the player answers. An unanswered question closes after 24
hours; the adapter is not told, and the next Play asks again. `{}` also closes a question that is
still open. While any job of the game is
unfinished MyGS does not ask.

A paired device may take a `starts_job` choice when the owner allows installing from other
devices. The button then needs no `remote: true`.

### 5.5 Game ids

MyGS game id is `<extension id>/<adapter game id>`. Neither part contains `/`, so
the id has exactly one `/`.

## 6. Settings

### 6.1 Standard settings

Protocol 2 uses the following registry keys in a page's `standard` support map.

| Key | Value form |
| --- | --- |
| `display.resolution` | Output size as `"WxH"`. The stored `"current"` choice resolves to the playing device's pixel dimensions before launch. |
| `display.fps` | Integer frame-rate cap, 30 to 360. |
| `display.refresh_rate` | Integer Hz for local play. Automatic is stored as null and omitted from the launch request. |
| `display.vrr` | Boolean variable refresh rate. |
| `display.hdr` | Boolean HDR, fixed for the session. |
| `perf.upscaling` | Boolean Upscaling switch. Off renders at 100 % of the resolution. |
| `perf.upscaler` | `dlss`, `fsr`, or `xess` while upscaling is on; `none` in the launch request when it is off. |
| `perf.render_scale` | Render quality: an integer percent, 1 to 100, of the resolution. `100` in the launch request when upscaling is off. |
| `perf.low_latency` | `off`, `on`, or `boost`. |
| `perf.frame_generation` | `off`, `2x`, `3x`, or `4x`. |

An adapter returns optional defaults from `page.describe {}` and per-game differences
from `page.describe {game}`. Game declarations replace defaults one key at a time.
For games without a source declaration, MyGS derives support from the compatibility tool and capture
route where applicable. A source declaration takes precedence over compatibility tool support.
Keep these keys in `standard`. They are reserved and cannot be page item IDs.

A support entry has these fields.

| Field | Meaning |
| --- | --- |
| `level` | Required. `honoured` accepts the value with either applier. `override` requires `applier: mygs` and forces the value outside the game. `fixed` gives a read-only value and requires exactly one entry in `values`. `unsupported` hides the row. |
| `applier` | `source` (default) leaves application to the adapter. `mygs` uses the host's apply path if available for the route. |
| `live` | `live`, `reconnect`, `restart`, or `next_launch` (default). This describes when the route can take the change. |
| `values` | Up to 64 values in registry form. Omit it or use an empty list for all registry values within the bounds. |
| `min`, `max` | Optional integer bounds. When both are present, `min` must be at most `max`. |
| `requires` | Up to four conditions, all of which must hold. `play` accepts `local` or `stream`. `capture` accepts `gamescope` or `none`; `native` and `layer` never hold. |
| `method` | Optional for `perf.upscaler` and `perf.frame_generation`. Use a single line of 1 to 32 characters, such as `fsr` or `lsfg`. |
| `choices` | `perf.upscaler` and `perf.render_scale` only, in place of `values`: up to 8 `{"value", "label"}` entries, ascending for render quality. `label` is optional, 1 to 24 characters. |
| `default` | `perf.upscaling`, `perf.upscaler`, `perf.render_scale` and `perf.low_latency` only: the value used when nothing is stored, before the registry default. It must be an allowed value. |
| `render_sizes` | `perf.render_scale` only: up to 8 `"<w>x<h>"` sizes the source really renders at, ascending by height, each dimension 64 to 8192. A Render quality label then shows the listed size whose height is nearest to the computed one (a tie takes the larger). A malformed list is dropped on its own. |

`display.resolution` is the one size of the whole chain: game output, window, capture,
stream and player. Upscaling never changes it.
The three upscaling rows appear only when the source announces an upscaler. A source that
declares `perf.upscaler` alone gets the switch and the registry's render quality steps.
AstroPort on an NVIDIA GPU declares:

```json
"standard": {
  "perf.upscaling": {"level": "honoured", "default": false},
  "perf.upscaler": {"level": "honoured", "values": ["dlss"], "method": "dlss"},
  "perf.render_scale": {"level": "honoured", "choices": [
    {"value": 50, "label": "Performance"},
    {"value": 63, "label": "Balanced"},
    {"value": 87, "label": "Quality"}
  ], "default": 63, "render_sizes": ["1920x1080", "2432x1368", "3328x1872"]}
}
```

MyGS drops each malformed declaration or unknown key individually and keeps the rest
of the page. An undeclared resolution, frame rate or HDR entry defaults to
`honoured`, `source`, and `next_launch` for older protocol 2 adapters. Other
undeclared keys are unsupported unless MyGS has a handler. The MyGS lsfg-vk frame
generation path is available only for local play. A source can refuse it with
`unsupported`. Leaving it off injects no layer environment variables, so the
owner's existing lsfg-vk profiles still apply.

The served map is evaluated for the viewer. The local owner sees local play with no
capture, and paired devices see streamed play. Refresh rate
support appears only for local play. Resolution and frame rate are **Next start**
under Streamscope. HDR is always `next_launch` in
the support map. The extension launch request
offers SDR for a stream (`display.hdr: false`), so an adapter that does not
know about HDR renders SDR as before. An adapter whose program can render HDR10
answers `launch.plan` with `"hdr": true`. MyGS then sets `MSS_STREAM_HDR=1` in
the game's environment when all of these hold: the receiver offered HDR, the
resolved `display.hdr` setting is on, and the stream really starts in HDR. Streamscope then offers
HDR10 swapchains, as for other games. Without the variable the program renders
SDR.

A `page.describe` result can declare frame-rate support without adding a Display
item.

```json
{"sections":[],"standard":{"display.fps":{"level":"honoured","live":"live","values":[30,60]}}}
```

For a launch, MyGS resolves the stored value from game on device, device, game, host
and finally the registry default, using the scopes the key supports. It evaluates
support for that route and uses a fixed value where declared. For an ordered
choice outside the allowed values, MyGS selects the highest allowed value at or below
the request, or the smallest allowed value if none is that low. Resolution is
ordered by pixel count, then width. For other choices it selects the first allowed
value. MyGS applies its own supported values and sends source-applied values in
`launch.plan`. It always sends resolution, frame rate and HDR for compatibility,
along with the existing protocol 2 launch fields where applicable.

Example `launch.plan` parameters for a streamed game.

```json
{
  "game":"game-a",
  "standard":{"display.resolution":"1920x1080","display.fps":60,"display.hdr":false},
  "values":{},
  "capture":"gamescope",
  "play":"stream",
  "controllers":["generic"]
}
```

`values` contains the resolved page settings keyed by item ID. `variant`, when
present, names a launch button on the game's menu. The result can include an
optional typed `applied` object such as `{"display.resolution":"1280x720","display.fps":60}`.
Report the values the adapter actually used, including fixed output or output that
differs from the requested mode. Use only the nine keys above, with the types in
the table. MyGS ignores unknown keys and refuses launches with invalid report
types or output it cannot deliver. An omitted field means the adapter did not
report applying that value.

Render scale and upscaling determine internal rendering. Resolution and frame
rate describe delivered output. MyGS validates source output and uses a single
effective plan for capture, encoding, negotiation, decoding and presentation. A
small fixed output such as `"256x240"` is delivered at that size, subject to
whole-number nearest-neighbour expansion if the encoder cannot take it. The
playing device keeps its saved preference for the next game.

Display overrides belong to the playing device and game. Performance overrides
and defaults belong to the game and host because they apply on the host GPU.
Each standard setting has one stored value.

MyGS resolves player values for the playing device. It checks the device's
per-game value, the device's per-extension value, the adapter's per-game value
on a game page, the adapter's global value, then the item default. MyGS skips
a stored value the item no longer accepts and tries the next source. It sends
resolved values in `launch.plan`, and for live changes in the `settings.apply`
message on the session socket (section 7).

MyGS stores device values in `clients/<uuid>/emulators/<ext>.json` and
`clients/<uuid>/games/<id>.json`. The host's own app uses its device identity
from `local/identity`. The adapter stores only the values shared by devices:
machine values and its global defaults at `machine` scope and per-game
machine values at `game` scope. These are the only values exchanged by
`values.get` and `values.set`. The adapter receives no raw device overrides.

A paired device reads and writes its own player settings through the page routes
below (`PUT /mygs/v1/extensions/<id>/values`). A machine field is refused with
`read-only-setting`. An emulator cannot be removed from a host by a paired
device, but each device chooses its own player settings for it.

#### Paired devices

Protocol 2 hosts serve the paired form of a description at
`GET /mygs/v1/games/<id>/page` and `GET /mygs/v1/extensions/<id>/page`. The page
revision is the ETag. A matching `If-None-Match` returns 304 with an empty body.
Content rows, cards and toggle lists are served as page items. Paired descriptions
omit path, list and secret items and the folder on content rows. Icons and card
images use content keys at `GET /mygs/v1/extensions/<id>/icon/<key>`. The badge is
served the same way: its key is `badge` on each extension of `GET /mygs/v1/extensions`
(and `extensions.list`) and `extension_badge` on each of its games in
`GET /mygs/v1/library`. Its path never leaves the host. Each of those games also names
its extension in `source_name`, and has `recomp: true` when the extension is a recomp,
whose badge is the icon of its source entry.

The corresponding `PUT /mygs/v1/games/<id>/values` and
`PUT /mygs/v1/extensions/<id>/values` accept
`{"section":"<id>","revision":"<section revision>","values":{"<item>":<value>}}`.
The host resolves the playing device from its pairing and returns the updated
page. A stale section revision returns 409 `{"error":"page-stale"}`. The
client can fetch the page again for current revisions.

A game button with `remote: true` can run on a paired device. Omitting `remote`
leaves the button owner-only. The paired page omits owner-only buttons, with an
exception for a bound job button shown disabled while its job is unfinished. Content
rows, cards and toggle lists remain available independently of a button's
`remote` flag.

An ordinary game button uses `POST /mygs/v1/games/<id>/actions/<item>` with
no body or `{}`. A successful response is 200
`{"message":"<optional user-facing sentence>","page":<paired description>}`.
When the adapter provides no message, the response contains just `page`.
A paired attempt to run an owner-only button returns 403
`{"error":"owner-only"}` before the host calls the adapter.

With extension job support, job buttons (`job: true`) use
`POST /mygs/v1/games/<id>/jobs/<item>`, which returns
`{"job":{"id":"<job id>"},"page":<paired description>}`. A launch
variant (`launch: true`) goes through the normal launch request with its
item id as `launch_action`.

### 6.2 Page items

A description contains sections on the `hero`, `panel`, `menu`, `banner` and
`overlay` surfaces. A game panel section uses one of the MyGS tabs
(`display`, `maintenance`, `advanced`, `about`) or the extension's `source`
tab. See the [mygs-page model](../../core/page/src/model.rs) for the shared vocabulary.

Every section and item needs a stable id unique within the description.
Ids are 1 to 64 characters, begin with a lowercase letter or digit, and
may contain lowercase letters, digits, dots, underscores and hyphens.
Keep stored protocol 1 field keys as item ids so existing values still apply.

| Item kinds | Use |
| --- | --- |
| `switch`, `choice`, `multi` | On/off, one choice or several choices |
| `slider`, `number`, `range` | Numeric controls |
| `text`, `secret`, `path`, `list`, `colour` | Text, masked text, a path, a list of strings or paths, or a colour |
| `toggle_list` | Entries with stable ids that can be turned on or off |
| `info`, `rows`, `cards` | Read-only information, content rows or cards such as trophies |
| `button`, `progress` | An action or a job's progress |

Value items declare the scope where writes are stored.

| Scope | Stored by | Applies to |
| --- | --- | --- |
| `game_on_device` | MyGS | One game on the playing device |
| `device` | MyGS | The extension on the playing device |
| `game` | Adapter | One game across devices |
| `machine` | Adapter | This installation across devices |

A store extension's own page may hold one `button` with `launch: true` on a panel. It opens
the store's launcher (its own client) as a session, the way a game opens: normal admission,
then `launch.plan` with `game` empty and the button's id as `variant`. The session is not a
game: it is never in the library or the play record, and MyGS reads the library again when it
ends. `remote: true` lets a paired device press it. The served page then carries
`launcher_game`, the id a client starts with the button's id as `launch_action`.

An extension's own page uses only `device` and `machine`. A value item can set
a `default`, a `visible_if` condition and a `restart` class of `live`,
`reconnect`, `restart` or `next_launch` (the default). The host checks
descriptions, drops unknown item kinds and resolves the values it serves.

**Reach** (optional, page vocabulary 2). An item, and a `choice` or `multi` option,
may set `reach`: where it may be used.

| Reach | Who may use it |
| --- | --- |
| `anywhere` | Any paired device of the group |
| `remote_switch` | A paired device while the host's remote-management switch for it is on; the host's own app always |
| `host` | Only the host's own app |

- MyGS sets a ceiling: `path`, `secret` and `list` items, `rows` with a `folder`,
  and `text` with `format: command` (launch arguments, environment variables) are
  always `host`; every other item may be `anywhere`.
- An extension may lower an item to a stricter reach, never raise it. A raising
  reach is dropped to the ceiling, a value that is not a string is ignored (the
  ceiling applies), and a reach word MyGS does not know reads as `host`.
- An option is never looser than its item.
- A button's `remote` flag maps onto reach: an absent reach on a button without
  `remote: true` is `host`, with it the ceiling. A button with `reach: host` is
  owner-only even with `remote: true`.
- A paired device is not sent an item or option of an extension page that it may not
  use. `remote_switch` counts as `host` for now: no remote switch is read for these
  pages yet. MyGS checks the reach again on every write, changes in play included.
- While a row is on an owner-only option, a paired device is not sent the row and
  cannot change it, and it cannot reset a row that has such an option. A
  `visible_if` on a row that is not sent is settled by the host first.

## 7. The session socket

MyGS captures every game inside Streamscope, so an extension game never sends frames.
The `native_frames` answer of `launch.plan` and the `native_frames` hello feature are
deprecated and ignored; an older adapter that still sets them runs in Streamscope
. The frame
protocol, the frame `hello` and the Vulkan capture socket (`MSS_VK_CAPTURE_SOCKET`,
`MSS_LAYER_ATTACH_SECONDS`) no longer exist. What remains is the metrics and
live-settings connection.

### 7.1 Environment and roles

MyGS binds a private `SOCK_SEQPACKET` Unix socket and passes the game:

- `MSS_SESSION_SOCKET=<path>`
- `MSS_SESSION_PROTOCOL=2`

An extension accepts `1` and `2` here and connects the same way for either.
The game connects to that socket. Only a connection from the same user is accepted.
MyGS serves one connection at a time. A game connecting is optional. MyGS first sends
`{"type":"welcome","version":2}`. The game's `hello` is
`{"type":"hello","version":2,"frames":false}` (version `1` is also accepted) with no
descriptors, and MyGS answers `{"type":"accepted","version":<the hello's version>,"frames":false}`.
The connection then carries only the messages of 7.2. A game that sends no `hello`
within 90 seconds is disconnected.

A `hello` without `"frames":false` (from an adapter that wants to send its own frames) is not accepted:
MyGS replies `{"type":"refused","version":2,"reason":"frames"}` (`"local"` in local
play), closes any descriptors it carried and keeps the connection open, so the game can
send a frame-less `hello` on it. Any other message with descriptors, or a `frame`, is an
error that closes the connection. If the game disconnects, MyGS accepts a new connection.

### 7.2 Messages

One JSON object per packet, at most 8192 bytes, never with descriptors. MyGS ignores a
message type it does not know. Messages a game sends before its `hello` is accepted are
ignored.

| Direction | Message | Versions |
| --- | --- | --- |
| MyGS to game | `metrics.subscribe` | 1 and 2 |
| game to MyGS | `metrics` | 1 and 2 |
| MyGS to game | `settings.apply` | 2 |
| game to MyGS | `settings.applied` | 2 |
| game to MyGS | `output` | 2 |
| MyGS to game | `session.state` | 2 |

**`metrics.subscribe`** and **`metrics`** are described in section 8:

```json
{"type":"metrics.subscribe","keys":["game_fps"],"interval_ms":250}
{"type":"metrics","t_ms":123456,"values":{"game_fps":59.9}}
```

**`settings.apply`** asks the game to change settings while it runs:

```json
{"type":"settings.apply","id":7,"values":{"display.fps":30,"display.resolution":"2560x1440","speed":2}}
```

`id` is an integer from 1 that increases per connection. `values` holds standard keys
(section 6.1, already clamped) and the game page's item ids (6.2) whose `restart` is `live`;
both share one namespace. `display.hdr` is never sent live. One `settings.apply` is
outstanding at a time.

**`settings.applied`** is the game's answer, with the same `id`:

```json
{"type":"settings.applied","id":7,"applied":{"display.fps":30},"values":{"speed":2},"refused":{"display.resolution":"Not while a level loads."}}
```

- `applied`: the standard keys the game took, with the value it took
  (`mygs_page::standard::Applied`). `display.fps` is 1 to 360, `display.resolution` is
  `<width>x<height>` with each side 2 to 8192.
- `values`: the item ids the game took, with their values.
- `refused`: key to a reason; MyGS keeps its first line, at most 80 characters.
- Each of the three is optional and must be an object when present. A requested key in
  none of them, or a standard key with a `null` value, counts as refused with no reason.
  Keys that were not requested are ignored.
- MyGS waits 5 seconds from the request for the answer. A late answer, an answer with
  another `id`, or no answer leaves the change unapplied: MyGS reports `live-timeout`,
  restarts nothing and saves nothing, and the next `settings.apply` may follow. An answer
  that breaks the rules above is a refusal by the game.
- When `applied` changes the output size or rate, MyGS restarts the stream at that mode,
  then saves what was applied.

**`output`** reports the game's new output mode after an apply:

```json
{"type":"output","width":2560,"height":1440,"fps":30}
```

`width` and `height` are 2 to 8192 and `fps` is 1 to 360; a report outside these ranges is
ignored.

**`session.state`** tells the game whether a screen watches the stream:

```json
{"type":"session.state","state":"paused"}
{"type":"session.state","state":"resumed"}
```

MyGS sends `paused` when the last screen detaches from a streamed session and `resumed`
when one attaches, and repeats the current state to a game that reconnects. Replacing the
stream on an attached screen is not a pause. Never sent in local play. The game may pause
or keep running; MyGS does not wait for an answer.

## 8. Live metrics

MyGS measures system values itself (CPU, GPU, VRAM and RAM of the game process tree,
temperatures, capture and encode time, bitrate, round-trip time, dropped frames,
client decode and display times). The emulator sends only values that only it
knows, and only when subscribed.

### 8.1 Catalog

`hello.metrics` is an array of:

| Key | Type | Meaning |
| --- | --- | --- |
| `key` | string | Unique, for example `game_fps`. Matches `^[a-z][a-z0-9_]{0,31}$`. |
| `label` | string | Display name, 1 to 64 characters. |
| `unit` | string | For example `fps`, `ms`, `MB`, or empty. Optional. |
| `type` | string | `number`, `integer` or `text`. |
| `min_interval_ms` | integer | Fastest rate the emulator can produce it. At least 250. |

A catalog has at most 64 entries. A non-empty catalog should be accompanied by the
`metrics` capability in `hello`.

### 8.2 Subscription

MyGS sends on the session socket:

```json
{"type":"metrics.subscribe","keys":["game_fps","frame_time_ms"],"interval_ms":250}
```

`keys` is the union of the keys that connected clients currently show. MyGS resends
the message whenever the set changes. An empty `keys` array means send nothing.
`interval_ms` is at least 250.

The game replies on the session socket with:

```json
{"type":"metrics","t_ms":123456,"values":{"game_fps":59.9,"frame_time_ms":16.7}}
```

`t_ms` is `CLOCK_MONOTONIC` in milliseconds. The game must send at most 4 messages
per second and only subscribed keys. The game ignores subscribed keys that are not
in its catalog. MyGS drops values for keys it did not subscribe to. Skipping
the work for unrequested metrics is left to the emulator and recommended.

Each client draws its own overlay and stores its theme, position and visible
metrics. An emulator must not draw a performance overlay of its own when launched
by MyGS.

## 9. Controllers

MyGS owns controllers. It decodes the physical device, applies mapping profiles,
and writes to a virtual output the game sees. The emulator needs no mapping
screen.

`hello.controllers` lists the virtual kinds the emulator wants and the features it
uses:

```json
[{"kind":"dualsense","features":["gyro","touchpad","adaptive_triggers","haptics"]}]
```

Protocols 2 and 3 accept `dualsense` and `generic`. `switch_pro` (USB Switch Pro) is
accepted too, except by hosts of version 0.50.1 and older, which reject it in both `hello` and `launch.plan`.

Known features are `gyro`, `touchpad`, `adaptive_triggers`, `haptics`,
`lightbar` and `rumble`. An unknown kind makes `hello` invalid (section 5.4).
The host ignores unknown features. The list is ordered by preference. MyGS
picks one kind per player (the user may override it per game) and sends the
kinds in the `launch.plan` params. The plan result lists the kinds the game
will see, by player index.

The emulator receives only controller settings it declares as items on its page (for
example lightbar colour or player assignment). A lightbar colour is a `colour` item
with `"nullable": true` and a `null_label` such as "Game default" for `""` (the game
sets the colour). It may add its own unique options.

## Jobs

Job support requires `protocol = 2` or `3` and at least one supported type
(`emulator`, `launcher` or `store`) in `myextension.toml`. Protocol 3 jobs get typed
parameters and the `job.finished` notice (section 11.7). The adapter's `hello` reply
must match the manifest's version and supported roles. The host lists `jobs`
in `hello` request `params.features`. An adapter that implements `job.plan`
includes `jobs` in `hello` reply `result.features`. A protocol 2 adapter without
`jobs` still serves its existing page, with job buttons and their progress items
omitted. Extension ids `steam`, `local`, `epic` and `extensions` are reserved.

### Plan a job

Declare a page button with `job: true`. A `progress` item can reference that
button by setting its `job` to the button id. The host serves the current
record's UUID as `job_id` on both items and disables the button while its job
is unfinished. Finished records can remain bound for 24 hours or until cleared.
A start, terminal transition or clear changes the page binding.

The host requires a current job button from an enabled extension and refuses a
duplicate unfinished job for the same extension, game and item. For paired
starts, it requires `remote: true` on the item before calling `job.plan` and
rejects `changes_software: true` after reading the plan. Either check returns
`owner-only`. Set `changes_software: true` for jobs that write executables or
install or remove software.

One narrow exception: a job may stay `changes_software: false` when it only adds a library that
the game alone loads, and all of these hold. The file's size and SHA-256 are fixed in the
installed release. It appears in one verified rename in its own subfolder of the data folder,
outside `generated` and every build. Neither the adapter nor a worker runs or loads it. The game
starts without it. This is the extension's promise: MyGS cannot check it.

The host calls `job.plan` with the ordinary length-prefixed adapter framing
(1 MiB limit) and a 5-second deadline. The adapter supplies a recipe. The
host owns worker execution and the job record.

```json
{"id": 9, "method": "job.plan", "params": {"job": "build", "game": "PPSA01234", "params": {},
  "cleanup": false, "resume": null}}
{"id": 9, "result": {
  "label": "Build game files",
  "steps": ["Checking the dump", "Relinking", "Writing"],
  "argv": ["/home/u/.local/share/mygs/extensions/astroport/0.3.0/bin/astroport-build", "--game", "PPSA01234"],
  "env": {"RUST_LOG": "info"},
  "cwd": "/home/u/.local/share/mygs/extensions/astroport/data",
  "writable": ["/home/u/.local/share/mygs/extensions/astroport/data/generated"],
  "admission": {"blocks_launch": true, "pauses_while_playing": false,
                "runs_while_playing": false, "counts_against_downloads": false},
  "notify": {"completed": true, "failed": true},
  "changes_software": true, "resumable": false, "cleanup": true}}
```

`game` carries the adapter's game id and is omitted for an extension-wide job.
`params` is reserved and currently empty. Supply a one-line label of 1 to 80
characters and 1 to 16 one-line step words of 1 to 40 characters each. `argv` must be
nonempty with no NULs, and `argv[0]` must be an absolute path to a file inside
the current install. Environment keys must be nonempty and contain neither
`=` nor NUL, values must contain no NUL, and `MYGS_` and `MSS_` keys are reserved.
Use an absolute `cwd` for a directory inside the install, data or approved user
roots. Declare writable directories inside the data or approved user roots
without overlapping the install.
The host creates and rechecks the writable directories before starting the worker.
Invalid plans return `extension-unavailable`.
A protocol 3 plan may also hold `compat` (section 11.7); a protocol 2 plan with
`compat` is invalid. A protocol 3 plan may also set `progress` to `"lines"` or
`"frames"` (default) and give `done`, up to 16 absolute paths inside the plan's
writable folders. A protocol 2 plan with `"lines"` progress or done paths is
invalid.

| Admission flag | Effect |
| --- | --- |
| `blocks_launch` | While unfinished, the job blocks a launch of its game, or all launches for an extension-wide job. Both local and streamed starts can return `job-blocks-launch`. |
| `pauses_while_playing` | The job pauses during play independently of the download pause preference. A stopped non-resumable run starts again after play without a checkpoint. |
| `runs_while_playing` | The job can start and continue during play. It takes no exclusive change permit. |
| `counts_against_downloads` | The job uses a download slot and is listed in `downloads`. |

All four flags default to false. The two play flags are mutually exclusive.
With both false the job waits for play to end and holds an exclusive change
permit while running. Software-changing jobs always use exclusive admission.
`notify.completed` and `notify.failed` control their respective Extensions
notifications and both default to true when `notify` is omitted. The host uses
“<label> finished” or “<label> failed”, with the failure message on a failed notice.

### Run, stop and restart

`myguardian` owns the worker process group. The host supplies `PATH`, `HOME`,
`LANG`, the plan's environment, `MYGS_JOB_ID` (the lowercase job UUID), and
`MYGS_JOB_PROGRESS_FD` (an inherited pipe write descriptor of 3 or greater).
Write UTF-8 JSON objects to that descriptor, one per line, ending with a
newline. Each JSON payload may be up to 4096 bytes before the newline.
For example, send a progress line and then one of the two terminal lines.

```json
{"step": 1, "done": 120, "total": 400, "unit": "files", "message": "libSceAudio.prx"}
{"outcome": "completed"}
{"error": {"category": "integrity", "message": "The game dump is incomplete."}}
```

Progress keys are optional. `step` is zero-based and clamped to the last plan
step. `done` and `total` are unsigned integers with `done <= total` when both
are present. `unit` is a one-line word of 1 to 16 characters. Use `bytes` for size
formatting. Messages are kept to one line and 200 characters. Error categories
are `temporary`, `account`, `storage`, `integrity`, `unsupported`, `conflict`,
`cancelled` and `internal`. A refused input is `conflict` with code
`input-invalid` and carries an `input` id. Unknown categories map to `internal`.
The host ignores invalid progress frames and logs at most one warning per job.
It coalesces progress writes to at most one per second. Stderr goes to the MyGS
log. If the worker exits without a terminal frame, including after a zero exit
status, the job fails with `internal` and “The job stopped before it finished.”

With `"progress": "lines"` the worker writes plain UTF-8 lines to stdout and
the progress descriptor is not used. A line `progress <0..1> <text>` reports
progress with `done` and `total` as a per-mille fraction and the text as the
message. A line `wrong-input <id> <reason>` ends the job with a `conflict` error
(code `input-invalid`) carrying that input id and message; the job record keeps the id as
`last_error_input`. An input id is 1 to 32 lowercase letters, digits, `_` or `-`,
starting with a lowercase letter, and the reason must not be empty; a line without
a valid id and reason is an ordinary line. Any other line is kept, up to the last
10 and 300 characters each, for the failure detail in the log. A progress line with
no number or with a number outside 0..1 is an ordinary line. Exit 0 succeeds when
every `done` path exists; a missing one fails with `build-incomplete`. A non-zero
exit fails with a one-line message from the last non-empty kept line, control
characters removed and at most 200 characters, or “The setup step failed” when
there is none; the kept lines go in the failure detail. Stderr still goes to the
MyGS log.

Cancel or host exit sends SIGTERM to the worker group, then SIGKILL after 10
seconds if it remains. After the worker tree is reaped, a cancel with
`keepData: false` calls `job.plan` with `cleanup: true` if the original plan
requested cleanup. The host runs that cleanup plan once with no displayed
progress and a 60-second limit. Cleanup failure goes to the log.
`jobs.pause` is supported for resumable plans and stops the worker with data
kept, leaving a Paused row.

A host restart keeps the recorded stage and progress and marks unfinished
extension jobs Failed with category `temporary` and “MyGS restarted while this
was running.” An explicit resume or retry submits a new plan. When the old plan was resumable and data was
kept, including after host restart, the request carries a checkpoint such as
`"resume": {"step": 1, "done": 120, "total": 400}`. Otherwise `resume` is null.

### Generated executables

After a successful worker run, the host scans `<data>/generated/` without
following symlinks, with a limit of 4096 files, and records executable regular
files that qualify. A completed software-changing job can add certifications
for executables it wrote. Other completions can preserve or revoke existing
certifications. The host owns the version 1 record `<ext>/.generated.json`
beside `.page-cache.json` (mode 0600), with paths relative to `<data>/generated/`
and SHA-256 digests as values.

```json
{"version": 1, "files": {"astro/eboot.elf": "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08"}}
```

A game's `launch.plan` can name an executable under the current install or
under `<data>/generated/` for that extension. In the generated folder the
canonical executable path and its current SHA-256 must match the host record,
or the host refuses launch with `generated-changed`. Install, repair and
rollback remove the record. A job worker's own `argv[0]` remains install-only.

### Job records and paired routes

The host serves the same job records through local control and paired feature RPC. Every
served row adds a `category` of `downloads`, `game` or `background`. A counted
extension job is `downloads`. Other extension jobs are `game` when they target a game
and `background` when they target the extension. Cloud uploads are `background`, and
other existing job kinds are `downloads`. The host calculates the summary after filtering.
Clients use `downloads` and `background` for Downloads and `downloads` and `game`
for game panels and covers. Match extension jobs by host and `extension.game`,
the served game id, and use `extension.label`, `stage.word` and `status` for
display. A failed `input` job keeps its refused input id in `last_error_input`.
An install-release refusal with `last_error_code: "update-required"`
is displayed as “Update required”. Linux keeps uninstall, move, import and
cloud-upload rows in game maintenance.

| Request | Body or fields | Reply |
| --- | --- | --- |
| Local `page.job` | One of `game` or `extension`, plus `item` | `{"ok":true,"job":{"id":"<uuid>"},"page":Description}` |
| Local `jobs.list` | Optional `kinds` and `categories`. Both filters apply when present. | `{"jobs":[...],"summary":{"bytes_per_second":0,"active":0,"free_space":null}}` |
| `GET /mygs/v1/jobs` | Omitted or an object with an optional `categories` array | Same summary and row shape as local, with paired-safe display fields, no `payload`, and `"may":{"resume":bool,"pause":bool}` for what a paired device may do with the job |
| `GET /mygs/v1/jobs` | Optional `kinds` and `categories` | Same paired view. Both filters apply when present. |
| `POST /mygs/v1/games/<id>/jobs/<item>` | Omitted or `{}` | `{"job":{"id":"<uuid>"},"page":Description}` with the paired page and the row's job id |
| `POST /mygs/v1/jobs/<uuid>/cancel` | Omitted or `{"keepData":bool}`. Default is `false`. | `{"ok":true}`. An unknown UUID returns 404 `job-unknown`. |

Game ids in paired paths are 64 lowercase hex digits, item ids match
`^[a-z0-9][a-z0-9._-]{0,63}$`, and job ids in cancel paths are lowercase hyphenated
UUIDs. Paired bodies are limited to 16 KiB. Malformed generic route bodies return
400 `bad-body`. Paired job refusals use `{"error":"<code>"}`. The two paired start checks above return 403 `owner-only`.
A duplicate active start returns 409 `job-active`. Other start refusals are 404
`game-unknown` or `item-unknown`, 409 `extension-disabled` or `update-required`, 502
`action-failed`, and 503 `extension-unavailable` or `busy`. A cancel may wait for worker
stop and cleanup. The feature deadline is 90 seconds for both cancel routes.

The legacy `/mygs/v1/jobs/pause`, `/mygs/v1/jobs/resume` and `/mygs/v1/jobs/cancel` still take
the job id in their body. The legacy cancel defaults to keeping partial data. A paired resume or
pause the job's kind does not allow returns 403 `owner-only`; the install of an extension is always
refused.

### TV acceptance fixture

Pair two fixture hosts. Both libraries contain the same game with served id
`9f3c0d1e2a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f9a0b1c2d3e4f`. For the first
host, return the following from an unfiltered `GET /mygs/v1/jobs`. An adapter's
`game_id` is distinct from the served id in `extension.game`.

```json
{
  "jobs": [
    {
      "id": "0b9c2f8e-2d5c-4a43-9d0e-6f1b2c3d4e5f", "kind": "extension", "store": "astroport",
      "game_id": null, "title": "AstroPort", "cover": null, "created": 1763700000, "updated": 1763700042, "order": 18,
      "category": "background", "phase": {"state": "running"}, "status": "Indexing",
      "progress": {"done": 3, "total": 12, "fraction": null, "bytes_per_second": null, "eta_seconds": null},
      "last_error": null, "history": [[1763700000, "Queued"]],
      "stage": {"index": 0, "count": 1, "word": "Indexing", "unit": "files"},
      "extension": {
        "item": "index", "label": "Index game files", "steps": ["Indexing"],
        "admission": {"blocks_launch": false, "pauses_while_playing": false, "runs_while_playing": true, "counts_against_downloads": false},
        "notify": {"completed": false, "failed": true}, "changes_software": false, "resumable": false, "cleanup": false
      }
    },
    {
      "id": "0b9c2f8e-2d5c-4a43-9d0e-6f1b2c3d4e60", "kind": "extension", "store": "astroport",
      "game_id": "PPSA01234", "title": "ASTRO BOT", "cover": null, "created": 1763700001, "updated": 1763700042, "order": 19,
      "category": "game", "phase": {"state": "running"}, "status": "Relinking",
      "progress": {"done": 120, "total": 400, "fraction": null, "bytes_per_second": null, "eta_seconds": null},
      "last_error": null, "history": [[1763700001, "Queued"]],
      "stage": {"index": 1, "count": 3, "word": "Relinking", "unit": "files", "message": "libSceAudio.prx"},
      "extension": {
        "item": "build", "label": "Build game files", "steps": ["Checking the dump", "Relinking", "Writing"],
        "admission": {"blocks_launch": true, "pauses_while_playing": false, "runs_while_playing": false, "counts_against_downloads": false},
        "notify": {"completed": true, "failed": true}, "changes_software": true, "resumable": false, "cleanup": true,
        "game": "9f3c0d1e2a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f9a0b1c2d3e4f"
      }
    },
    {
      "id": "0b9c2f8e-2d5c-4a43-9d0e-6f1b2c3d4e61", "kind": "extension", "store": "astroport",
      "game_id": "PPSA01234", "title": "ASTRO BOT", "cover": null, "created": 1763700002, "updated": 1763700042, "order": 20,
      "category": "downloads", "phase": {"state": "running"}, "status": "Fetching",
      "progress": {"done": 1048576, "total": 4194304, "fraction": 0.25, "bytes_per_second": null, "eta_seconds": null},
      "last_error": null, "history": [[1763700002, "Queued"]],
      "stage": {"index": 0, "count": 1, "word": "Fetching", "unit": "bytes"},
      "extension": {
        "item": "fetch", "label": "Fetch game data", "steps": ["Fetching"],
        "admission": {"blocks_launch": false, "pauses_while_playing": false, "runs_while_playing": true, "counts_against_downloads": true},
        "notify": {"completed": true, "failed": true}, "changes_software": false, "resumable": true, "cleanup": true,
        "game": "9f3c0d1e2a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f9a0b1c2d3e4f"
      }
    },
    {
      "id": "0b9c2f8e-2d5c-4a43-9d0e-6f1b2c3d4e62", "kind": "download", "store": "steam",
      "game_id": "steam:620", "title": "Portal 2", "cover": null, "created": 1763700003, "updated": 1763700042, "order": 21,
      "category": "downloads", "phase": {"state": "running"}, "status": "Downloading",
      "progress": {"done": 524288, "total": 2097152, "fraction": 0.25, "bytes_per_second": 524288, "eta_seconds": 3},
      "last_error": null, "history": [[1763700003, "Queued"]]
    }
  ],
  "summary": {"bytes_per_second": 524288, "active": 4, "free_space": null}
}
```

The second host serves this m1 response from `GET /mygs/v1/jobs`.

```json
{
  "jobs": [
    {
      "id": "0b9c2f8e-2d5c-4a43-9d0e-6f1b2c3d4e63", "kind": "download", "store": "steam",
      "game_id": "steam:620", "title": "Portal 2", "cover": null, "created": 1763700003, "updated": 1763700042, "order": 21,
      "phase": {"state": "running"}, "status": "Downloading",
      "progress": {"done": 524288, "total": 2097152, "fraction": 0.25, "bytes_per_second": 524288, "eta_seconds": 3},
      "last_error": null, "history": [[1763700003, "Queued"]]
    }
  ],
  "summary": {"bytes_per_second": 524288, "active": 1, "free_space": null}
}
```

For the first host's
`{"categories":["downloads","background"]}` request, return Index game files, Fetch game
data and Portal 2 with `summary.active` set to 3. Keep the Portal 2 row visible on the m1
host using its legacy kind.

The first host's ASTRO BOT panel matches Build game files and Fetch game data through
`extension.game`. Its cover badge follows either of those jobs, including when one
finishes and the other is still running. The second host's ASTRO BOT panel and cover
stay clear. The extension-wide Index game files row appears only in Downloads.
Use `extension.label` for the row label and `stage.word` for the progress word.
Show Files as counts such as 120 of 400 and Bytes as sizes such as 1 MiB of 4 MiB.
Treat `stage.message` as separate from the word and unit. Use `last_error_code` when
present to select the failure text.

Cancel Fetch game data on the first host with
`POST /mygs/v1/jobs/0b9c2f8e-2d5c-4a43-9d0e-6f1b2c3d4e61/cancel`. Use the paired host
that supplied the row. Portal 2 keeps the legacy pause, resume and cancel paths.
Milestone 2 owns the TV renderer and its Gradle verification.

## 11. Shared game features (protocol 3)

Every protocol 3 game may use these, whatever its extension's type. MyGS draws them on the game
page in its own sections (ids starting `mygs.`; an adapter's items must not use `mygs.`), so every
client shows them the same way.

### 11.1 Device facts

MyGS tells the adapter about this machine; an adapter never probes sysfs or runs vendor tools.
The `device` object comes with `hello`, `launch.plan` and `job.plan`:

| Field | Type | Meaning |
| --- | --- | --- |
| `gpu_vendor` | string | `nvidia`, `amd`, `intel` or `other` |
| `gpu_name` | string | The GPU's name, empty when unknown |
| `vram_mib` | integer or null | Video memory |
| `cpu_vendor` | string | For example `GenuineIntel`, may be empty |
| `cpu_level` | string | `x86_64_v3` (AVX2, BMI2, FMA) or `x86_64` |
| `os` | string | The OS name and version |
| `screen` | `[width, height]` or null | The main display in pixels |

### 11.2 `library.list` additions

A protocol 3 entry is a protocol 2 entry (section 5.4) plus:

| Field | Type | Meaning |
| --- | --- | --- |
| `inputs` | array | What the owner must supply: `{"id": string, "label": string, "kind": "file" or "folder" or "any", "role"?: "game" or "disc" or "dlc" or "update" or "key" or "other", "optional"?: bool, "help"?: string, "extensions"?: string array}`, at most 32. `any` accepts a file or a folder. `help` is one line of at most 512 characters. `extensions` lists lowercase file extensions without the dot, at most 16 each and at most 16 in all; an empty list accepts any file. A required missing input makes the game read "Needs <label>" (for example "Needs your game dump"), and choosing it is the first action on its page. An optional input never makes that state and may be skipped. |
| `build` | object | `{"state": "not_needed" or "missing" or "stale" or "built", "version": string?}`. A game that needs a build reads "Not built" until MyGS has one. |
| `channels` | string array | Update channel ids in order, for example `["stable", "nightly"]`. |
| `mods` | bool | The game has mods (`mods.list`); without it there is no Mods tab. |

An entry whose shared features are invalid is rejected as a whole.

### 11.3 Inputs

`inputs.check {"game", "id", "path"}` returns `{"id", "state": "missing" or "ok" or
"unsupported", "message"?, "version"?}`. MyGS keeps the path only when the state is `ok` or
`unsupported`, and only an absolute path with no link in it. When an input lists `extensions`,
MyGS refuses a picked file with another extension (ignoring case) before asking the adapter,
with the stable refusal code `input-wrong-type`. When the adapter refuses a picked copy with an
`input-wrong-copy` error, MyGS keeps that code and its message for the owner. Paths reach
`launch.plan` and `job.plan` as `inputs: {id: path}`. The library entry for a game that waits
for an input carries the first required missing input's label in `needs` and its details in
`needs_input` (`id`, `label`, `kind`, `optional`, `extensions`, and `role` and `help` when set).
On the owner's own host the entry also lists every declared input in `inputs`, with the same
fields and `state`: `ok` when a picked path was there at the last library reload, else
`missing`; a launch checks the required ones again. It never holds a path, and a paired device
never gets it.

### 11.4 Builds

A build lives in the extension's games folder at `<games folder>/<game>/<build id>`, a folder
MyGS chooses and owns. The games folder is the owner's folder for the extension when set, else
`<default location>/<games_folder>` (section 2.2); a build that already saved its folder keeps
it. MyGS owns the folder: Move, disk space checks and storage cleanup apply to it. The adapter's
worker writes only into the folder MyGS gives it (`job.plan` `params.location`). A new build is
on trial until its first launch has worked for 120 s; a failed trial goes back to the last good
build by itself, and the owner can roll back to the previous build. Superseded builds are kept
30 days. The current build reaches `launch.plan` and a game's `page.describe` as `build_dir`,
and a program inside it runs only when its job certified it (SHA-256, as `<data>/generated/`,
section "Jobs").

### 11.5 Versions and channels

- `versions.list {"game", "channel"}` returns `[{"id", "name", "channel", "installed": bool}]`.
- `updates.check {"game", "channel"}` returns `{"version": string or null}`: the newest
  version on the channel when it is newer than the game's, else null.

The channel and a pinned version are the owner's, set in the game panel. MyGS decides when an
update runs (section 14).

### 11.6 Mods and profiles

`mods.list {"game"}` returns `[{"id", "title", "version"?, "source", "default_on": bool}]`.
MyGS keeps profiles per game (a name, settings values and the mod set in load order); one is
active. The first read makes "Default" from the mods' defaults; a mod the adapter no longer
lists leaves every profile, a new one is appended with its default. The active profile reaches
`launch.plan` and `job.plan` as `profile: {"id", "values": {...}, "mods": [{"id", "on"}]}`,
mods in load order.

### 11.7 Jobs and launches

- `job.plan` gets typed parameters in `params`: `{"action", "location"?, "version"?,
  "channel"?, "inputs", "profile"?, "payload", "device"}`. `action` is one of `build`,
  `rebuild`, `clean`, `update`, `download`, `verify`, `repair`, `move`, `uninstall`,
  `import`. A setup job runs from the extension page, where `params` carries only
  `device`: key it on the request's `job` being `setup`. It maps to no store capability.
  Every job runs in MyGS's Downloads queue with its stage, progress, pause where
  resumable, cancel and a disk space check before it starts.
- After a job MyGS sends the notice `job.finished {"job", "game", "outcome": "completed" or
  "failed" or "cancelled"}`, then reads `library.list` again.
- `launch.plan` gets `device`, `inputs`, `build_dir` and `profile` besides protocol 2's
  params. Its result may hold `compat: {"kind": "proton"}` for a Windows game: MyGS picks the
  compatibility tool by its normal rules and gives the game its own prefix.
- `compat` may carry `environment`, a key from the manifest's `environments`, on
  `launch.plan` and `job.plan`: the program then runs in that shared environment instead of
  its own prefix. A compat job's worker stays native: MyGS gives it `MYGS_COMPAT_COMMAND` (a
  JSON array to put before the Windows program) plus the environment's variables, and holds
  the environment's lease while it runs. A compat job that writes into its environment lists
  the environment root in `writable`. A compat job also gets the host's graphical session
  variables (`DISPLAY`, `WAYLAND_DISPLAY`, `XAUTHORITY`, `XDG_RUNTIME_DIR`, `XDG_SESSION_TYPE`,
  `DBUS_SESSION_BUS_ADDRESS`) when set; other jobs keep the minimal environment.

## 12. Store type (protocol 3)

A store-type extension is a store like Steam and Epic inside MyGS: Accounts, the library,
Downloads, the game page, paired devices and both apps treat it the same. Its games are keyed
`sha256("<extension id>:<game id>")`, and the extension id is their store id. Its methods
mirror MyGS's store contract one for one; params and results are the contract's JSON.

The ids of the stores built into MyGS, `steam`, `epic`, `gog` and `amazon`, are reserved
. An extension with one of
them is refused at install with `store-id-reserved` and is never attached as a store.

| Method | Params | Timeout |
| --- | --- | --- |
| `account.get` | `{}` | 10 s |
| `account.sign_in_step` | `{"input": SignInInput}` (`{"input": "start"}`, a password, a code, `cancel`, ...), returns a `SignInStep`: a notice, a choice, a web page with its redirect, a QR code, a password or code field, waiting, or done | 10 s |
| `account.sign_out` | `{}` | 10 s |
| `store.library` | `{}`, returns `{"games": [StoreGame]}` | 60 s |
| `store.sync` | `{}` | 120 s |
| `store.plan_install` | `{"request": InstallRequest}`, returns an `InstallPlan` whose `payload` comes back in `job.plan` | 15 s |
| `store.readiness` | `{"game", "route", "offline"}`, when the `store.readiness` feature is declared | 5 s |
| `store.route_facts` | `{"game"}`, when the `store.route_facts` feature is declared | 5 s |
| `store.cloud` | `{"game", "request"}`, when the cloud capability is not `none` | 5 s |
| `store.select_installation` | `{"game", "installation"}`, with the `installations` capability | 5 s |

A `StoreGame` may carry `ids`, as in `library.list` (game ids, section 5.4). A known scheme
with a malformed value is dropped with a log line; the game stays. A `StoreGame`'s
`artwork` holds HTTPS URLs: `cover` (portrait, like a box), `hero` (the
wide background), `icon` and `logo`. MyGS downloads the cover in its background pass and the
hero and icon when first shown, keeps them under `~/.config/mygs/store-art/`, and fetches
them from any public host name (never an IP address or a local name), with no header or
cookie. A landscape `cover` is not used as a cover. `logo` is not used yet.

`hello` carries `store: {"name", "capabilities", "cloud"}`. Capabilities are the contract's:
`account`, `download`, `update`, `verify`, `repair`, `move`, `uninstall`, `import`,
`installations`, `launch`. An unknown one is a warning. Error codes from MyGS's code list
(`stores/contract/src/codes.rs`) are kept; any other code becomes `store-failed`.

Store jobs (download, update, verify, repair, move, uninstall, import) run as section 11.7
jobs under the guardian, in the extension's games folder (section 11.4) unless the owner
picked a location for the job. An `uninstall` job removes everything the extension made
for the game, as if it was never installed; when it completes, MyGS removes the game's own
prefix and asks about its saves as for a built-in store
. Removing a store extension keeps its
games' files; its queued jobs fail with `extension-unavailable` and resume when it is
installed again, except an uninstall, which the user starts again. Installing or removing one needs no restart.

A store without the `account` capability has no MyGS sign-in: the user signs in inside its
own launcher. A store whose launcher is missing answers `client-required`.

## 13. Adapter-to-host calls: `secret.*`

A protocol 3 adapter may call the host: a message with both `method` and `id` from the
adapter, answered by the host with the same `id`.

- `secret.get {"key"}` returns `{"value": string or null}`.
- `secret.set {"key", "value": string or null}` returns `{}`; null removes it. A value is one
  line of at most 8 KiB (the Secret Service tool stores no more).

`key` matches `[a-z0-9._-]{1,64}`; a value is one line. Secrets live only in the Secret
Service, scoped to the extension, and are removed with it. A locked keyring answers
`keyring-locked`. MyGS never writes them to files, logs, argv or the adapter's environment, and
an adapter must not either. Any other method is refused.

## 14. Updates

There are two kinds of update, and MyGS decides both:

- The extension itself updates through its `[[channels]]` (section 4.2).
- A game updates when MyGS starts its `update` job. The adapter only reports versions
  (`versions.list`, `updates.check`) and plans the job; it never updates or rebuilds a game by
  itself. MyGS checks each game on channels every 6 hours, and the owner's
  `downloads.automatic_updates` setting (with a per-game override in the game panel) decides
  whether a newer version is queued or only shown as "Update available". Automatic jobs run
  only while no game runs or streams; an update the owner presses runs at once. A pinned
  version is never updated automatically.

## 15. Checking an extension

`my-extension-check <extension folder> [data folder]` reads the folder's
`myextension.toml`, starts its adapter as MyGS would (minimal environment, the data folder as
working directory, a fresh temporary one when none is given) and:

- sends `hello` and checks it against the manifest;
- for `emulator` and `launcher` (or the `library` feature): `library.list` with the same entry
  checks as MyGS, `page.describe` for the extension and the first game when `page` is declared,
  and for a protocol 3 game `versions.list` and `updates.check` on its first channel and
  `mods.list` when it has mods;
- for `store`: `account.get`, `account.sign_in_step` with `start` (then `cancel`) and
  `store.library`.

It prints one line per failure and exits 1, or prints `ok`. It answers `secret.*` from memory
and calls nothing that changes an account or a game.

## 16. Versioning

`hello` reports the manifest's protocol, `2` or `3`. MyGS refuses to install a protocol 1 release and
lists an installed one as `update-required` without starting its adapter. A protocol 2
extension keeps working unchanged: its page cache, update checks, jobs and launches are as
before. Its `hello` params carry the protocol 3 fields too (`protocol: 3`, `roles_known`,
`device`), which it ignores and answers with its own `protocol: 2`. One extension id may move
from protocol 2 to 3 on an update; its game ids, settings values and play record stay.

New optional methods and fields can be added within a protocol. Adapters
ignore unknown fields in MyGS requests. MyGS ignores unknown fields in adapter
replies and ignores and logs unknown manifest keys. Use the features and page
vocabulary advertised by `hello` when sending optional additions. Removing
or changing an existing method or field requires a new protocol version.
