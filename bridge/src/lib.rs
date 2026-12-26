//! The desktop bridge to the owner host, used by the native desktop app
//! (`apps/desktop-native`). Nothing here knows about a window toolkit: the apps hand in what is
//! theirs (the sign-in window, window visibility, where pad navigation goes).
pub mod app;
pub mod bridge;
pub mod cli;
pub mod desktop_appearance;
pub mod desktop_notifications;
pub mod diagnostics;
pub mod exit_log;
pub mod file_chooser;
pub mod game_options;
pub mod host_service;
pub mod lifecycle;
pub mod local_management;
pub mod log_file;
pub mod native_save_migration;
pub mod navigation;
pub mod sign_in_helper;
pub mod single_instance;
pub mod sound;
pub mod tray_service;
pub mod tray_state;
pub mod update;
#[cfg(feature = "web-sign-in")]
pub mod web_sign_in;
pub mod webview_gpu;

static APP_VERSION: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();

/// The running app's version, set once by the app at start (the bridge's own is 0.0.0).
pub fn set_app_version(version: &'static str) {
    let _ = APP_VERSION.set(version);
}

pub fn app_version() -> Option<&'static str> {
    APP_VERSION.get().copied()
}

/// Which MyGS this process is: the normal app or the Steam standalone comparison build.
pub struct Instance {
    pub app_id: &'static str,
    pub title: &'static str,
    pub daemon_directory: &'static str,
    pub lock_name: &'static str,
    /// The tray process's Tauri identifier (single-instance name) and lock.
    pub tray_id: &'static str,
    pub tray_lock: &'static str,
}

pub fn instance_for(value: Option<&std::ffi::OsStr>) -> anyhow::Result<Instance> {
    match value {
        None => Ok(Instance {
            app_id: "app.mygs.desktop",
            title: "MyGS",
            daemon_directory: mygs_library::layout::SOCKETS,
            lock_name: "mygs-desktop.lock",
            tray_id: "app.mygs.desktop.tray",
            tray_lock: "mygs-desktop-tray.lock",
        }),
        Some(value) if value == "steam-standalone" => Ok(Instance {
            app_id: "app.mygs.steam-standalone",
            title: "MyGS standalone",
            daemon_directory: "mygs-steam-standalone-host",
            lock_name: "mygs-desktop-steam-standalone.lock",
            tray_id: "app.mygs.steam-standalone.tray",
            tray_lock: "mygs-desktop-steam-standalone-tray.lock",
        }),
        _ => anyhow::bail!("MYGS_INSTANCE must be unset or steam-standalone"),
    }
}

pub fn instance() -> anyhow::Result<Instance> {
    instance_for(std::env::var_os("MYGS_INSTANCE").as_deref())
}

/// The one list of action names. The desktop app refuses any operation not listed here.
pub const ACTIONS: &[&str] = &[
    // Handled in `app::app_call` or by the app itself (`mygs_call`).
    "app.ready",
    "window.show",
    "window.fullscreen",
    "app.exit",
    "app.exit-acknowledge",
    "app.diagnostics.preview",
    "app.diagnostics.export",
    "app.autostart",
    "app.pick-file",
    "app.open-url",
    "app.update-check",
    "app.update-install",
    "app.update-status",
    "app.update-restart",
    // Forwarded to `bridge::dispatch`.
    "bootstrap",
    "receiver.status",
    "profiles.wake",
    // The trusted group, forwarded to the control socket as they are (`bridge::group`).
    "group.status",
    "group.nearby",
    "group.ask",
    "group.invite",
    "group.cancel",
    "group.decide",
    "group.leave",
    "group.remove",
    "group.rename",
    "device.rename",
    "shortcut.create",
    "devices.stream.get",
    "devices.stream.set",
    "devices.connection.test",
    "layouts.list",
    "layouts.get",
    "layouts.set",
    "layouts.delete",
    "layouts.select",
    "settings.get",
    "settings.save",
    "configuration.export",
    "configuration.import",
    "extensions.list",
    "extensions.inspect",
    "extensions.install",
    "extensions.install_local",
    "extensions.remove",
    "extensions.check_updates",
    "extensions.rollback",
    "extensions.set_enabled",
    "extensions.icon",
    "extensions.releases",
    "extensions.set_channel",
    "extensions.skip_update",
    "extensions.install_release",
    "extensions.sources.list",
    "extensions.sources.add",
    "extensions.sources.accept",
    "extensions.sources.enable",
    "extensions.sources.remove",
    "extensions.sources.refresh",
    "extensions.store.list",
    "extensions.store.choose",
    "extensions.store.inspect",
    "extensions.store.image",
    "extensions.store.about",
    "page.get",
    "page.set",
    "page.run",
    "page.job",
    "game.input.set",
    "game.build",
    "game.saves.check",
    "game.saves.bring",
    "game.update",
    "session.settings.apply",
    "notifications.list",
    "progress.get",
    "progress.backups.list",
    "progress.backups.restore",
    "settings.definitions",
    "settings.resolve",
    "settings.set",
    "settings.page.list",
    "settings.page.get",
    "settings.page.set",
    "metadata.status",
    "metadata.set_key",
    "metadata.clear_key",
    "metadata.set_enabled",
    "metadata.set_order",
    "metadata.test",
    "play.screenshot",
    "notifications.pending",
    "library.changes",
    "notifications.presented",
    "notifications.resolve",
    "notifications.dismiss",
    "ask.list",
    "ask.get",
    "ask.answer",
    "ask.launch",
    "notifications.desktop",
    "compatibility.storage",
    "compatibility.storage.remove",
    "compatibility.config.get",
    "compatibility.config.save",
    "compatibility.runners",
    "compatibility.runtime-releases",
    "compatibility.runtime-suggestion",
    "compatibility.runtime-install",
    "compatibility.runtime-remove",
    "compatibility.runtime-jobs",
    "compatibility.runtime-pause",
    "compatibility.runtime-resume",
    "compatibility.runtime-cancel",
    // The app names no environment; Reset Windows setup is the one action on one.
    "compatibility.environment.reset",
    "compatibility.components.remove",
    "compatibility.game.get",
    "compatibility.game.save",
    "compatibility.game.keep-runtime",
    "local.disc.mount",
    "local.disc.list",
    "local.disc.unmount",
    "local.list",
    "local.add",
    "local.inspect",
    "local.fix_executable",
    "local.update",
    "identity.search",
    "identity.about",
    "identity.art",
    "identity.set",
    "identity.edit",
    "local.remove",
    "local.installer.begin",
    "local.installer.status",
    "local.installer.cancel",
    "local.installer.finish",
    "local.installer.media",
    "locations.list",
    "locations.add",
    "locations.remove",
    "locations.set-default",
    "locations.sources",
    "locations.set-source",
    "locations.copies",
    "locations.remove-copy",
    "launch.check",
    "launch.check.discard",
    "steam.status",
    "steam.game-policy.save",
    "steam.runtime.status",
    "steam.runtime.setup",
    "steam.cloud.pending",
    "steam.native-saves.inspect",
    "steam.native-saves.preview",
    "steam.native-saves.status",
    "steam.native-saves.apply",
    "steam.native-saves.cancel",
    "store.list",
    "store.account",
    "store.sign-in",
    "store.sign-out",
    "store.library",
    "store.sync",
    "store.install",
    "store.update",
    "store.verify",
    "store.repair",
    "store.move",
    "store.uninstall",
    "store.import",
    "store.web-sign-in.start",
    "store.web-sign-in.status",
    "store.web-sign-in.cancel",
    "stores.available",
    "setup.step",
    "downloads.activity",
    "jobs.list",
    "jobs.pause",
    "jobs.resume",
    "jobs.cancel",
    "jobs.reorder",
    "jobs.clear",
    "hosting.get",
    "control",
    "feature",
    "metrics",
    "status",
    "library",
    "receiver.start",
    "receiver.continue_here",
    "receiver.disconnect",
    "controllers.join",
    "controllers.leave",
    "controllers.swap",
    "controllers.leave_host",
    "controllers.join_host",
    "controllers.status",
    "controllers.try",
    "session.close",
    "host.preparation.recover",
    "backend.start",
    "backend.stop",
    "host.exit",
    "shutdown",
];
