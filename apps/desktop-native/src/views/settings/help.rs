//! Help for what the app draws itself (a served row brings its own), and the examples.
use crate::i18n::tr;
pub(super) fn help(id: &str) -> Option<&'static str> {
    Some(match id {
        "auto-bitrate" => tr(
            "Start from recent delivery on this connection and adjust video bitrate during play.",
        ),
        "stop-host" => tr(
            "Go offline or online. If a game is running, choose whether to end it now or go offline after it finishes.",
        ),
        "compatibility.default_runtime" => tr(
            "Proton runs Windows games on Linux. Automatic uses the newest version installed on this host. A game that already runs keeps its version, and one game can have its own in its More panel.",
        ),
        "compatibility.runtime-status" => tr(
            "A fixed set of Linux system files that Proton runs inside, the same one the store's client ships, so games do not depend on what this host has installed. MyGS installs it and keeps it up to date. There is nothing to choose.",
        ),
        "compatibility.umu-status" => tr(
            "A small launcher that starts Windows games the way the store's client would. MyGS installs it and keeps it up to date. There is nothing to choose.",
        ),
        "advanced.proton-versions" => {
            tr("Download other Proton versions, or remove ones no game uses.")
        }
        "advanced.runtime-versions" => tr(
            "The runtime copies installed on this host. Download a missing one or remove an old one.",
        ),
        "advanced.umu-versions" => tr(
            "The UMU copies installed on this host. Download it when it is missing or remove an old one.",
        ),
        "advanced.compatibility" => {
            tr("Custom executables, stored data and each store's own compatibility settings.")
        }
        "storage.default_location" => {
            tr("The folder new downloads go to. Existing installations are not moved.")
        }
        "meta.version" => tr("Installed version of this emulator."),
        "meta.source_url" => tr("Where this emulator was installed from."),
        "meta.license" => tr("The license this emulator is released under."),
        "meta.method" => tr("Whether it was installed as a release or built from source."),
        "meta.previous_version" => tr("The version installed before this one."),
        "version.update" => tr(
            "Installs the newest release of the channel this emulator follows. Its data and settings are kept. Skip this version to hide it until a newer one appears.",
        ),
        "version.installing" => tr("The update is installing. Downloads shows its progress."),
        "version.installed" => tr(
            "The installed version and the channel it follows for updates. Open it to change the channel or install any listed version, older ones too.",
        ),
        "check-update" => tr("Looks for a newer release now. MyGS also checks once a day."),
        "install" => tr("Installs this emulator on this device from the repository a host used."),
        "repair" => {
            tr("Installs the same version again from its repository. Data and settings are kept.")
        }
        "enable" => tr("A disabled emulator keeps its data, but its games are hidden."),
        "import" => tr("Reads the emulator’s settings from a file."),
        "export" => tr("Saves the emulator’s settings to a file."),
        "remove" => {
            tr("Removes the emulator from this device. You choose whether its data goes too.")
        }
        "version" => {
            tr("This app’s version, the commit it was built from and the day it was built.")
        }
        "credits" => tr("The projects MyGS is built with. Open one to read its license."),
        "license" => tr("MyGS is free software under the MIT License."),
        _ => return None,
    })
}
pub(super) fn example(id: &str) -> Option<&'static str> {
    Some(match id {
        "display.resolution" => {
            tr("1920 × 1080 fits a 1080p display and uses less bandwidth than 3840 × 2160.")
        }
        "hosting.name" => tr("For example: Living room, Studio or Upstairs."),
        "hosting.port" => tr(
            "A new port takes effect after hosting restarts. Saved devices may need its updated address.",
        ),
        "display.aspect" => tr(
            "A 16:9 game on an ultrawide display keeps side borders with Fit, or crops the picture with Fill.",
        ),
        "emu.controller_color" => {
            tr("For example: #3060ff. Leave it empty to keep the game default.")
        }
        _ => return None,
    })
}
