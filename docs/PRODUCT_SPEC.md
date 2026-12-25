# What MyGS is for

What MyGS is, and the principles that decide its tradeoffs. What it does today is in [features](FEATURES.md), the rules
of its interface in [design](design.md), and its structure in [architecture](ARCHITECTURE.md).

## What MyGS is

MyGS (My Game Station) is a game station: one place for all your games, emulators, settings and controllers.

It started from a few simple needs:

- Play any game from any device, at home or over your own VPN.
- Manage every game in one place instead of fragments across launchers.
- One simple interface and one consistent settings system, instead of settings scattered across launchers, emulators and streaming tools.

The target experience: sit on the couch with a controller and play on the TV, or lie in bed and start playing on the phone, whichever machine the game is on, in seconds rather than the half hour of starting streams, setting up devices and changing settings it takes today. Progress is never lost along the way.

Games from Steam, Epic, emulators and local installers appear in one library; sources and emulators supply capabilities, and MyGS owns the experience.

## Who it serves

The owner of a host and the people and devices they trust. Every laptop and PC runs the full app with its own host, and devices are peers that trust each other. Only the Android phone and TV are receivers. The machine a game runs on is the host for that game, and other devices play on it locally or by streaming. All play on a host uses the progress of the person who owns it.

## Primary journeys

1. **First run.** Start MyGS on the host, see the library of games already installed on it, and play one, with no setup beyond what a game strictly needs.
2. **Connect a store.** Sign in to Steam or Epic once; the owned library appears; nothing else needs configuring.
3. **Find and install.** Find a game, install it on this machine, and leave it: the download finishes or explains the one thing it needs.
4. **Play.** Press Play; MyGS chooses the route and prepares the game with a step bar and one status line under Play; the next thing seen is the game.
5. **Play from another device.** Pair a phone, laptop, PC or TV, choose the device that has the game, and play with the same progress.
6. **Continue elsewhere.** Progress follows the game across launch methods and machines through one progress location per game and store cloud saves.
7. **Recover.** When something fails, MyGS says what happened in plain words and offers the one action that fixes it, in place.

## Experience principles

1. **Progress is never lost or silently replaced.** Back up before risky changes; ask only when both sides genuinely changed.
2. **Input, then audio, then video** for anything that streams: the lowest possible input and audio latency first, then the best video the network allows.
3. **Low friction over options.** MyGS decides what it can decide well (launch route, compatibility tools, retries) and asks only for what it cannot.
4. **Controller-first, and predictable.** Every screen opens on its main action; B is always Back; one movement model everywhere.
5. **One place per choice.** Defaults live in Settings, per-game changes live with the game, and no choice appears twice.
6. **Quiet by default.** Status stays on the thing it concerns; notifications are for events and decisions.
7. **Stores are respected.** Behave like the official client toward store services; never simulate entitlements.
8. **Honest status.** Claims name what was tested and where.

When principles conflict, the lower number wins.

## Boundaries and non-goals

- No storefront and no purchasing.
- No relay and no web interface. The home network comes first, a VPN is optional. Playing over the internet through the router is off by default and set only on the host.
- One game per host at a time.
- MyGS does not add multiplayer to single-player games.
- MyGS does not reuse another launcher's credentials.
- Third-party overlays are not integrated; MyGS builds its own performance overlay on its metrics.

## Platforms

- Linux is the platform of the desktop app and the host. The phone, the tablet and the TV run Android apps that receive.
- Windows, macOS and iOS are not planned now. Platform code stays behind boundaries, so that they remain possible.
- New code is MIT. Emulators are external add-ons with their own licences. See [licences](../LICENSES.md).
