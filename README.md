<h1 align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/brand/app-icon/logo.svg">
    <img src="assets/brand/app-icon/logo-on-light.svg" width="340" alt="MyGS">
  </picture>
</h1>

<p align="center"><b>My Game Station. All your games in one place, on every screen you own.</b></p>

MyGS puts your games from Steam, Epic Games, GOG, Amazon Games, emulators and your own folders into one library. Play
them on the machine they are on, or stream them to a laptop, a phone or the TV. Every screen works with a controller.

<p align="center">
  <img src="docs/images/desktop-library.jpg" width="820" alt="The MyGS library on a desktop">
</p>
<p align="center">
  <img src="docs/images/desktop-game.jpg" width="540" alt="A game's page on a desktop">
  <img src="docs/images/phone-library.jpg" width="135" alt="The library on a phone">
  <img src="docs/images/phone-game.jpg" width="135" alt="A game's page on a phone">
</p>
<p align="center"><sub>Every game in these pictures is an invented parody. You will have to bring your own.</sub></p>

> **Early version.** MyGS is in daily use by its author, and it is young. Expect rough edges, and keep a copy of saves
> you care about.

## What it does

- **One library** for every store and every device in your group, with one page per game and all its copies.
- **Downloads and updates** for all stores in one queue, on any of your devices, started from any of them.
- **Plays Windows games** through Proton. MyGS picks the version, and goes back if a new one does not work.
- **Streams with low latency** from NVIDIA, AMD and Intel, with HDR and surround sound, and the DualSense's haptics and
  triggers in games that support them.
- **Moves with you.** Start on the PC, continue on the TV. Saves follow, with a backup before anything is replaced.
- **Add-ons** bring emulators, launchers and recomps from signed lists, or from an address you trust.
- **No account and no server of its own.** Your devices talk to each other directly, at home or over your own VPN.

More in [what MyGS does](docs/FEATURES.md).

## What you need

| For | You need |
| --- | --- |
| The desktop app and the host | Linux on x86-64 with glibc 2.43 or newer: Fedora 44, Ubuntu 26.04, or a current Arch or CachyOS |
| Playing and streaming | A processor with AVX2, and a graphics card from NVIDIA, AMD or Intel with its video encoder |
| The phone or tablet app | Android 8 or newer |
| The TV app and MyGS Launcher | Android TV or Google TV 8 or newer |

Every Linux machine runs the same app and can be the host of its games. Phones and TVs receive. There is no host for
Windows or macOS.

## Install

On Linux, one command finds the right version for your system, installs it with what it needs, and later updates it. On
Fedora, Ubuntu and Arch, new versions then come with the updates of the system. It says what it will do first, and asks:

```sh
curl -fsSL https://install.mygamestation.app | sh
```

Or take the file yourself:

| For | Newest version | Instructions |
| --- | --- | --- |
| Fedora | [Download](https://get.mygamestation.app/fedora) | [How to install](docs/install/fedora.md) |
| Arch, CachyOS | [Download](https://get.mygamestation.app/arch) | [How to install](docs/install/arch.md) |
| Ubuntu | [Download](https://get.mygamestation.app/ubuntu) | [How to install](docs/install/ubuntu.md) |
| Other Linux, without root | [Download](https://get.mygamestation.app/linux) | [How to install](docs/install/linux.md) |
| AppImage, any Linux | [Download](https://get.mygamestation.app/appimage) | [How to install](docs/install/appimage.md) |
| Android phone or tablet | [Download](https://get.mygamestation.app/phone) | [How to install](docs/install/android-phone.md) |
| Android TV, Google TV | [Download](https://get.mygamestation.app/tv) | [How to install](docs/install/android-tv.md) |
| MyGS Launcher, the TV's home screen | [Download](https://get.mygamestation.app/tv-launcher) | [How to install](docs/install/android-tv-launcher.md) |

Then open MyGS. Your installed games are there. Sign in to your stores in Settings, and add another device under
**Devices**: one approval and two digits, and both know each other.

Every version, with its `SHA256SUMS`, is in [Releases](https://github.com/my-game-station/mygs/releases).

### Flatpak

There is a Flatpak too: [how to install it](docs/install/flatpak.md).

**Why is MyGS not on Flathub?** Because [Flathub's rules](https://docs.flathub.org/docs/for-app-authors/requirements) leave an app like this
almost no chance.

MyGS is free and open source, and it puts all your games on every screen you own. That is not what gets you in. This is what keeps you out:

- **We are too new.** Apps that have existed only for a short time are generally not accepted. Flathub wants to see real use first. So the store
  where people go to find Flatpaks wants you to have been found already.
- **We build with AI.** The file that builds the package may contain nothing that AI made, or even helped with. AI-made code in the app has to be
  declared, and the amount of it can be reason enough to turn an app away. It does not have to be broken. It does not have to be unsafe.

We think that is the wrong way to judge software. Run it. Read the code. Try to break it. If it is bad, say no, and say why. But judge what it
does, not which tools its author used.

We really hope Flathub changes these rules for more sensible ones. Until then, you can get
MyGS in every way listed above, just not from Flathub's official repository.

## Where things are

| Folder | What |
| --- | --- |
| `apps/desktop-native`, `apps/sign-in` | The desktop app and its store sign-in window |
| `apps/android` | The phone app, MyGS TV and MyGS Launcher |
| `host` | The host: library, downloads, launch, saves, streaming sessions |
| `mss` | MyStreamStation, the streaming stack, with MyNav for launchers that ignore controllers |
| `input` | MyInput and MyInputV, controllers and virtual controllers |
| `stores`, `platform`, `core`, `bridge` | Stores, Proton and add-ons, shared rules, and the link between app and host |

Related: [Streamscope](https://github.com/my-game-station/streamscope), our build of gamescope that captures games, and
[KytyPS5](https://github.com/my-game-station/kytyps5-gs), an emulator add-on. The [official add-on list](https://github.com/my-game-station/addons) and [RecompGS](https://github.com/my-game-station/recompgs) have their own repositories.

## Read on

- [Building](docs/BUILDING.md) and [contributing](CONTRIBUTING.md)
- [What MyGS is for](docs/PRODUCT_SPEC.md), [architecture](docs/ARCHITECTURE.md) and [all documents](docs/README.md)
- [Making an add-on](docs/extensions/STANDARD.md)

## Licence

MyGS is free software under the [MIT licence](LICENSE). Parts of others keep their own, see [LICENSES.md](LICENSES.md),
and [CREDITS.md](CREDITS.md) thanks the people and projects behind it.

MyGS is not connected to Valve, Epic Games, GOG, Amazon, Sony, Microsoft or Nintendo. Their names and marks belong to
them and only say where a game comes from. You need your own games.
