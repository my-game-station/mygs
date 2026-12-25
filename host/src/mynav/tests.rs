use super::*;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

#[test]
fn routes_keep_arguments_and_disable_xalia_inside_both_displays() {
    for (program, verb) in [
        ("proton", "waitforexitandrun"),
        ("proton", "run"),
        ("umu-run", "game.exe"),
        ("wine", "game.exe"),
        ("wine64", "game.exe"),
    ] {
        for display in ["1", "0"] {
            let base: mss_session::Game = serde_json::from_value(json!({
                "id":"test", "name":"test", "executable":format!("/runtime/{program}"),
                "args":[verb,"a b"],
                "env":{"WINEPREFIX":"/prefix","DISPLAY":":1","PROTON_ENABLE_WAYLAND":display}
            }))
            .unwrap();
            for local in [true, false] {
                let mut game = base.clone();
                if local {
                    game.args.splice(
                        ..0,
                        [
                            "-f".into(),
                            "--".into(),
                            game.executable.display().to_string(),
                        ],
                    );
                    game.executable = "/opt/streamscope".into();
                }
                policy::apply(&mut game);
                wrap(
                    &mut game,
                    local.then_some(Path::new("/private")),
                    "/bin/myguardian",
                );
                assert_eq!(game.env["PROTON_USE_XALIA"], "0");
                assert_eq!(game.env["PROTON_ENABLE_WAYLAND"], display);
                assert_eq!(game.env["WINEPREFIX"], "/prefix");
                let argv: Vec<_> = std::iter::once(game.executable.to_str().unwrap())
                    .chain(game.args.iter().map(String::as_str))
                    .collect();
                if local {
                    assert_eq!(&argv[..3], ["/opt/streamscope", "-f", "--"]);
                    assert_eq!(game.env[SOCKET], "/private/mynav.sock");
                } else {
                    assert!(!game.env.contains_key(SOCKET));
                }
                assert_eq!(
                    &argv[argv.len() - 5..],
                    [
                        "/bin/myguardian",
                        FLAG,
                        base.executable.to_str().unwrap(),
                        verb,
                        "a b"
                    ]
                );
            }
        }
    }
}

#[tokio::test]
async fn wine_loader_uses_the_post_setup_prefix_server_and_nested_display() -> Result<()> {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let check = r#"test "$WINEPREFIX" = "/actual/pfx/" && test "$WINESERVER" = "/runtime/server" &&
test "$DISPLAY" = ":3" && test "$WAYLAND_DISPLAY" = "nested" && test "$PROTON_USE_XALIA" = 0 &&
test -z "$WINESERVERSOCKET$HOME""#;
    // The preloader runs as Proton runs it: [preloader, loader, helper], flags kept.
    std::fs::write(
        root.join("wine64-preloader"),
        format!(
            "#!/bin/sh\ntest \"$#\" = 2 && test \"$1\" = \"{}\" && test \"$2\" = \"/fixture/helper with spaces.exe\" && test \"$WINELOADERNOEXEC\" = 1 && {check}\n",
            root.join("wine64").display()
        ),
    )?;
    // The bare loader runs the helper alone, without the preloader's flags.
    std::fs::write(
        root.join("wine64"),
        format!(
            "#!/bin/sh\ntest \"$#\" = 1 && test -z \"$WINELOADERNOEXEC$WINEPRELOADRESERVE\" && {check}\n"
        ),
    )?;
    for name in ["wine64-preloader", "wine64"] {
        std::fs::set_permissions(root.join(name), std::fs::Permissions::from_mode(0o700))?;
    }
    std::fs::write(root.join("environ"),b"WINEPREFIX=/actual/pfx/\0WINESERVER=/runtime/server\0DISPLAY=:3\0WAYLAND_DISPLAY=nested\0PROTON_USE_XALIA=0\0WINESERVERSOCKET=9\0WINELOADERNOEXEC=1\0WINEPRELOADRESERVE=1-2\0")?;
    std::fs::write(
        root.join("cmdline"),
        b"wine64\0c:\\windows\\system32\\steam.exe\0",
    )?;
    let helper = Path::new("/fixture/helper with spaces.exe");
    std::fs::create_dir_all(root.join("root/fixture"))?;
    std::fs::write(root.join("root/fixture/helper with spaces.exe"), b"")?;
    let expected = prefixes(|key| (key == "STEAM_COMPAT_DATA_PATH").then(|| "/actual".into()));
    for name in ["wine64-preloader", "wine64"] {
        let _ = std::fs::remove_file(root.join("exe"));
        symlink(root.join(name), root.join("exe"))?;
        let mut command = wine(root, helper, &expected).unwrap().unwrap();
        assert!(command.status().await?.success(), "{name}");
        assert!(wine(root, helper, &[]).is_some());
    }
    assert!(wine(root, helper, &[PathBuf::from("/other/pfx")]).is_none());
    std::fs::write(
        root.join("cmdline"),
        b"wine64\0C:\\windows\\system32\\WINEBOOT.EXE\0--init\0",
    )?;
    assert!(wine(root, helper, &expected).is_none());
    std::fs::write(root.join("cmdline"), b"wine64\0game.exe\0")?;
    std::fs::remove_file(root.join("exe"))?;
    symlink(root.join("steam"), root.join("exe"))?;
    assert!(wine(root, helper, &[]).is_none());
    std::fs::remove_file(root.join("exe"))?;
    symlink(root.join("wine-preloader"), root.join("exe"))?;
    let cmd = wine(root, helper, &expected).unwrap().unwrap();
    assert_eq!(
        cmd.as_std().get_args().next(),
        Some(root.join("wine").as_os_str())
    );
    std::fs::write(root.join("environ"), b"WINEPREFIX=\0")?;
    assert!(wine(root, helper, &[]).is_none());
    std::fs::write(root.join("environ"), b"DISPLAY=:3\0")?;
    assert!(wine(root, helper, &[]).is_none());
    Ok(())
}

#[test]
fn causes_are_fixed_lines() {
    assert_eq!(
        describe(&[Cause::Ended as u8, 3]),
        "MyNav helper ended (status 3)"
    );
    assert_eq!(describe(&[Cause::Spawn as u8, 0]), Cause::Spawn.line());
    assert_eq!(describe(&[200, 0]), "MyNav reported an unknown diagnostic");
    assert_eq!(describe(b"text"), "MyNav reported an unknown diagnostic");
}

// Real time: a paused clock auto-advances while the socket waits on the kernel and races the connect attempts.
#[tokio::test]
async fn late_streamscope_receives_flat_relative_boxes_and_clear() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("mynav.sock");
    let (mut input, output) = tokio::io::duplex(8192);
    let read = highlight::read(output, &path, &|| {});
    let check = async {
        input.write_all(br#"{"version":2,"type":"hello","helper":"mynav","build":"test"}
{"version":2,"type":"window","hwnd":1,"width":790,"height":445,"title":"Fixture","client":{"x":3,"y":30,"width":784,"height":412},"unknown":true}
{"version":2,"type":"highlight","boxes":[{"kind":"target","rect":{"x":-2,"y":3,"width":4,"height":5}}]}
"#).await?;
        tokio::time::sleep(Duration::from_millis(150)).await;
        let listener = tokio::net::UnixListener::bind(&path)?;
        let mut lines = BufReader::new(listener.accept().await?.0).lines();
        let mut expected = json!({"version":1,"window":{"title":"Fixture","width":790,"height":445,"client":{"x":3,"y":30,"width":784,"height":412}},"boxes":[{"kind":"target","x":-2,"y":3,"width":4,"height":5}]});
        assert_eq!(
            serde_json::from_str::<Value>(&lines.next_line().await?.unwrap())?,
            expected
        );
        // Repaint an idle selection on reconnect without another controller event.
        drop(lines);
        drop(listener);
        std::fs::remove_file(&path)?;
        let listener = tokio::net::UnixListener::bind(&path)?;
        let mut lines = BufReader::new(listener.accept().await?.0).lines();
        assert_eq!(
            serde_json::from_str::<Value>(&lines.next_line().await?.unwrap())?,
            expected
        );
        input
            .write_all(b"{\"type\":\"highlight\",\"version\":2,\"boxes\":[]}\n")
            .await?;
        expected["boxes"] = json!([]);
        assert_eq!(
            serde_json::from_str::<Value>(&lines.next_line().await?.unwrap())?,
            expected
        );
        Ok(())
    };
    tokio::select! {
        result = read => result,
        result = check => result,
        _ = tokio::time::sleep(Duration::from_secs(3)) => panic!("no frame"),
    }
}

// Real time: the helper is a real process.
#[tokio::test]
async fn broken_helpers_are_reaped_with_their_cause() {
    let hello = r#"echo '{"version":2,"type":"hello","helper":"mynav","build":"t"}'"#;
    for (script, expected, said) in [
        ("exit 1".to_string(), (Cause::Hello, 1), false),
        (
            "echo garbage; echo diagnostic >&2; exit 0".into(),
            (Cause::Hello, 0),
            false,
        ),
        ("exec /missing".into(), (Cause::Hello, 127), false),
        // Wine's start.exe hands over: the loader exits, the helper keeps the pipes.
        (
            format!("exec 3<&0; (sleep 0.3; {hello}; sleep 0.3) <&3 & exit 0"),
            (Cause::Ended, 0),
            true,
        ),
        (
            format!("{hello}; echo fixme >&2; exit 4"),
            (Cause::Ended, 4),
            true,
        ),
        (
            format!("{hello}; echo garbage; exec /bin/sleep 60"),
            (Cause::Output, 0),
            true,
        ),
    ] {
        let mut command = Command::new("/bin/sh");
        let dir = tempfile::tempdir().unwrap();
        command
            .env_clear()
            .current_dir(dir.path())
            .args(["-c", &format!("echo $$ > pid; {script}")]);
        let greeted = std::cell::Cell::new(0);
        let result = serve(
            &mut command,
            Path::new("/unused"),
            &|| greeted.set(greeted.get() + 1),
            std::future::pending(),
            |mut input| async move {
                tokio::time::timeout(
                    Duration::from_secs(120),
                    input.write_all(&vec![0; 2 * 1024 * 1024]),
                )
                .await??;
                std::future::pending().await
            },
        )
        .await;
        let pid = std::fs::read_to_string(dir.path().join("pid")).unwrap();
        assert!(!Path::new("/proc").join(pid.trim()).exists(), "{script}");
        assert_eq!(result, expected, "{script}");
        assert_eq!(greeted.get(), said as i32, "{script}");
    }
    let mut command = Command::new("/missing/loader");
    let result = serve(
        &mut command,
        Path::new("/unused"),
        &|| {},
        std::future::pending(),
        |_| async { Ok(()) },
    )
    .await;
    assert_eq!(result, (Cause::Spawn, 0));
}

#[test]
fn a_waiting_wineserver_in_the_tree_closes_the_attach() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let proc = temp.path();
    let process = |pid: u32, ppid: u32, cmdline: &[u8]| -> Result<()> {
        let dir = proc.join(pid.to_string());
        std::fs::create_dir(&dir)?;
        std::fs::write(dir.join("stat"), format!("{pid} (x y) S {ppid} 0"))?;
        std::fs::write(dir.join("cmdline"), cmdline)?;
        Ok(())
    };
    let mut parents = Default::default();
    process(1, 0, b"init\0")?;
    process(10, 1, b"python3\0proton\0waitforexitandrun\0")?;
    process(11, 10, b"/files/bin/wineserver\0")?;
    process(12, 10, b"python3\0proton\0waitforexitandrun\0")?;
    assert!(!closing(&mut parents, proc, 10));
    // A known process that execs it, as Proton does after its fork.
    std::fs::write(proc.join("12/cmdline"), b"/files/bin/wineserver\0-w\0")?;
    assert!(closing(&mut parents, proc, 10));
    process(20, 1, b"wineserver\0-w\0")?;
    assert!(!closing(&mut parents, proc, 11));
    Ok(())
}

#[test]
fn non_utf8_executable_and_long_socket_are_never_rewritten_lossily() {
    let mut game: mss_session::Game =
        serde_json::from_value(json!({"id":"g","name":"g","executable":"wine","args":[],"env":{}}))
            .unwrap();
    let original = Path::new(OsStr::from_bytes(b"/bad-\xff/wine"));
    game.executable = original.to_owned();
    wrap(&mut game, None, "myguardian");
    assert_eq!(game.executable, original);
    assert!(game.env.is_empty() && game.args.is_empty());
    game.executable = "wine".into();
    wrap(&mut game, Some(Path::new(&"a".repeat(97))), "myguardian");
    assert!(!game.env.contains_key(SOCKET));
}

#[tokio::test]
async fn closing_attach_reaps_a_hung_loader() {
    let dir = tempfile::tempdir().unwrap();
    let pid = dir.path().join("pid");
    let mut cmd = Command::new("/bin/sh");
    cmd.env_clear().args(["-c",r#"echo $$ > pid; echo '{"version":2,"type":"hello","helper":"mynav"}'; exec /bin/sleep 60"#]).current_dir(dir.path());
    let stop = tokio::sync::Notify::new();
    let greet = || stop.notify_one();
    let result = tokio::time::timeout(
        Duration::from_secs(5),
        serve(&mut cmd, Path::new(""), &greet, stop.notified(), |_input| {
            std::future::pending()
        }),
    )
    .await
    .unwrap();
    assert_eq!(result, (Cause::Ended, 0));
    assert!(
        !Path::new("/proc")
            .join(std::fs::read_to_string(pid).unwrap().trim())
            .exists()
    );
}

#[tokio::test(start_paused = true)]
async fn hello_expires_at_sixty_seconds_despite_open_stdio() {
    let (_writer, reader) = tokio::io::duplex(64);
    let start = tokio::time::Instant::now();
    let err = highlight::read(reader, Path::new(""), &|| panic!("unexpected hello"))
        .await
        .unwrap_err();
    assert!(err.is::<tokio::time::error::Elapsed>());
    assert_eq!(start.elapsed(), Duration::from_secs(60));
}

#[tokio::test]
async fn prepare_requires_windows_and_both_programs() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for (windows, guardian, helper) in [
        (true, false, true),
        (true, true, false),
        (false, true, true),
        (true, true, true),
    ] {
        for (name, present) in [("myguardian", guardian), ("mynav.exe", helper)] {
            if present {
                std::fs::write(root.join(name), b"").unwrap()
            } else {
                let _ = std::fs::remove_file(root.join(name));
            }
        }
        let exe = if windows {
            "/bin/proton"
        } else {
            "/bin/native"
        };
        let mut game: mss_session::Game = serde_json::from_value(
            json!({"id":"fixture","name":"Fixture","executable":exe,"args":["run"],"env":{}}),
        )
        .unwrap();
        let mut warnings = 0;
        let session = prepare_in(&mut game, false, Some(root), || warnings += 1);
        assert_eq!(warnings, usize::from(windows && !(guardian && helper)));
        if windows && guardian && helper {
            assert!(session.is_some());
            assert_eq!(game.executable, root.join("myguardian"));
            assert_eq!(game.env["PROTON_USE_XALIA"], "0");
            assert!(!game.env.contains_key(SOCKET));
        } else {
            assert!(session.is_none() && game.env.is_empty());
            assert_eq!(game.executable, Path::new(exe));
            assert_eq!(game.args, ["run"]);
        }
    }
}

#[tokio::test]
async fn noxalia_does_not_wrap_the_game() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["myguardian", "mynav.exe"] {
        std::fs::write(dir.path().join(name), b"").unwrap();
    }
    let mut game: mss_session::Game = serde_json::from_value(json!({
        "id":"fixture","name":"Fixture","executable":"/bin/proton",
        "args":["run","game.exe"],"env":{"STEAM_COMPAT_CONFIG":"noxalia"}
    }))
    .unwrap();
    assert!(prepare_in(&mut game, false, Some(dir.path()), || panic!()).is_none());
    assert_eq!(game.executable, Path::new("/bin/proton"));
    assert_eq!(game.env["PROTON_USE_XALIA"], "0");
}

#[test]
fn packaged_helper_prefers_direct_mount_then_host_mount() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let proc = temp.path();
    let helper = Path::new("/usr/lib/mygs/mynav.exe");
    for id in ["1", "2"] {
        let process = proc.join(id);
        std::fs::create_dir(&process)?;
        std::os::unix::fs::symlink("/bin/wine", process.join("exe"))?;
        std::fs::write(process.join("cmdline"), b"game.exe\0")?;
        std::fs::write(process.join("environ"), b"WINEPREFIX=/pfx\0")?;
    }
    let candidate = || candidate_in(proc, &[1, 2], helper, &[]).unwrap();
    let mut diagnostics = vec![];
    supervise(
        || (candidate().unwrap_err(), 0),
        |_| panic!("missing helper cannot be retried"),
        |cause, _| diagnostics.push(cause),
    );
    assert_eq!(diagnostics, [Cause::MissingHelper]);
    let process = proc.join("2");
    for path in [Path::new("/run/host/usr/lib/mygs/mynav.exe"), helper] {
        let file = process.join("root").join(path.strip_prefix("/")?);
        std::fs::create_dir_all(file.parent().unwrap())?;
        std::fs::write(file, b"")?;
        let command = candidate().unwrap();
        assert_eq!(command.as_std().get_args().next(), Some(path.as_os_str()));
    }
    Ok(())
}

#[test]
fn mynav_prefix_follows_links_in_both_views() -> Result<()> {
    use std::os::unix::fs::symlink;
    let temp = tempfile::tempdir()?;
    let dir = temp.path();
    std::fs::create_dir_all(dir.join("root/game/pfx"))?;
    symlink("root/game/pfx", dir.join("alias"))?;
    symlink("game", dir.join("root/library"))?;
    symlink("root/game", dir.join("cwd"))?;
    for path in ["/library/pfx", "/game/../game/pfx", "pfx"] {
        assert!(same_prefix(dir, &dir.join("alias"), Path::new(path)));
    }
    assert!(!same_prefix(dir, &dir.join("alias"), Path::new("/game")));
    Ok(())
}

#[test]
fn mynav_observes_link_hold_instead_of_short_lived_proton() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let host = temp.path().join("myhost");
    std::fs::write(&host, b"")?;
    let guardian = temp.path().join("myguardian");
    let mut game: mss_session::Game = serde_json::from_value(json!({
        "id":"fixture","name":"Fixture","executable":"/bin/proton",
        "args":["waitforexitandrun","steam2ea://launchgame/123"],"env":{}
    }))?;
    wrap(&mut game, None, guardian.to_str().unwrap());
    assert_eq!(game.executable, guardian);
    assert_eq!(
        game.args,
        [
            FLAG,
            host.to_str().unwrap(),
            "launch-hold",
            "--",
            "/bin/proton",
            "waitforexitandrun",
            "steam2ea://launchgame/123"
        ]
    );
    Ok(())
}

#[test]
fn post_hello_exits_share_the_failure_budget_and_back_off() {
    let mut calls = 0;
    let mut delays = vec![];
    let mut logs = vec![];
    supervise(
        || {
            calls += 1;
            (
                if calls == 2 {
                    Cause::Spawn
                } else {
                    Cause::Ended
                },
                0,
            )
        },
        |d| delays.push(d.as_secs()),
        |c, _| logs.push(c),
    );
    assert_eq!(calls, 5);
    assert_eq!(delays, [2, 4, 8, 16]);
    assert_eq!(
        logs,
        [
            Cause::Ended,
            Cause::Spawn,
            Cause::Ended,
            Cause::Ended,
            Cause::Ended,
            Cause::Exhausted
        ]
    );
}

#[tokio::test]
async fn write_timeout_after_loader_exit_stops_retries() {
    let mut command = Command::new("/bin/sh");
    command
        .env_clear()
        // The background sleep keeps stdout open, so only the write timeout can end the session.
        .args(["-c", "exec 3<&0; (cat <&3 >/dev/null) & sleep 5 & exit 0"]);
    let result = serve(
        &mut command,
        Path::new(""),
        &|| {},
        std::future::pending(),
        |stdin| async move {
            let timeout = tokio::time::timeout(Duration::ZERO, std::future::pending::<()>()).await;
            drop(stdin);
            timeout?;
            Ok(())
        },
    )
    .await;
    assert_eq!(result, (Cause::Stalled, 0));
    let mut logs = vec![];
    supervise(
        || result,
        |_| panic!("retry after timeout"),
        |cause, _| logs.push(cause),
    );
    assert_eq!(logs, [Cause::Stalled]);
}

#[test]
fn late_wine_search_slows_and_warns_once() {
    let mut warned = false;
    let mut messages = vec![];
    for (seconds, delay) in [
        (0, 100),
        (29, 100),
        (30, 1000),
        (59, 1000),
        (60, 1000),
        (120, 1000),
    ] {
        let actual = search_delay(Duration::from_secs(seconds), &mut warned, |cause, _| {
            messages.push(cause)
        });
        assert_eq!(actual, Duration::from_millis(delay));
        assert_eq!(messages.len(), usize::from(seconds >= 60));
    }
    assert_eq!(messages, [Cause::NoMatch]);
}

#[tokio::test]
async fn wine_setup_before_hello_leaves_all_five_attempts() {
    let mut setup = vec![];
    for closing in [true, false] {
        let mut cmd = Command::new(if closing { "/bin/sleep" } else { "/bin/true" });
        cmd.env_clear();
        if closing {
            cmd.arg("60");
        }
        setup.push(
            serve(
                &mut cmd,
                Path::new(""),
                &|| panic!("unexpected hello"),
                async {
                    if !closing {
                        std::future::pending::<()>().await
                    }
                },
                |_| std::future::pending(),
            )
            .await,
        );
    }
    let mut events = setup
        .into_iter()
        .cycle()
        .take(8)
        .chain(std::iter::repeat((Cause::Ended, 0)));
    let mut logs = vec![];
    supervise(
        || events.next().unwrap(),
        |_| {},
        |cause, _| logs.push(cause),
    );
    assert_eq!(
        logs,
        [
            Cause::Ended,
            Cause::Ended,
            Cause::Ended,
            Cause::Ended,
            Cause::Ended,
            Cause::Exhausted
        ]
    );
}

#[test]
fn a_helper_stopped_with_the_game_is_not_restarted() {
    let mut calls = 0;
    let mut logs = vec![];
    supervise(
        || {
            calls += 1;
            (Cause::Ended, 128 + libc::SIGTERM as u8)
        },
        |_| panic!("no restart after the game's stop"),
        |c, _| logs.push(c),
    );
    assert_eq!(calls, 1);
    assert!(logs.is_empty());
}

#[test]
fn a_helper_that_never_says_hello_is_not_restarted_forever() {
    let mut calls = 0;
    let mut logs = vec![];
    supervise(
        || {
            calls += 1;
            (Cause::Setup, 0)
        },
        |_| {},
        |c, _| logs.push(c),
    );
    assert_eq!(calls, SETUP_ATTEMPTS);
    assert_eq!(logs, [Cause::Setup]);
}
