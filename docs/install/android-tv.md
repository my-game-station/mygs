# Android TV and Google TV

For Android 8 or newer. The app plays the games of your Linux machines: at least one of them needs MyGS. To make MyGS the
TV's home screen as well, take [MyGS Launcher](android-tv-launcher.md) instead.

1. Get the file onto the TV, in one of these ways:
   - Open `get.mygamestation.app/tv` in a browser app on the TV.
   - Download it on a phone and send it with an app such as Send Files to TV.
   - From a computer, with the TV's network debugging on: `adb connect <the TV's address>` and `adb install mygs-tv-[0-9]*.apk`
2. Open the file. Android asks once whether that app may install others: allow it.
3. Choose **Install**.
4. Open MyGS and add your machine under **Devices**. Approve the TV on the machine.

## Update

MyGS tells you about a new version. Press **Update**, and Android asks you to confirm.

## Remove

In the TV's settings, open **Apps**, MyGS, **Uninstall**. Your games and saves are on your machines and stay there.
