# AppImage, for any Linux

One file that runs without being installed. It needs 64-bit Linux with glibc 2.44 or newer, and a processor with AVX2.

1. [Download the AppImage](https://get.mygamestation.app/appimage).
2. Make it executable: in the file's properties, or with

   ```sh
   chmod +x MyGS-*-x86_64.AppImage
   ```

3. Open it. If a system package is missing, MyGS says which and how to install it.

Keep the file in a folder where it can stay: starting MyGS at login and the shortcuts of games use it.

## Update

MyGS tells you about a new version, and replaces the file when you say so.

## Firewall

Your other devices reach this one over UDP 48189 and 48190. The one-line installer opens them. By hand:

With firewalld:

```sh
sudo firewall-cmd --permanent --add-port=48189-48190/udp
sudo firewall-cmd --reload
```

With ufw:

```sh
sudo ufw allow 48189:48190/udp
```

## Remove

Quit MyGS from its tray icon and delete the file and `~/.local/opt/mygs-appimage`. Your games, saves and settings stay. To remove those too, delete `~/.config/mygs`, `~/.config/mygs-desktop`,
`~/.config/mygs-host`, `~/.local/share/mygs`, `~/.local/share/mygs-desktop` and `~/Games/MyGS`. **Saves that are not in a store's
cloud are gone then.**
