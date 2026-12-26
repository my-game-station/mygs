# MyGS Launcher, a home screen for the TV

MyGS Launcher is the TV app and a home screen in one: your inputs, apps and games. For Android TV or Google TV 8 or newer.

1. Get the file onto the TV, in one of these ways:
   - Open `get.mygamestation.app/tv-launcher` in a browser app on the TV.
   - Download it on a phone and send it with an app such as Send Files to TV.
   - From a computer, with the TV's network debugging on: `adb connect <the TV's address>` and `adb install mygs-tv-launcher-*.apk`
2. Open the file. Android asks once whether that app may install others: allow it.
3. Choose **Install**.
4. Press Home and choose MyGS Launcher, always. Or in the Launcher: Settings, Home, **Default home app**.
5. Add your machine under **Devices**. Approve the TV on the machine.

## Update

MyGS tells you about a new version. Press **Update**, and Android asks you to confirm.

## Remove

In the Launcher, open Settings, Home and set **Turn off after** to **Off**: Android does not remove an app that may turn the TV off.
Then, in the TV's settings, open **Apps**, MyGS Launcher, **Uninstall**. The TV goes back to its own home screen.
