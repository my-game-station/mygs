# Other Linux systems, without root

The tar installs MyGS for your user only, in `~/.local/opt/mygs-desktop`. It needs glibc 2.44 or newer, and a processor with AVX2.

## The short way

```sh
curl -fsSL https://install.mygamestation.app | sh
```

It says what it will do, asks, and then does everything on this page. The same command updates MyGS later: it finds the version you
have, and does nothing when that is the newest.

## By hand

1. [Download the tar](https://get.mygamestation.app/linux).
2. In the folder it is in:

   ```sh
   tar --zstd -xf mygs-*-linux-x86_64.tar.zst
   ./mygs-*/install.sh
   ```

   If a system package is missing, it says which and how to install it. Install those and run it again.
3. For all features of controllers, run the command it prints at the end, and restart.

## Then

Open MyGS from the menu. Sign in to your stores in Settings, and add your other devices under **Devices**.

## Update

MyGS tells you about a new version, and installs it when you say so. Or unpack a newer tar and run its `install.sh`.

## Remove

```sh
~/.local/opt/mygs-desktop/install.sh --uninstall
```

Your games, saves and settings stay. To remove those too, delete `~/.config/mygs`, `~/.config/mygs-desktop`,
`~/.config/mygs-host`, `~/.local/share/mygs`, `~/.local/share/mygs-desktop` and `~/Games/MyGS`. **Saves that are not in a store's
cloud are gone then.**
