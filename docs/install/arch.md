# Arch, CachyOS and EndeavourOS

## The short way

```sh
curl -fsSL https://install.mygamestation.app | sh
```

It says what it will do, asks, and then does everything on this page. **The first time it updates your whole system**, because Arch
does not support adding packages to one that is behind. The same command updates MyGS later: then only MyGS changes, and nothing
happens when you have the newest version.

## By hand

1. Turn on `[multilib]`, which has the 32-bit libraries games need: remove the `#` before these two lines in
   `/etc/pacman.conf`.

   ```ini
   [multilib]
   Include = /etc/pacman.d/mirrorlist
   ```

2. Update the system:

   ```sh
   sudo pacman -Syu
   ```

3. [Download the package](https://get.mygamestation.app/arch), and in the folder it is in:

   ```sh
   sudo pacman -U ./mygs-*-x86_64.pkg.tar.zst
   ```

   If pacman asks which 32-bit driver to install, take the one for your graphics card: `lib32-nvidia-utils`,
   `lib32-vulkan-radeon` or `lib32-vulkan-intel`.

## Firewall

Your other devices reach this one over UDP 48189 and 48190. The one-line installer opens them. By hand:

With ufw, as on CachyOS:

```sh
sudo ufw allow 48189:48190/udp
```

With firewalld:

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
sudo pacman -R mygs
```

Your games, saves and settings stay. To remove those too, delete `~/.config/mygs`, `~/.config/mygs-desktop`,
`~/.config/mygs-host`, `~/.local/share/mygs`, `~/.local/share/mygs-desktop` and `~/Games/MyGS`. **Saves that are not in a store's
cloud are gone then.**
