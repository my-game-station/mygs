# Fedora

For Fedora 45 or newer. On Silverblue, Kinoite and Bazzite, use the [tar](linux.md) or the [AppImage](appimage.md).

## The short way

```sh
curl -fsSL https://install.mygamestation.app | sh
```

It says what it will do, asks, and then does everything on this page. The same command updates MyGS later: it finds the version you
have, and does nothing when that is the newest.

## By hand

1. [Download the package](https://get.mygamestation.app/fedora).
2. In the folder it is in:

   ```sh
   sudo dnf install ./mygs-*.x86_64.rpm
   ```

## Firewall

Your other devices reach this one over UDP 48189 and 48190. The one-line installer opens them. By hand:

```sh
sudo firewall-cmd --permanent --add-service=mygs
sudo firewall-cmd --reload
```

## Then

Open MyGS from the menu. Sign in to your stores in Settings, and add your other devices under **Devices**.

## Update

MyGS tells you about a new version, and installs it when you say so. Or install the newer package the same way.

## Remove

```sh
mygs --tray --quit
sudo dnf remove mygs
```

Your games, saves and settings stay. To remove those too, delete `~/.config/mygs`, `~/.config/mygs-desktop`,
`~/.config/mygs-host`, `~/.local/share/mygs`, `~/.local/share/mygs-desktop` and `~/Games/MyGS`. **Saves that are not in a store's
cloud are gone then.**
