//! A local HTML fixture in the production WebKit handlers. No host or network.
use super::*;
use crate::{ControlFlow, Event, EventLoopBuilder, Proxy};
use mygs_bridge::bridge::Requester;
use mygs_bridge::web_sign_in::Manager;
use serde_json::json;
use std::time::{Duration, Instant};
use tao::platform::{run_return::EventLoopExtRunReturn, unix::EventLoopBuilderExtUnix};
use webkit2gtk::{SettingsExt, WebViewExt as WebKitViewExt};
use wry::WebViewExtUnix;

// Tao can acquire GTK's main context only once per process. Serialising
// the fixtures would still leave the second event loop in the same process.
fn isolated(test: impl Fn(), fixture: impl FnOnce()) {
    const CHILD: &str = "MYGS_SIGN_IN_FIXTURE_CHILD";
    const DONE: &str = "sign-in fixture completed";
    let (_, name) = std::any::type_name_of_val(&test).split_once("::").unwrap();
    if let Ok(child) = std::env::var(CHILD) {
        assert_eq!(child, name);
        fixture();
        println!("{DONE}");
        return;
    }
    let result = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--include-ignored", "--nocapture"])
        .env(CHILD, name)
        .stderr(std::process::Stdio::inherit())
        .output()
        .expect("start isolated test binary");
    assert!(
        result.status.success(),
        "{name} exited with {}",
        result.status
    );
    // An exact filter matching zero tests also exits successfully.
    assert!(
        String::from_utf8_lossy(&result.stdout).contains(DONE),
        "{name} did not run"
    );
}

#[test]
fn isolation_dispatches_only_the_requested_test_without_opening_a_window() {
    isolated(
        isolation_dispatches_only_the_requested_test_without_opening_a_window,
        || {},
    );
}

#[test]
fn every_view_shares_one_persistent_context_and_a_fixed_agent() {
    // The windows need a display; guard the Tauri parity rules in the source instead.
    let code = include_str!("browser.rs");
    assert_eq!(code.matches("WebContext::new(Some(profile))").count(), 1);
    assert_eq!(
        code.matches("new_with_web_context(&mut context)").count(),
        1
    );
    assert!(code.contains("Some(view) => builder.with_related_view(view)"));
    for forbidden in [
        "incognito",
        "new_ephemeral",
        "set_user_agent",
        "set_preferred_languages",
    ] {
        assert!(!code.contains(forbidden), "{forbidden}");
    }
}

#[test]
#[ignore = "desktop"]
fn related_popup_closes_and_finish_navigation_is_claimed() {
    isolated(
        related_popup_closes_and_finish_navigation_is_claimed,
        || run_fixture(false),
    );
}

#[test]
#[ignore = "desktop"]
fn owner_closes_primary_and_blocks_new_popups() {
    isolated(owner_closes_primary_and_blocks_new_popups, || {
        run_fixture(true)
    });
}

fn run_fixture(close_primary: bool) {
    let data = tempfile::tempdir().unwrap();
    let root = data.path().to_owned();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let mut events = EventLoopBuilder::<Command>::with_user_event()
        .with_any_thread(true)
        .build();
    let proxy = events.create_proxy();
    let manager = Manager::new();
    let task = manager.clone();
    let start = runtime.spawn(async move {
        let request: Requester = Arc::new(|op, payload| {
            assert_eq!(op, "store.sign-in");
            let step = match payload["input"]["input"].as_str().unwrap() {
                "start" => json!({
                    "step": "web_page",
                    "url": "https://fixture.test/",
                    "finish_prefix": "https://localhost/done",
                    "navigation": {"allowed_origins": ["https://fixture.test"]}
                }),
                "web_page" => {
                    assert_eq!(
                        payload["input"]["finish_url"],
                        "https://localhost/done?code=fixture"
                    );
                    json!({"step":"done","account":{"state":"connected"}})
                }
                _ => panic!("unexpected step"),
            };
            Box::pin(async move { Ok(step) })
        });
        task.start(
            request,
            move |_, profile| {
                Arc::new(Proxy {
                    events: proxy,
                    profile,
                })
            },
            &root,
            "fixture".into(),
            "Fixture".into(),
            "web_page",
        )
        .await
    });
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut browser = None;
    let mut closed = 0;
    let proxy = events.create_proxy();
    const HTML: &str = r#"<script>
        const child = window.open('about:blank');
        const second = window.open('about:blank');
        const third = window.open('about:blank');
        const rejected = window.open('about:blank');
        if (second && third && !rejected && child && child.opener === window && child.navigator.userAgent.includes('Chrome/')) {
            child.close();
        }
    </script>"#;
    events.run_return(|event, target, flow| {
        *flow = ControlFlow::WaitUntil(deadline);
        if Instant::now() >= deadline {
            *flow = ControlFlow::Exit;
            return;
        }
        match event {
            Event::UserEvent(Command::Open {
                session,
                page,
                profile,
                title,
                reply,
            }) => {
                let mut page = (*page).clone();
                page.url = Url::parse("about:blank").unwrap();
                let group = Browser::open(
                    target.clone(),
                    proxy.clone(),
                    session,
                    Arc::new(page),
                    profile,
                    title,
                )
                .unwrap();
                let main = group.windows.borrow()[&group.primary].web.webview();
                WebKitViewExt::settings(&main)
                    .unwrap()
                    .set_javascript_can_open_windows_automatically(true);
                WebKitViewExt::load_html(&main, HTML, None);
                browser = Some(group);
                reply.try_send(Ok(())).unwrap();
            }
            Event::UserEvent(Command::Close(id)) => {
                let group = browser.as_ref().unwrap();
                assert_ne!(id, group.primary);
                group.close(id);
                assert_eq!(group.windows.borrow().len(), 3);
                closed += 1;
                if closed == 1 {
                    // As in Tauri: popups run in the main window's process, context and cookie jar.
                    let windows = group.windows.borrow();
                    let shared = WebKitViewExt::context(&windows[&group.primary].web.webview());
                    assert!(shared.is_some());
                    assert!(
                        windows
                            .values()
                            .all(|w| WebKitViewExt::context(&w.web.webview()) == shared)
                    );
                    drop(windows);
                    group.windows.borrow()[&group.primary]
                        .web
                        .evaluate_script("window.open('about:blank').close()")
                        .unwrap();
                    return;
                }
                if close_primary {
                    group.close(group.primary);
                    assert!(group.admission.borrow().closing);
                    assert!(
                        !group
                            .session
                            .popup(&group.page, &Url::parse("about:blank").unwrap())
                    );
                    return;
                }
                group.windows.borrow()[&group.primary]
                    .web
                    .evaluate_script("location.replace('https://localhost/done?code=fixture')")
                    .unwrap();
            }
            Event::UserEvent(Command::CloseAll) => *flow = ControlFlow::Exit,
            _ => {}
        }
    });
    assert_eq!(closed, 2);
    assert_eq!(
        browser.unwrap().finish_decision.get(),
        (!close_primary).then_some(false)
    );
    let snapshot = runtime.block_on(start).unwrap().unwrap();
    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(2), async {
            while manager.status(&snapshot.id).unwrap().state == "exchanging" {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    });
    runtime.block_on(manager.cancel_active());
    assert_eq!(
        manager.status(&snapshot.id).unwrap().state,
        if close_primary {
            "cancelled"
        } else {
            "connected"
        }
    );
}
