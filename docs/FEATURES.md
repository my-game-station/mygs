# What MyGS does

What works today, area by area, and the rules each area follows. What MyGS is for is in the
[product description](PRODUCT_SPEC.md), how it is built in [architecture](ARCHITECTURE.md), and how it looks and
moves in [design](design.md).

## Library

- One library for Steam, Epic Games, GOG, Amazon Games, emulators, recompiled games and your own local games, from
  every device in your group, installed or not.
- One title is one game. Copies in several stores or on several devices are its variants; you choose which one plays.
  An edition or a remaster is a game of its own and stands beside the original.
- Sorts: For you (the default), title, last played, play time and rating. For you puts the game played last first, then
  scores what you played recently and most. Playable first, on by default, keeps ready games ahead of the rest.
- Filters by source, device, status and play status, with favorites, hidden games, and demos and test versions.
- Covers, backgrounds and logos come from the stores and, if you add a key, from SteamGridDB and IGDB. You can pick others.
- The host keeps a play record for each game: play time, last played, your status and rating.

## Stores

- Steam, Epic Games, GOG and Amazon Games are built in. A store you are not signed in to runs nothing.
- One account per store on each host. Sign-in happens on the host's own screen, through the store's own page or QR code.
  Session secrets are kept in the desktop's Secret Service.
- MyGS uses each store's own services with your own account and respects what you own. It does not sell anything.
- Steam games run with or without the Steam app open.

## Downloads and storage

- Downloads run in the host and go on when the window closes. One queue serves every source, and each game has one job.
- Pause, resume, retry, cancel, verify, repair and move, where the store supports them. A download can be started from any device in the group.
- Downloads pause while you play, unless you turn that off. Automatic updates are off by default and run only when the host is idle.
- Downloads go to `~/Games/MyGS/<store or add-on>`, for example `~/Games/MyGS/Steam`, made by the first one. Or pick your
  own game locations, on several disks: they are used as picked. MyGS cleans up what it left behind by itself.
- Uninstall uploads progress first or asks what to do with the saves. It removes only files the store installed and that did not change.

## Playing

- Play shows each step: signing in, requirements, saves, starting. A failure says what happened and offers what fixes it, in place.
- One game at a time on each host. Closing a window or losing a stream does not close the game.
- Start on one device and continue on another, without a restart where the game and the devices allow it.
- Windows games run through Proton. MyGS chooses and updates the version, tries a new one with a backup, and goes back
  if the game does not start. You can pin a version for one game. Each game has its own Windows setup.
- MyNav gives launchers and menus that ignore a controller a cursor and focus, so they can be used from the couch.
- Links of the form `mygs://play?...` start a game directly.

## Progress and saves

- Progress is never silently replaced. MyGS keeps a backup before it changes a side.
- Steam and Epic cloud saves sync before play and after it. A failed upload is kept and tried again.
- When two sides changed, the newest is kept with a backup of the other, or you are asked, as the store's rules allow.
- For a recompiled game, saves of another install can be brought over.

## Streaming

- From any Linux host to a Linux desktop, an Android phone, a tablet or an Android TV.
- Streamscope, the MyGS build of gamescope, captures every game. Frames stay on the graphics card with NVIDIA, AMD and Intel.
- H.264, HEVC and AV1, HDR, high frame rates, and stereo to 7.1 sound. The codec is chosen for both sides.
- Video goes over UDP, with QUIC as the fallback and the encrypted choice. Error correction and bitrate adapt to the link.
- The picture can follow the resolution the game renders, and match the refresh rate of the receiving screen.
- A performance bar, and an overlay to change settings while you play.
- The default sound device of the host is never changed.

## Devices and your group

- A device is alone or in one group. Devices in a group trust each other fully: they share the library, play, downloads and controllers.
- Joining takes one approval and a two-digit check. Any device can leave, and any member can remove another.
- A device is found on the home network, over a VPN such as Tailscale, or through another member that saw it last.
- A sleeping host can be woken. The owner of a host decides whether others may install or remove games on it.

## Controllers

- Xbox and PlayStation controllers and others, by cable and Bluetooth, each as its own player. Controllers are never merged.
- DualSense features (haptics, triggers, touchpad, motion) reach games that support them, also over a stream.
- Rumble, gyro, dead zones, swapped buttons and a layout per game. A live test for each controller.
- The phone can join a running game as a controller, with a physical pad or an on-screen one you can edit.

## Phone and TV apps

- The phone app works upright and sideways. A game always plays sideways.
- MyGS TV is an app for Android TV. MyGS Launcher is the same app as the TV's home screen, with your apps and inputs above your games.
- All three can update themselves, from a host of the group or from the public releases, whichever has the newer version.
  They look shortly after you open them, when you come back to them and while they stay open, at most every three hours (half an hour after a break) and never
  during a game, and when you ask in Settings › About. "Check for updates" turns off only the looking by itself.
- A new version shows as one notification, again a day later while it waits, a mark on Downloads, a card at the top of Downloads with
  "Update now", and in Settings › About. What was found is kept, so it is there again at the next start. Nothing downloads before you
  press, and Android asks you before it installs anything.
- An update is accepted only from this project's own releases, with the listed checksum, signed as the installed app and newer
  than it. Someone who runs a pre-release is offered the next one; everyone else only full releases.

## Updates of the desktop app

- MyGS looks for its own new version shortly after it opens, when its window comes back to the front and while it stays open:
  at most every three hours (half an hour when you come back), never while a game is played or streamed. Settings turns that off; Settings › About looks at any time.
- A new version shows as one notice, again a day later while it waits, as a count on Downloads, at the top of Downloads and in Settings › About. Nothing installs
  before you press Update.
- The update comes the way MyGS was installed: the AppImage and the tar are replaced in place, and the RPM, deb and Arch package
  are installed by the system's package manager, for which the system asks for your password. A package from elsewhere and a
  build of your own open the release's page.
- An update is accepted only from this project's own releases, with the listed checksum and newer than the installed version.
  A package is checked again as the administrator before it is installed.
- A restart finishes it. MyGS does not restart while a game or a download runs, and says so.

## Add-ons: emulators, launchers and recomps

- Emulators and launchers are add-ons with their own repositories and licences. They install from a signed list or from an address.
- Before an install you see what it is and where it comes from, and agree to exactly that version. A list or a file that changed asks again.
- Recompiled games described by a `recomplauncher.json` install from their releases. You supply your own game file.
- Add-ons can add settings, achievements, cheats and mods to a game's page. See the [add-on standard](extensions/STANDARD.md).

## Settings

- Defaults live in Settings, changes for one game in that game's panel, and each choice has one place.
- The host describes its settings pages and every app draws them, so all apps show the same.
- English and Arabic, with the whole layout mirrored.

## Privacy

- MyGS has no account and no server of its own. It contacts the stores you signed in to, the lists you added, the
  services for pictures and game facts, and the update file of this project.
- Logs hold no credentials. A device in your group can ask a host for the newest lines of its log, for finding a problem;
  paths are taken out of them. A diagnostic export contains only a fixed set of fields.

## Not there yet

- Guests and shared sessions with people outside the group.
- Hosts on Windows or macOS, and apps for iOS.
- More than one game at a time on one host.
