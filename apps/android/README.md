# Android apps

Kotlin with Jetpack Compose, and a native receiver in Rust. MIT; platform libraries keep their licences.

| Module | What |
| --- | --- |
| `:receiver` | Streaming: decoding, sound, input, USB controllers |
| `:core` | State shared by the apps: library, group, settings, jobs, questions. No screens |
| `:ui-common` | Shared look: components, icons, sounds, words |
| `:phone` | The phone and tablet app, `app.mygs.phone` |
| `:tv` | MyGS TV (`app.mygs.tv`) and MyGS Launcher (`app.mygs.launcher`), two flavours of one module |
| `native/` | The JNI crate, a member of the root Rust workspace |

## Build

JDK 17 or newer, Android SDK 37, NDK 29.0.14206865, and Rust with the Android targets:

```sh
rustup target add aarch64-linux-android armv7-linux-androideabi
./gradlew :phone:assembleDebug :tv:assembleTvDebug :tv:assembleLauncherDebug
./gradlew :core:testDebugUnitTest :ui-common:testDebugUnitTest :receiver:testDebugUnitTest \
  :tv:testTvDebugUnitTest :tv:testLauncherDebugUnitTest :phone:testDebugUnitTest
```

- Gradle builds the Rust part itself. `-PmygsTestAbi=armeabi-v7a` or `x86_64` builds one ABI, which is faster.
- The apps run on Android 8.0 (API 26) and later. The version is `mygsVersionName` and `mygsVersionCode` in `build.gradle`.
- Judge smoothness on a release build. After `adb install`, start the app once and then run
  `adb shell cmd package compile -m speed-profile -f <package>`, or Android prepares the code only later.
- `-PmygsTestHooks=true` builds the test hooks in. Release builds have none.
- `-PmygsUpdates=false` leaves the updater and the install permission out, for a store that updates apps itself. A release build
  fails when any of it is still in the APK, or when a normal build lacks it. With test hooks, `-PmygsUpdateTest=http://10.0.2.2:8099`
  reads the release list and files from a server on this PC, each under its host's name; debug builds have no public updates.
- Icons and store marks come from `tools/generate_icons.py`.

## Rules

- No TLS verifier that trusts everything and no clear-text fallback. A host is trusted by its certificate in the group.
- Nothing blocks the main thread: host calls run on the model's threads.
- Settings pages come from the host. `RegistryDefaults.kt` and `core/src/main/assets/settings/*.json` are generated, see
  [engineering standards](../../docs/ENGINEERING.md); do not edit them.
- A text on a screen is in `ui-common/src/main/res/values/strings.xml`, its Arabic beside it, and in `catalogue.xml`.
