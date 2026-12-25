# Extension sources

A source is a signed list of extensions. Anyone can run one. The owner of a MyGS machine adds
a source by the address of its index, and the store merges the entries of every accepted source.
A source lists extensions; it does not host them. Each entry points to the extension's own
repository, and the install goes through the normal extension path (`STANDARD.md`).

## Publishing a source

Publish two files on any HTTPS host (a static site, a repository's raw file address, a bucket):

- `index.json`, the index.
- `index.json.sig`, the signature, at the index address plus `.sig`.

The address the owner adds is the address of `index.json`. The index must name that same address
in its `url` field, so a copy served from another place is refused.

## Format

```json
{
  "format": 1,
  "serial": 12,
  "url": "https://example.org/mygs/index.json",
  "name": "Example Emulators",
  "publisher": "Example",
  "key": "<base64 ed25519 public key>",
  "certificate": { "signature": "<base64, optional>" },
  "entries": [
    {
      "id": "demo-emu",
      "type": "emulator",
      "repository": "https://github.com/example/demo-emu",
      "name": "Demo Emulator",
      "publisher": "Example",
      "updated": "2026-12-21",
      "description": "Plays demo games.",
      "tags": ["demo", "retro"],
      "icon": "https://example.org/mygs/demo-icon.png",
      "logo": "https://example.org/mygs/demo-logo.png"
    }
  ]
}
```

Top level, all required except `certificate`:

| Field | Rule |
| --- | --- |
| `format` | The number 1. Another value is refused. |
| `serial` | A whole number, 0 or more. Raise it on every change (see Rollback). |
| `url` | The exact address the index is served from. |
| `name`, `publisher` | Text, at most 80 characters, no control characters. |
| `key` | The base64 ed25519 public key that signs this index. |
| `certificate.signature` | Base64, added by `mygs-source certify`. |
| `entries` | A list. |

Entry fields:

| Field | Rule |
| --- | --- |
| `id` | The extension's `id` from its `myextension.toml`. The install refuses an entry whose manifest id differs. Unique in the index. |
| `type` | `emulator`, `launcher`, `store` or `recomp`. |
| `repository` | `https://<host>/<owner path>/<repo>`: no port, user, query, tag path, trailing slash or `.git`. On github.com there is one owner segment. On any other code host there are 1 to 4 (GitLab groups). The host is a lowercase DNS name. |
| `name`, `publisher` | Text, at most 80 characters. |
| `updated` | Text, at most 32 characters, for example a date. |
| `description` | Optional text, at most 400 characters. |
| `tags` | Optional, at most 8 tags of at most 24 characters. |
| `game`, `origin` | Optional text, at most 80 characters. For a `recomp`, the game's name and the console it was made for. |
| `icon`, `logo` | Optional image addresses (see Images). |
| `cover`, `hero` | Optional image addresses: the game's cover (2:3) and a wide picture. |
| `genre` | Optional text, at most 24 characters. |
| `features` | Optional, at most 12 texts of at most 24 characters, for example `60 FPS`. Later ones are ignored. |
| `stars`, `size` | Optional whole numbers: the project's stars, and the download in bytes. |
| `added` | Optional, `YYYY-MM-DD`: when the project was first listed. |
| `year`, `developer` | Optional: the game's own year (a number) and developer (at most 80 characters). |

## Limits

- Index at most 2 MiB, signature file at most 1 KiB.
- At most 2000 entries; later ones are ignored.
- Text has no control characters. Addresses are at most 2048 characters.

A bad entry is dropped and its siblings are kept: a bad id, type or repository, text over its
limit, bad tags, or an id already used by an earlier entry. A bad `icon` or `logo` address is
ignored and the entry stays. A bad `game`, `origin`, `cover`, `hero`, `genre`, `features`, `stars`,
`size`, `added`, `year` or `developer` value is ignored and the entry stays.
A bad top level field (format, url, serial, name, publisher, key, signature) refuses the
whole index.

## Signing and trust

The signature is ed25519 over the exact bytes of `index.json`. The file `index.json.sig` holds
the base64 of the 64-byte signature. Change one byte of the index and it must be signed again.

Trust on first use: when an owner adds a source, MyGS remembers its `key`. A later index that
is not signed by that key is refused and the source is marked broken, keeping its last good
listing. A key change is never accepted silently. The owner must remove the source and add it
again, and so decides to trust the new key.

A bad signature may only be a cache serving the two files from different moments, so it marks a
source broken only when a check still fails an hour after the first. Meanwhile the refused bytes
are not applied, the last good listing stays, and MyGS checks again after 10 minutes. An
unreachable source keeps its listing too. Any run of these failures (bad signature, old index,
unreachable, in any mix) with no good check for a week marks the source broken, so a blocked
network cannot keep a withdrawn entry listed. A good check clears it.

## Rollback

MyGS remembers the highest `serial` it has seen from a source. An index with a lower serial is
refused, and so is one with the same serial but different bytes. Always raise `serial` when you
change the index. Serving the same file again is fine. Like a bad signature, an old index marks
a source broken only when it is still served an hour later.

Publish `index.json` and `index.json.sig` together, in one commit or upload, after raising
`serial`. That includes moving the index to a new address: its `url` changes, so its bytes do.

## The built-in source

"MyGS Add-ons" ships with MyGS. Its address and public key are pinned in the build
(`platform/extension/src/sources.rs`), so it needs no add and no acceptance and counts as
certified without a certificate. The owner of a machine can turn it off, and it stays off across
restarts and updates; it cannot be removed. An app update may change the pinned address or key.
With a new key, MyGS forgets the old entries and serial; with a new address only, it keeps them.
A key change seen in the index alone is refused as for any source, but checked again later,
because the owner cannot remove and add this source.

## Certification

A source is certified when MyGS's own key signed its name and key. The signed text is
`mygs-source-certificate-v1`, a newline, the `name`, a newline, then the `key` as written in the
index. The signature goes in `certificate.signature`. Changing `name` or `key` voids it.

An uncertified source shows "Not certified by MyGS. It could be risky." and lists nothing until
the owner accepts it. MyGS checks by itself only accepted sources, so one not yet accepted
becomes certified only by a refresh that names it (`extensions.sources.refresh {source}`). MyGS's certifying public key is pinned in the build beside the built-in
source's; the MyGS owner holds the private halves.

## Images

`icon` and `logo` may be on any HTTPS address: no user info, at most 2048 characters. The host
fetches them, never the screen, and only from public addresses: it refuses loopback, private,
link-local, CGNAT and other non-public addresses. Up to 3 redirects are followed, each to an
absolute https address with no port and no IPv6 or non-canonical IPv4 literal; every hop is resolved and checked against
the same rule, and a redirect to a non-public address is refused. The file must be PNG, JPEG or WebP, at most 2 MiB. Anything else shows as no image. A saved image is fetched again once it is a day old: the saved one shows until the new one is there, and stays when the address does not answer. A changed image may therefore keep its address.

## Installing

Entries on GitHub, GitLab, Bitbucket or a Forgejo or Gitea server list and install through
their forge; Bitbucket installs from source only.

## The signing tool

`mygs-source` runs offline. Keys are read only from file paths, never from arguments or the
environment.

```
mygs-source keygen <private.pk8>
mygs-source sign <private.pk8> <index.json>
mygs-source certify <mygs-private.pk8> <index.json>
```

- `keygen` makes an ed25519 key in a new file (mode 0600, never overwrites) and prints only the
  public key in base64. Put that in `key`. Keep the file private and backed up.
- `sign` checks the index parses the way the host reads it and that its `key` matches the private
  key, then writes `index.json.sig`. Run it after every change, including after `certify`.
- `certify` is for the MyGS owner: with MyGS's private key it writes `certificate.signature` into
  the index for its `name` and `key`. Sign the index again afterwards.
