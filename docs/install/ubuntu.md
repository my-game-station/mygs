# Ubuntu

For Ubuntu 26.10 or newer. Older versions, and Debian 13, have an older glibc than MyGS needs.

## The short way

```sh
curl -fsSL https://install.mygamestation.app | sh
```

It says what it will do, asks, and then does everything on this page. The same command updates MyGS later: it finds the version you
have, and does nothing when that is the newest.

## By hand

1. Turn on 32-bit packages, which games need:

   ```sh
   sudo dpkg --add-architecture i386
   sudo apt update
   ```

2. [Download the package](https://get.mygamestation.app/ubuntu), and in the folder it is in:

   ```sh
   sudo apt install ./mygs_*_amd64.deb
   ```

## Firewall

Your other devices reach this one over UDP 48189 and 48190. The one-line installer opens them. By hand:

```sh
sudo ufw allow 48189:48190/udp
```

## Then

Open MyGS from the menu. Sign in to your stores in Settings, and add your other devices under **Devices**.

## Update

MyGS tells you about a new version, and installs it when you say so. Or install the newer package the same way.

## Remove

```sh
mygs --tray --quit
sudo apt remove mygs
```

Your games, saves and settings stay. To remove those too, delete `~/.config/mygs`, `~/.config/mygs-desktop`,
`~/.config/mygs-host`, `~/.local/share/mygs`, `~/.local/share/mygs-desktop` and `~/Games/MyGS`. **Saves that are not in a store's
cloud are gone then.**
