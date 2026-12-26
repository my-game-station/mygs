//! The window-free app actions of `mygs_call`, shared by both desktop apps. The window, tray,
//! dialog and exit actions stay in each app.
use crate::{Instance, diagnostics, instance, update};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// What only the app knows about its view, for the diagnostics preview.
#[derive(Clone, Copy, Default)]
pub struct AppView {
    pub ready: bool,
    pub tray: bool,
}

/// Answers a window-free app action, or `None` when the app handles `operation` itself.
pub async fn app_call(
    operation: &str,
    payload: Option<Value>,
    view: AppView,
) -> Option<Result<Value, String>> {
    let text = |key: &str, default: &str| {
        payload
            .as_ref()
            .and_then(|v| v[key].as_str())
            .unwrap_or(default)
            .to_owned()
    };
    Some(match operation {
        "app.diagnostics.preview" => diagnostics::preview(view.ready, view.tray)
            .map(|preview| json!(preview))
            .map_err(str::to_owned),
        "app.autostart" => autostart(payload.unwrap_or(json!({}))),
        "app.open-url" => {
            let url = text("url", "");
            if !external_url(&url) {
                mygs_library::log::line(
                    "desktop",
                    &format!(
                        "open-url refused reason=not-allowed host={}",
                        url_host(&url)
                    ),
                );
                return Some(Err("Unsupported external link".into()));
            }
            open_browser(&url).map(|()| json!({"ok":true}))
        }
        "app.update-check" => {
            let channel = text("channel", "stable");
            blocking(move || update::check(&channel)).await
        }
        "app.update-install" => {
            let version = text("version", "");
            blocking(move || update::install(&version)).await
        }
        "app.update-status" => Ok(update::status()),
        "app.update-restart" => update::restart().await.map_err(told),
        _ => return None,
    })
}

async fn blocking(
    work: impl FnOnce() -> anyhow::Result<Value> + Send + 'static,
) -> Result<Value, String> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| e.to_string())?
        .map_err(told)
}

/// The app gets the code or the sentence; the cause stays in the log.
fn told(error: anyhow::Error) -> String {
    mygs_library::log::line("update", &format!("{error:#}"));
    error.to_string()
}

/// `app.diagnostics.export`: only a native-owned, previously reviewed snapshot. UI-supplied
/// JSON and paths are ignored; `choose` is the app's save dialog, asked only once the preview
/// is valid. Blocking: the app runs it off its UI thread.
pub fn export_diagnostics(
    payload: &Value,
    choose: impl FnOnce() -> Result<Option<PathBuf>, &'static str>,
) -> Result<Value, String> {
    let json = diagnostics::export_json(payload).map_err(str::to_owned)?;
    let Some(path) = choose().map_err(str::to_owned)? else {
        return Ok(json!({"status":"cancelled"}));
    };
    diagnostics::write_export(&path, &json).map_err(str::to_owned)?;
    Ok(json!({"status":"saved"}))
}

fn open_browser(url: &str) -> Result<(), String> {
    let mut command = std::process::Command::new("xdg-open");
    for (name, _) in crate::webview_gpu::not_for_children() {
        command.env_remove(name);
    }
    command
        .arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(|mut child| {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        })
        .map_err(|error| {
            mygs_library::log::line(
                "desktop",
                &format!("open-url failed reason=spawn-failed error={error}"),
            );
            "Could not open your browser".to_owned()
        })
}
/// `https://github.com/<owner>/<repo>` and nothing else: the one link the app opens in a browser.
fn repository_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://github.com/") else {
        return false;
    };
    let part = |s: &str| {
        !s.is_empty()
            && s.len() <= 100
            && s != "."
            && s != ".."
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
    };
    matches!(rest.trim_end_matches('/').split('/').collect::<Vec<_>>().as_slice(), [o, r] if part(o) && part(r))
}
/// The host part of `url` only, for logs: the path and query can carry data.
fn url_host(url: &str) -> &str {
    let rest = url.split_once("://").map_or("", |(_, rest)| rest);
    rest.split(['/', '?', '#']).next().unwrap_or_default()
}
fn external_url(url: &str) -> bool {
    repository_url(url)
        || crate::update::ours(url)
        || url == mygs_store_epic::BROWSER_LOGIN_URL
        || epic_activation(url)
        || matches!(
            url,
            "https://legendary.gl/epiclogin"
                | "https://github.com/derrod/legendary#installation"
                | "https://store.steampowered.com/subscriber_agreement/"
        )
}
/// Epic's device code page: `https://www.epicgames.com/activate?userCode=<CODE>`,
/// the code 4 to 16 ASCII letters and digits, nothing else.
fn epic_activation(url: &str) -> bool {
    url.strip_prefix("https://www.epicgames.com/activate?userCode=")
        .is_some_and(|code| {
            (4..=16).contains(&code.len()) && code.bytes().all(|b| b.is_ascii_alphanumeric())
        })
}
/// Resolve the executable to start the app with later. An AppImage is started from its own
/// file, which an update replaces; its wrapper is only this build's copy. Else prefer the wrapper
/// the installer exports via `MYGS_LAUNCHER_WRAPPER` (so the autostart inherits
/// the wrapper environment: MYGS_CLIENT_BINARY,
/// TMPDIR). Only accept it when it is an absolute path
/// to a regular file this user owns and that is executable; otherwise fall back
/// to the current executable.
/// This program's path for starting another copy of it. After an update replaced the
/// binary on disk, Linux reports the running one as `<path> (deleted)`; the file now at
/// `<path>` is the installed one, so that is started instead.
pub fn own_exe() -> std::io::Result<PathBuf> {
    Ok(live_exe(std::env::current_exe()?))
}
fn live_exe(exe: PathBuf) -> PathBuf {
    if exe.exists() {
        return exe;
    }
    match exe.to_str().and_then(|s| s.strip_suffix(" (deleted)")) {
        Some(installed) if Path::new(installed).is_file() => PathBuf::from(installed),
        _ => exe,
    }
}
pub fn launcher_exec() -> Result<PathBuf, String> {
    use std::os::unix::fs::MetadataExt;
    use std::os::unix::fs::PermissionsExt;
    if let Some(appimage) = update::current_appimage() {
        return Ok(appimage);
    }
    if let Some(value) = std::env::var_os("MYGS_LAUNCHER_WRAPPER") {
        let path = PathBuf::from(&value);
        if path.is_absolute()
            && let Ok(meta) = std::fs::metadata(&path)
        {
            let owned = meta.uid() == unsafe { libc::geteuid() };
            let executable = meta.permissions().mode() & 0o111 != 0;
            if meta.is_file() && owned && executable {
                return Ok(path);
            }
        }
    }
    own_exe().map_err(|e| e.to_string())
}

/// Start `exe args` in its own session. The process can outlive the launcher.
/// Drain stderr with the shared bounded logger while the parent is alive.
pub fn spawn_detached(exe: &Path, args: &[&str]) -> std::io::Result<()> {
    use std::os::unix::process::CommandExt;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let mut command = std::process::Command::new(exe);
    command
        .args(args)
        .env_remove(crate::single_instance::QUIT_FORWARDER)
        .env(crate::lifecycle::MANAGED_STDERR, "1")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped());
    // The started app makes its own webview GPU choice.
    for (name, _) in crate::webview_gpu::not_for_children() {
        command.env_remove(name);
    }
    // SAFETY: setsid is async-signal-safe.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let child = {
        let _entered = runtime.enter();
        tokio::process::Command::from(command).spawn()
    };
    let mut child = match child {
        Ok(child) => child,
        Err(error) => {
            runtime.shutdown_background();
            return Err(error);
        }
    };
    let stderr = child.stderr.take().expect("piped stderr");
    std::thread::spawn(move || {
        runtime.block_on(async {
            use mygs_library::log::{self, CaptureLimits};
            let (status, ()) = tokio::join!(
                child.wait(),
                log::capture(stderr, "desktop", "launcher", CaptureLimits::long_lived())
            );
            match status {
                Ok(status) if status.success() => (),
                Ok(status) => log::line("desktop", &format!("launcher failed: {status}")),
                Err(error) => log::line("desktop", &format!("launcher wait failed: {error}")),
            }
        });
    });
    Ok(())
}

/// Build the autostart desktop-entry text for a given Exec target. Pure and
/// testable; the Exec field is shell-quoted so a path with special characters
/// cannot break the entry.
fn autostart_desktop_entry(exec_target: &str, name: &str) -> String {
    let program = crate::bridge::quote(exec_target);
    format!(
        "[Desktop Entry]\nType=Application\nName={name}\nExec={program} --tray\nTerminal=false\nX-GNOME-Autostart-enabled=true\n"
    )
}

fn autostart(payload: Value) -> Result<Value, String> {
    let identity = instance().map_err(|error| error.to_string())?;
    let config = if identity.app_id == "app.mygs.steam-standalone" {
        std::env::var_os("MYGS_SESSION_CONFIG_HOME")
            .map(PathBuf::from)
            .ok_or("Session configuration directory unavailable")?
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
            .ok_or("Configuration directory unavailable")?
    };
    autostart_with_config(payload, &identity, &config, launcher_exec)
}

fn autostart_with_config(
    payload: Value,
    identity: &Instance,
    config: &std::path::Path,
    resolve_exec: impl FnOnce() -> Result<PathBuf, String>,
) -> Result<Value, String> {
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    let path = if identity.app_id == "app.mygs.steam-standalone" {
        if !config.is_absolute() {
            return Err("Session configuration directory must be absolute".to_string());
        }
        config.join("autostart/app.mygs.steam-standalone.desktop")
    } else {
        mygs_library::layout::autostart(config)
    };
    if let Some(enabled) = payload.get("enabled").and_then(Value::as_bool) {
        let dir = path.parent().unwrap();
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        if enabled {
            let exec = resolve_exec()?;
            let text = autostart_desktop_entry(&exec.to_string_lossy(), identity.title);
            // Write atomically so a crash mid-write cannot leave a half entry.
            let mut temp = tempfile::NamedTempFile::new_in(dir).map_err(|e| e.to_string())?;
            temp.as_file()
                .set_permissions(std::fs::Permissions::from_mode(0o644))
                .map_err(|e| e.to_string())?;
            temp.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
            temp.as_file().sync_all().map_err(|e| e.to_string())?;
            temp.persist(&path).map_err(|e| e.to_string())?;
        } else if path.exists() {
            std::fs::remove_file(&path).map_err(|e| e.to_string())?;
        }
    }
    let enabled = std::fs::read_to_string(path).is_ok_and(|s| {
        !s.contains("Hidden=true") && !s.contains("X-GNOME-Autostart-enabled=false")
    });
    Ok(json!({"enabled":enabled}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::instance_for;
    use serde_json::json;

    #[test]
    fn autostart_entry_quotes_exec_and_starts_the_tray() {
        let text = autostart_desktop_entry("/home/user/.local/bin/mygs-desktop", "MyGS");
        assert!(text.contains("Exec=\"/home/user/.local/bin/mygs-desktop\" --tray\n"));
        assert!(!text.contains("--start-minimized"));
        assert!(text.contains("X-GNOME-Autostart-enabled=true"));
        assert!(text.starts_with("[Desktop Entry]"));
        // A path with shell metacharacters stays contained in the quoted Exec.
        let tricky = autostart_desktop_entry("/home/user/wei$rd/`x`/mygs desktop", "MyGS");
        assert!(tricky.contains("\\$"));
        assert!(tricky.contains("\\`"));
        let percent = autostart_desktop_entry("/home/user/50%/mygs", "MyGS");
        assert!(percent.contains("Exec=\"/home/user/50%%/mygs\" --tray\n"));
        assert!(tricky.lines().filter(|l| l.starts_with("Exec=")).count() == 1);
    }

    #[test]
    fn hybrid_autostart_reads_and_writes_the_installed_entry() {
        let identity = instance_for(None).unwrap();
        for installed in [false, true] {
            let config = tempfile::tempdir().unwrap();
            let path = config.path().join("autostart/mygs.desktop");
            if installed {
                std::fs::create_dir(path.parent().unwrap()).unwrap();
                std::fs::write(&path, "[Desktop Entry]\n").unwrap();
            }
            assert_eq!(
                autostart_with_config(json!({}), &identity, config.path(), || unreachable!())
                    .unwrap(),
                json!({"enabled": installed})
            );
            let wrapper = config.path().join("mygs-desktop");
            assert_eq!(
                autostart_with_config(json!({"enabled": true}), &identity, config.path(), || {
                    Ok(wrapper)
                })
                .unwrap(),
                json!({"enabled": true})
            );
            assert!(std::fs::read_to_string(path).unwrap().contains(" --tray"));
        }
    }

    #[test]
    fn standalone_autostart_uses_session_config_without_replacing_hybrid() {
        let directory = tempfile::tempdir().unwrap();
        let config = directory.path().join("custom-session-config");
        let autostart_dir = config.join("autostart");
        std::fs::create_dir_all(&autostart_dir).unwrap();
        let hybrid = autostart_dir.join("mygs.desktop");
        std::fs::write(&hybrid, "hybrid autostart sentinel\n").unwrap();
        let identity = instance_for(Some(std::ffi::OsStr::new("steam-standalone"))).unwrap();
        let wrapper = directory.path().join("mygs-standalone");
        let result = autostart_with_config(json!({"enabled": true}), &identity, &config, || {
            Ok(wrapper.clone())
        })
        .unwrap();
        assert_eq!(result, json!({"enabled": true}));
        let comparison = autostart_dir.join("app.mygs.steam-standalone.desktop");
        let entry = std::fs::read_to_string(&comparison).unwrap();
        assert!(entry.contains("Name=MyGS standalone\n"));
        assert!(entry.contains(&format!("Exec=\"{}\" --tray\n", wrapper.display())));
        assert_eq!(
            std::fs::read_to_string(&hybrid).unwrap(),
            "hybrid autostart sentinel\n"
        );
        autostart_with_config(
            json!({"enabled": false}),
            &identity,
            &config,
            || unreachable!(),
        )
        .unwrap();
        assert!(!comparison.exists());
        assert_eq!(
            std::fs::read_to_string(&hybrid).unwrap(),
            "hybrid autostart sentinel\n"
        );
        assert!(
            autostart_with_config(
                json!({"enabled": true}),
                &identity,
                std::path::Path::new("relative"),
                || unreachable!()
            )
            .is_err()
        );
    }

    #[test]
    fn a_replaced_binary_starts_the_installed_one() {
        let dir = tempfile::tempdir().unwrap();
        let installed = dir.path().join("mygs");
        std::fs::write(&installed, b"x").unwrap();
        let deleted = PathBuf::from(format!("{} (deleted)", installed.display()));
        assert_eq!(live_exe(deleted.clone()), installed);
        assert_eq!(live_exe(installed.clone()), installed);
        std::fs::remove_file(&installed).unwrap();
        assert_eq!(
            live_exe(deleted.clone()),
            deleted,
            "nothing to start in its place"
        );
    }

    #[test]
    fn launcher_exec_prefers_valid_wrapper_and_falls_back() {
        use std::os::unix::fs::PermissionsExt;
        // SAFETY: single-threaded test; restore the variable afterwards.
        let dir = tempfile::tempdir().unwrap();
        let wrapper = dir.path().join("mygs-desktop");
        std::fs::write(&wrapper, b"#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
        unsafe { std::env::set_var("MYGS_LAUNCHER_WRAPPER", &wrapper) };
        assert_eq!(launcher_exec().unwrap(), wrapper);

        // A non-executable wrapper is rejected and we fall back to current_exe.
        let plain = dir.path().join("not-exec");
        std::fs::write(&plain, b"x").unwrap();
        std::fs::set_permissions(&plain, std::fs::Permissions::from_mode(0o644)).unwrap();
        unsafe { std::env::set_var("MYGS_LAUNCHER_WRAPPER", &plain) };
        assert_eq!(launcher_exec().unwrap(), std::env::current_exe().unwrap());

        // A relative path is rejected.
        unsafe { std::env::set_var("MYGS_LAUNCHER_WRAPPER", "relative/mygs") };
        assert_eq!(launcher_exec().unwrap(), std::env::current_exe().unwrap());

        unsafe { std::env::remove_var("MYGS_LAUNCHER_WRAPPER") };
        assert_eq!(launcher_exec().unwrap(), std::env::current_exe().unwrap());
    }

    #[test]
    fn only_listed_links_open_in_a_browser() {
        assert!(external_url("https://legendary.gl/epiclogin"));
        assert!(external_url(
            "https://github.com/derrod/legendary#installation"
        ));
        for bad in [
            "https://legendary.gl/epiclogin?code=x",
            "https://legendary.gl.evil.test/epiclogin",
            "https://legendary.gl/other",
            "http://legendary.gl/epiclogin",
        ] {
            assert!(!external_url(bad), "{bad}");
        }
        let epic = mygs_store_epic::BROWSER_LOGIN_URL;
        assert!(external_url(epic));
        let (base, _) = epic.split_once('?').unwrap();
        for bad in [
            format!("{base}?redirectUrl=https%3A%2F%2Fevil.test"),
            format!("{epic}&x=1"),
            base.to_owned(),
            epic.replacen("https://", "http://", 1),
            epic.replacen("www.epicgames.com", "www.epicgames.com.evil.test", 1),
        ] {
            assert!(!external_url(&bad), "{bad}");
        }
        assert_eq!(url_host(epic), "www.epicgames.com");
        let activate = "https://www.epicgames.com/activate?userCode=ABCD1234";
        assert!(external_url(activate));
        for bad in [
            format!("{activate}&redirect=https://evil.test"),
            format!("{activate}#x"),
            format!("{activate}%2F"),
            "https://www.epicgames.com/activate?userCode=AB%31".into(),
            "https://www.epicgames.com/activate?userCode=ABC".into(),
            "https://www.epicgames.com/activate?userCode=A234567890123456X".into(),
            "https://www.epicgames.com/activate?userCode=".into(),
            "https://www.epicgames.com/activate?other=ABCD1234".into(),
            "https://www.epicgames.com/activate?userCode=ABCD1234&userCode=X".into(),
            "https://www.epicgames.com/activate/?userCode=ABCD1234".into(),
            "https://www.epicgames.com.evil.test/activate?userCode=ABCD1234".into(),
            "https://epicgames.com/activate?userCode=ABCD1234".into(),
            "https://www.epicgames.com@evil.test/activate?userCode=ABCD1234".into(),
            activate.replacen("https://", "http://", 1),
        ] {
            assert!(!external_url(&bad), "{bad}");
        }
        assert_eq!(url_host("not a url"), "");
        assert!(
            repository_url("https://github.com/o/r") && repository_url("https://github.com/o/r.x/")
        );
        for bad in [
            "http://github.com/o/r",
            "https://github.com/o",
            "https://github.com/o/r/issues",
            "https://github.com/../r",
            "https://github.com.evil.test/o/r",
            "https://github.com/o/r?x=1",
            "-x",
        ] {
            assert!(!repository_url(bad), "{bad}");
        }
    }

    #[tokio::test]
    async fn window_actions_are_left_to_the_app() {
        for op in [
            "window.show",
            "app.exit",
            "app.pick-file",
            "app.diagnostics.export",
            "bootstrap",
        ] {
            assert!(
                app_call(op, None, AppView::default()).await.is_none(),
                "{op}"
            );
        }
    }

    #[tokio::test]
    async fn an_unlisted_link_is_refused_before_a_browser_starts() {
        let result = app_call(
            "app.open-url",
            Some(json!({"url": "https://evil.test/"})),
            AppView::default(),
        )
        .await
        .unwrap();
        assert_eq!(result.unwrap_err(), "Unsupported external link");
    }

    #[tokio::test]
    async fn diagnostics_export_writes_only_to_the_path_the_app_chose() {
        // One test: the preview is process-wide, so a parallel preview would expire this one.
        let preview = app_call(
            "app.diagnostics.preview",
            None,
            AppView {
                ready: true,
                tray: false,
            },
        )
        .await
        .unwrap()
        .unwrap();
        let payload = json!({"previewId": preview["previewId"]});
        let cancelled = export_diagnostics(&payload, || Ok(None)).unwrap();
        assert_eq!(cancelled, json!({"status": "cancelled"}));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mygs-diagnostics.json");
        let saved = export_diagnostics(&payload, || Ok(Some(path.clone()))).unwrap();
        assert_eq!(saved, json!({"status": "saved"}));
        assert!(
            std::fs::read_to_string(&path)
                .unwrap()
                .contains("\"frontendReady\": true")
        );
        // An unreviewed preview never reaches the save dialog.
        let refused = export_diagnostics(&json!({"previewId": "nope"}), || unreachable!());
        assert_eq!(refused.unwrap_err(), "diagnostics_preview_expired");
    }
}
