//! Windowless role. Keep the host and notifications working without iced.
use crate::{
    i18n,
    tray::{Tray, TrayEvent},
};
use ksni::TrayMethods;
use mygs_bridge::{
    bridge,
    cli::{Cli, Command, Role},
    exit_log, host_service,
    single_instance::{self, Primary},
    tray_service,
};
use mygs_library::log::line;
use std::{sync::atomic::AtomicBool, time::Duration};
use tokio::sync::mpsc::{self, UnboundedReceiver};

static EXITING: AtomicBool = AtomicBool::new(false);

fn running(role: Role) -> bool {
    single_instance::current_lock(role).is_some_and(|path| single_instance::lock_held(&path))
}

pub fn visible() -> bool {
    mygs_bridge::tray_state::registered() && running(Role::Tray)
}

pub fn request_exit() {
    if running(Role::Tray)
        && let Err(error) = mygs_bridge::app::own_exe()
            .and_then(|exe| mygs_bridge::app::spawn_detached(&exe, &["--tray", "--quit"]))
    {
        line("native", &format!("tray exit failed: {error}"));
    }
}

pub fn run(cli: Cli, _primary: Primary, rx: UnboundedReceiver<Command>) -> ! {
    match tokio::runtime::Runtime::new()
        .map_err(anyhow::Error::from)
        .and_then(|runtime| {
            let result = runtime.block_on(serve(cli, rx));
            runtime.shutdown_timeout(Duration::from_secs(1));
            result
        }) {
        Ok(()) => {
            exit_log::set("exit-mygs");
            exit_log::exited(Role::Tray);
            std::process::exit(0)
        }
        Err(error) => {
            line("tray", &format!("tray failed: {error:#}"));
            std::process::exit(1)
        }
    }
}

async fn serve(cli: Cli, rx: UnboundedReceiver<Command>) -> anyhow::Result<()> {
    use tokio::signal::unix::{SignalKind, signal};
    let mut logout = signal(SignalKind::terminate())?;

    // Shortcut: the tray follows a language change on its next start.
    let language = i18n::saved();
    i18n::open(language);
    let (sender, clicks) = mpsc::channel(8);
    let changed = std::sync::Arc::new(tokio::sync::Notify::new());
    let tray = Tray {
        registration: crate::tray::Registration::new(changed.clone()),
        instance: mygs_bridge::instance()?,
        sender,
        language,
        status: None,
    };
    let mut registration = tokio::task::JoinSet::new();
    let icon = async {
        let handle = tray
            .assume_sni_available(true)
            .spawn()
            .await
            .inspect_err(|e| line("tray", &format!("tray unavailable: {e}")))
            .ok()?;
        let icon = handle.clone();
        registration.spawn(async move {
            while icon
                .update(|tray| {
                    tray.registration
                        .completed(mygs_bridge::tray_state::publish)
                })
                .await
                .is_some()
            {
                changed.notified().await;
            }
        });
        Some(handle)
    };
    let guard = tray_loop(
        cli.from_app,
        cli.overlay,
        clicks,
        rx,
        async move {
            logout.recv().await;
        },
        icon,
        async {
            if let Err(error) = host_service::ensure_running().await {
                line("tray", &format!("host start failed: {error:#}"));
            }
        },
        |icon| async move {
            let status = tray_service::tick(&EXITING).await;
            if let Some(icon) = icon {
                icon.update(|tray| tray.status = status).await;
            }
        },
        hosting,
        async || {
            tray_service::shutdown(&EXITING)
                .await?
                .ok_or_else(|| anyhow::anyhow!("already exiting"))
        },
        async |icon| icon.shutdown().await,
        |error| tell(language, error),
    )
    .await?;
    // Hold admission through runtime teardown. Process exit closes the descriptor.
    std::mem::forget(guard);
    Ok(())
}

async fn hosting(on: bool) {
    let kind = if on {
        "hosting.enable"
    } else {
        "hosting.disable"
    };
    if let Err(e) = bridge::control(serde_json::json!({}), kind).await {
        line("tray", &format!("{kind} failed: {e:#}"));
    }
}

/// Why Exit MyGS was refused. An app that stays open asks its own question instead.
fn refusal(language: i18n::Language, error: &anyhow::Error) -> Option<String> {
    let failure = error.downcast_ref::<mygs_bridge::lifecycle::Failure>()?;
    crate::app::exit_policy::refusal(language, Some(failure.code()))
}

fn tell(language: i18n::Language, error: &anyhow::Error) {
    use mygs_bridge::desktop_notifications::{notification_icon, show_notification};
    let Some(words) = refusal(language, error) else {
        return;
    };
    tokio::task::spawn_blocking(move || {
        let note = serde_json::json!({ "title": words });
        if let Err(error) = show_notification(&notification_icon(), &note) {
            line("tray", &format!("exit refusal not shown: {error}"));
        }
    });
}

const WORK_LIMIT: Duration = Duration::from_secs(30);
async fn bounded(work: impl Future<Output = ()>) {
    if tokio::time::timeout(WORK_LIMIT, work).await.is_err() {
        line("tray", "background operation timed out");
    }
}

#[allow(clippy::too_many_arguments)]
async fn tray_loop<
    G,
    I: Clone,
    P: Future<Output = ()> + Send + 'static,
    H: Future<Output = ()> + Send + 'static,
>(
    from_app: bool,
    initial_overlay: bool,
    mut clicks: mpsc::Receiver<TrayEvent>,
    mut rx: UnboundedReceiver<Command>,
    logout: impl Future<Output = ()>,
    init: impl Future<Output = Option<I>>,
    start: impl Future<Output = ()> + Send + 'static,
    mut poll: impl FnMut(Option<I>) -> P,
    mut host: impl FnMut(bool) -> H,
    mut exit: impl AsyncFnMut() -> anyhow::Result<G>,
    shutdown: impl AsyncFnOnce(I),
    refused: impl Fn(&anyhow::Error),
) -> anyhow::Result<G> {
    let mut overlay = crate::overlay::Owner::default();
    if initial_overlay {
        overlay.toggle().await;
    }
    let mut startup = tokio::task::JoinSet::new();
    if !from_app {
        startup.spawn(bounded(start));
    } else {
        drop(start);
    }
    let mut actions = tokio::task::JoinSet::new();
    let mut polls = tokio::task::JoinSet::new();
    let mut cadence = tokio::time::interval(Duration::from_secs(5));
    cadence.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let init = tokio::time::timeout(WORK_LIMIT, init);
    tokio::pin!(logout, init);
    let mut initialized = false;
    let mut icon = None;
    let mut logged_out = false;
    loop {
        let event = tokio::select! {
            biased;
            _ = &mut logout, if !logged_out => {
                logged_out = true;
                TrayEvent::Quit
            }
            () = overlay.reap() => continue,
            Some(command) = rx.recv() => match command {
                Command::Overlay => { overlay.toggle().await; continue; }
                Command::Raise => TrayEvent::Show,
                Command::Quit => TrayEvent::Quit,
                Command::Notification(_) | Command::Play(_) => continue,
            },
            Some(event) = clicks.recv() => event,
            result = &mut init, if !initialized => {
                initialized = true;
                icon = result.inspect_err(|e| line("tray", &format!("icon startup: {e}")))
                    .ok().flatten();
                continue;
            }
            Some(done) = startup.join_next() => { done?; continue; }
            Some(done) = actions.join_next() => { done?; continue; }
            Some(done) = polls.join_next() => { done?; continue; }
            _ = cadence.tick() => {
                if polls.is_empty() {
                    polls.spawn(bounded(poll(icon.clone())));
                }
                continue;
            }
        };
        match event {
            TrayEvent::Quit => {
                startup.abort_all();
                actions.abort_all();
                polls.abort_all();
                // Drain cancelled tasks before the host stop, without an unbounded join.
                let _ = tokio::time::timeout(Duration::from_secs(1), async {
                    tokio::join!(startup.shutdown(), actions.shutdown(), polls.shutdown());
                })
                .await;
                match exit().await {
                    Ok(guard) => {
                        overlay.close().await;
                        if let Some(icon) = icon
                            && tokio::time::timeout(Duration::from_secs(1), shutdown(icon))
                                .await
                                .is_err()
                        {
                            line("tray", "icon shutdown timed out");
                        }
                        return Ok(guard);
                    }
                    Err(e) => {
                        line("tray", &format!("Exit MyGS failed: {e:#}"));
                        // Nobody is there to read it when the session ends.
                        if !logged_out {
                            refused(&e);
                        }
                    }
                }
            }
            TrayEvent::Show => {
                if let Err(error) = tray_service::open_app() {
                    line("tray", &format!("Open failed: {error}"));
                }
            }
            TrayEvent::Hosting(on) => {
                if actions.is_empty() {
                    actions.spawn(bounded(host(on)));
                }
            }
        }
    }
}

#[tokio::test(start_paused = true)]
async fn quit_and_sigterm_pass_blocked_work_and_bound_icon_shutdown() {
    use std::future::pending;
    for from_app in [true, false] {
        for signal in [true, false] {
            for initialized in [true, false] {
                let (click, clicks) = mpsc::channel(1);
                let (tx, rx) = mpsc::unbounded_channel();
                let (term, logout) = tokio::sync::oneshot::channel();
                let (started, mut events) = mpsc::unbounded_channel();
                let live = std::sync::Arc::new(());
                let block = |name| {
                    let sender = started.clone();
                    let held = live.clone();
                    async move {
                        sender.send(name).unwrap();
                        pending::<()>().await;
                        drop(held);
                    }
                };
                let mut exits = 0;
                let mut shutdown = false;
                let before = tokio::time::Instant::now();
                let run = tray_loop(
                    from_app,
                    false,
                    clicks,
                    rx,
                    async {
                        logout.await.unwrap();
                    },
                    async {
                        started.send("icon").unwrap();
                        if !initialized {
                            pending::<()>().await;
                        }
                        Some(())
                    },
                    block("start"),
                    |_| block("poll"),
                    |on| {
                        assert!(on);
                        block("hosting")
                    },
                    async || {
                        assert_eq!(
                            std::sync::Arc::strong_count(&live),
                            1,
                            "background work survived cancellation"
                        );
                        exits += 1;
                        Ok(())
                    },
                    async |_| {
                        shutdown = true;
                        pending::<()>().await;
                    },
                    |_| unreachable!(),
                );
                let send = async {
                    click.send(TrayEvent::Hosting(true)).await.unwrap();
                    let mut expected = vec!["icon", "hosting", "poll"];
                    if !from_app {
                        expected.push("start");
                    }
                    while !expected.is_empty() {
                        let event = events.recv().await.unwrap();
                        expected.remove(expected.iter().position(|e| *e == event).unwrap());
                    }
                    if signal {
                        term.send(()).unwrap();
                    } else {
                        tx.send(Command::Quit).unwrap();
                    }
                    pending::<()>().await;
                };
                tokio::select! {
                    result=run=>result.unwrap(),
                    _=send=>unreachable!(),
                    _=tokio::time::sleep(Duration::from_secs(3))=>panic!("quit blocked"),
                }
                assert_eq!(exits, 1);
                assert_eq!(shutdown, initialized);
                assert!(before.elapsed() <= Duration::from_secs(2));
            }
        }
    }
}

#[tokio::test(start_paused = true)]
async fn a_refused_exit_is_told_unless_the_session_ends() {
    use std::future::pending;
    for signal in [true, false] {
        let (_click, clicks) = mpsc::channel(1);
        let (tx, rx) = mpsc::unbounded_channel();
        let logout = async move {
            if !signal {
                pending::<()>().await;
            }
        };
        if !signal {
            tx.send(Command::Quit).unwrap();
        }
        let told = std::cell::Cell::new(0);
        let run = tray_loop(
            true,
            false,
            clicks,
            rx,
            logout,
            pending::<Option<()>>(),
            pending(),
            |_| pending(),
            |_| pending(),
            async || Err::<(), _>(mygs_bridge::lifecycle::Failure::ManagementActive.into()),
            async |_| {},
            |_| told.set(told.get() + 1),
        );
        let stays = tokio::time::timeout(Duration::from_secs(3), run).await;
        assert!(stays.is_err(), "the tray stays");
        assert_eq!(told.get(), usize::from(!signal));
    }
}

#[test]
fn only_a_busy_or_running_host_is_told_as_the_reason() {
    use i18n::Language::En;
    use mygs_bridge::lifecycle::Failure;
    let words = |failure: Failure| refusal(En, &failure.into());
    let busy = words(Failure::ManagementActive);
    assert_eq!(busy.as_deref(), Some("Wait for host operations to finish"));
    let runs = words(Failure::HostShutdown);
    assert_eq!(runs.as_deref(), Some("Could not stop the host"));
    // The open app asks about unsaved settings or the cloud itself.
    assert_eq!(words(Failure::Unconfirmed), None);
    assert_eq!(refusal(En, &anyhow::anyhow!("already exiting")), None);
}

// Run the real Open action with a private wrapper in a child test harness.
// The parent never changes the environment used by concurrent tests.
#[tokio::test]
async fn forwarded_raise_launches_the_open_wrapper() {
    use std::future::pending;
    use std::os::unix::fs::PermissionsExt;
    let Some(marker) = std::env::var_os("MYGS_TEST_OPEN_MARKER") else {
        let dir = tempfile::tempdir().unwrap();
        let wrapper = dir.path().join("wrapper");
        let marker = dir.path().join("opened");
        std::fs::write(
            &wrapper,
            r##"#!/bin/sh
test "$#" = 0 && test "$MYGS_MANAGED_STDERR" = 1 && echo opened > "$MYGS_TEST_OPEN_MARKER"
"##,
        )
        .unwrap();
        std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o700)).unwrap();
        let result = tokio::process::Command::new(std::env::current_exe().unwrap())
            .arg("forwarded_raise_launches_the_open_wrapper")
            .env("MYGS_LAUNCHER_WRAPPER", &wrapper)
            .env("MYGS_TEST_OPEN_MARKER", &marker)
            .kill_on_drop(true)
            .output()
            .await
            .unwrap();
        assert!(result.status.success());
        assert_eq!(std::fs::read_to_string(marker).unwrap(), "opened\n");
        return;
    };
    assert_eq!(
        mygs_bridge::app::launcher_exec().unwrap(),
        std::path::PathBuf::from(std::env::var_os("MYGS_LAUNCHER_WRAPPER").unwrap())
    );
    let (_click, clicks) = mpsc::channel(1);
    let (tx, rx) = mpsc::unbounded_channel();
    tx.send(Command::Raise).unwrap();
    let run = tray_loop(
        true,
        false,
        clicks,
        rx,
        pending(),
        pending::<Option<()>>(),
        pending(),
        |_| pending(),
        |_| pending(),
        async || Ok(()),
        async |_| {},
        |_| unreachable!(),
    );
    let observe = async {
        while !std::path::Path::new(&marker).exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tx.send(Command::Quit).unwrap();
    };
    tokio::time::timeout(Duration::from_secs(5), async {
        let (result, ()) = tokio::join!(run, observe);
        result.unwrap();
    })
    .await
    .unwrap();
}
