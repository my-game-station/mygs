use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

fn url(s: &str) -> Url {
    Url::parse(s).unwrap()
}
#[test]
fn sign_in_windows_share_one_persistent_private_profile() {
    let home = tempfile::tempdir().unwrap();
    let path = profile_directory(home.path());
    assert_eq!(path, home.path().join("mygs-desktop/sign-in-browser"));
    assert_eq!(prepare_profile(&path).unwrap(), path);
    let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o700);
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    prepare_profile(&path).unwrap();
    let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o700);
    let link = home.path().join("linked");
    std::os::unix::fs::symlink(home.path().join("mygs-desktop"), &link).unwrap();
    assert!(prepare_profile(&link.join("sign-in-browser")).is_err());
}
const LOGIN_URL: &str = "https://www.epicgames.com/id/login?responseType=code";
/// A fixture of the `web_page` step Epic's store answers (its data, not code here).
fn page() -> Page {
    Page::from_step(&json!({
        "step": "web_page",
        "url": LOGIN_URL,
        "finish_prefix": "https://localhost/launcher/authorized",
        "navigation": {
            "allowed_origins": ["https://www.epicgames.com", "https://epicgames.com"],
            "public_https": true,
            "popup_domains": ["google.com", "apple.com", "live.com", "microsoftonline.com",
                "microsoft.com", "xbox.com", "sony.com", "playstation.com", "nintendo.com",
                "steamcommunity.com", "steampowered.com", "facebook.com", "epicgames.com"]
        }
    }))
    .unwrap()
}
const FINISH: &str = "https://localhost/launcher/authorized?code=synthetic%2Bcode";
fn authorizer(outcome: Outcome, calls: Arc<AtomicUsize>) -> Authorizer {
    Arc::new(move |finish| {
        assert_eq!(finish, FINISH);
        calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move { outcome })
    })
}
async fn terminal_status(manager: &Manager, id: &str) -> Snapshot {
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let value = manager.status(id).unwrap();
            if terminal(&value.state) {
                break value;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap()
}

/// The window hands the host only the page's exact finish address; the host reads the
/// result in its query (and refuses a missing, repeated or empty code).
#[test]
fn accepts_only_the_pages_finish_address() {
    let page = page();
    for good in [
        FINISH,
        "https://localhost:443/launcher/authorized?code=synthetic%2Bcode",
    ] {
        assert_eq!(finish_address(&page, &url(good)).as_deref(), Some(FINISH));
    }
    for bad in [
        "http://localhost/launcher/authorized?code=secret",
        "https://localhost:8443/launcher/authorized?code=secret",
        "https://127.0.0.1/launcher/authorized?code=secret",
        "https://localhost.evil.test/launcher/authorized?code=secret",
        "https://localhost/other?code=secret",
        "https://evil.test@localhost/launcher/authorized?code=secret",
        "https://localhost/launcher/authorized?code=secret#fragment",
        "https://localhost/launcher/authorized",
    ] {
        assert!(
            finish_address(&page, &url(bad)).is_none(),
            "invalid finish address accepted: {bad}"
        );
    }
}
#[test]
fn a_page_must_be_https_and_finish_without_a_query() {
    assert!(Page::from_step(&json!({"step": "qr"})).is_err());
    for (address, finish) in [
        (
            "http://www.epicgames.com/id/login",
            "https://localhost/done",
        ),
        (
            "https://user:pw@www.epicgames.com/",
            "https://localhost/done",
        ),
        ("https://127.0.0.1/login", "https://localhost/done"),
        (LOGIN_URL, "http://localhost/done"),
        (LOGIN_URL, "https://localhost/done?code=x"),
    ] {
        let step = json!({"step": "web_page", "url": address, "finish_prefix": finish,
                "navigation": {"allowed_origins": [], "public_https": true}});
        assert!(Page::from_step(&step).is_err(), "{address} {finish}");
    }
    // Without public HTTPS, only the page's own origins.
    let own = Page::from_step(
        &json!({"step": "web_page", "url": "https://sign.example.test/a",
            "finish_prefix": "https://localhost/done",
            "navigation": {"allowed_origins": ["https://sign.example.test"]}}),
    )
    .unwrap();
    assert!(allowed_navigation(
        &own,
        &url("https://sign.example.test/b")
    ));
    assert!(!allowed_navigation(
        &own,
        &url("https://accounts.google.com/")
    ));
    assert!(!provider_popup_allowed(
        &own,
        &url("https://accounts.google.com/")
    ));
}
#[test]
fn sso_navigation_is_flexible_but_the_credential_bridge_is_the_pages_own() {
    let page = page();
    let allowed_navigation = |url: &Url| allowed_navigation(&page, url);
    let is_epic_origin = |url: &Url| is_own_origin(&page, url);
    let is_json_return = |url: &Url| is_json_return(&page, url);
    assert!(allowed_navigation(&url(LOGIN_URL)));
    assert!(allowed_navigation(&url(
        "https://accounts.google.com/signin"
    )));
    assert!(allowed_navigation(&url(
        "https://newassets.hcaptcha.com/captcha"
    )));
    assert!(allowed_navigation(&url(
        "https://challenges.cloudflare.com/"
    )));
    for provider in [
        "https://accounts.youtube.com/accounts/SetSID",
        "https://login.disney.com/",
        "https://identity.lego.com/",
        "https://auth.example.org/continue",
    ] {
        assert!(allowed_navigation(&url(provider)));
        assert!(!is_epic_origin(&url(provider)));
    }
    for bad in [
        "http://www.epicgames.com/",
        "https://www.epicgames.com:444/",
        "file:///etc/passwd",
        "tauri://localhost",
        "javascript:alert(1)",
        "https://localhost/other",
        "https://127.0.0.1/",
        "https://[::1]/",
        "https://host.local/",
        "https://www.epicgames.com@attacker.test/",
    ] {
        assert!(
            !allowed_navigation(&url(bad)),
            "untrusted navigation accepted"
        );
    }
    assert!(is_json_return(&url(
        "https://www.epicgames.com/id/api/redirect?clientId=public"
    )));
    for bad in [
        "https://www.epicgames.com/id/login",
        "https://epicgames.com.evil.test/id/api/redirect",
        "https://www.epicgames.com/id/api/redirect/extra",
        "http://www.epicgames.com/id/api/redirect",
    ] {
        assert!(!is_json_return(&url(bad)));
    }
    assert!(!JSON_RETURN_SCRIPT.contains("__TAURI"));
    assert!(!JSON_RETURN_SCRIPT.contains("cookie"));
    let script = return_script(JSON_RETURN_SCRIPT, &page);
    assert!(script.contains("\"https://localhost/launcher/authorized\" + '?code='"));
    assert!(!script.contains("FINISH"));
    assert!(is_epic_origin(&url(
        "https://www.epicgames.com/id/externalAuth"
    )));
    assert!(!is_epic_origin(&url(
        "https://epicgames.com.evil.test/id/externalAuth"
    )));
}
#[test]
fn provider_popups_open_only_for_provider_hosts() {
    let page = page();
    let provider_popup_allowed = |url: &Url| provider_popup_allowed(&page, url);
    for good in [
        "https://accounts.google.com/o/oauth2/v2/auth?client_id=x",
        "https://appleid.apple.com/auth/authorize",
        "https://login.live.com/oauth20_authorize.srf",
        "https://login.microsoftonline.com/common/oauth2/v2.0/authorize",
        "https://www.xbox.com/",
        "https://my.account.sony.com/sonyacct/signin",
        "https://www.playstation.com/",
        "https://accounts.nintendo.com/connect/1.0.0/authorize",
        "https://steamcommunity.com/openid/login",
        "https://store.steampowered.com/login",
        "https://www.facebook.com/v2.0/dialog/oauth",
        "https://www.epicgames.com/id/externalAuth",
        "about:blank",
    ] {
        assert!(provider_popup_allowed(&url(good)), "{good}");
    }
    for bad in [
        "https://evil.test/",
        "https://google.com.evil.test/",
        "https://notgoogle.com/",
        "https://accounts.google.com@evil.test/",
        "https://accounts.google.com:8443/",
        "http://accounts.google.com/",
        "https://user:pw@accounts.google.com/",
        "https://127.0.0.1/",
        "https://localhost/other",
        "about:srcdoc",
        "file:///etc/passwd",
        "javascript:alert(1)",
    ] {
        assert!(!provider_popup_allowed(&url(bad)), "{bad}");
    }
}
#[test]
fn primary_window_uses_the_epic_launcher_user_agent() {
    // The agent the Tauri window sent while Epic's Cloudflare check passed.
    assert_eq!(
        window_user_agent(false),
        "Mozilla/5.0 (Windows NT 10.0; Win64; x64) EpicGamesLauncher"
    );
}

#[test]
fn provider_popups_use_the_linux_chrome_user_agent() {
    let popup = window_user_agent(true);
    assert!(popup.contains("Chrome/") && popup.contains("X11; Linux x86_64"));
    for embedded in ["Launcher", "Version/", "wv", "WebKitGTK", "Tauri"] {
        assert!(!popup.contains(embedded), "{embedded}");
    }
    assert!(!popup.contains("Windows"));
}

#[test]
fn return_url_is_intercepted_after_a_provider_round_trip() {
    let page = page();
    let navigation = |url: &Url, id: &str| navigation(&page, url, id);
    let path = [
        "https://www.epicgames.com/id/login?responseType=code",
        "https://accounts.google.com/o/oauth2/v2/auth",
        "https://accounts.youtube.com/accounts/SetSID",
        "https://www.epicgames.com/id/api/external/google/login",
    ];
    for step in path {
        assert!(matches!(navigation(&url(step), "abc"), Navigation::Allow));
    }
    assert!(matches!(
        navigation(
            &url("https://localhost/launcher/authorized?code=synthetic%2Bcode"),
            "abc"
        ),
        Navigation::Return(Some(finish)) if finish == FINISH
    ));
    assert!(matches!(
        navigation(&url("https://localhost/launcher/authorized"), "abc"),
        Navigation::Return(None)
    ));
    assert!(matches!(
        navigation(&url("mygs-sign-in-cancel://abc"), "abc"),
        Navigation::Cancel
    ));
    assert!(matches!(
        navigation(&url("https://127.0.0.1/"), "abc"),
        Navigation::Block
    ));
}
#[test]
fn escape_cancel_is_bound_to_the_exact_session() {
    assert!(is_cancel_url(
        &url("mygs-sign-in-cancel://abc123"),
        "abc123"
    ));
    for bad in [
        "mygs-sign-in-cancel://other",
        "mygs-sign-in-cancel://abc123/path",
        "mygs-sign-in-cancel://abc123?code=anything",
        "https://abc123/",
    ] {
        assert!(!is_cancel_url(&url(bad), "abc123"));
    }
}
#[test]
fn provider_windows_are_bounded_and_cannot_open_after_close() {
    let mut windows = WindowSet::default();
    for label in ["main", "provider1", "provider2", "provider3"] {
        assert!(windows.reserve(label));
    }
    assert!(!windows.reserve("provider4"));
    windows.labels.remove("provider1");
    assert!(windows.reserve("provider4"));
    windows.closing = true;
    windows.labels.clear();
    assert!(!windows.reserve("late"));
}
#[tokio::test]
async fn native_return_is_consumed_once_without_exposing_the_code() {
    let manager = Manager::new();
    let calls = Arc::new(AtomicUsize::new(0));
    let (snapshot, session) = manager
        .begin(
            "test".into(),
            authorizer(Outcome::Connected, calls.clone()),
            Duration::from_secs(10),
            None,
        )
        .unwrap();
    assert!(snapshot.url.is_empty());
    assert!(session.claim(FINISH.into()));
    assert!(!session.claim(FINISH.into()));
    let done = terminal_status(&manager, &snapshot.id).await;
    assert_eq!(done.state, "connected");
    assert!(!done.library_synced);
    assert!(!serde_json::to_string(&done).unwrap().contains("synthetic"));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    manager.cancel_active().await;
}
#[tokio::test]
async fn failed_exchange_does_not_claim_account_success() {
    let manager = Manager::new();
    let (snapshot, session) = manager
        .begin(
            "test".into(),
            authorizer(Outcome::Failed, Arc::new(AtomicUsize::new(0))),
            Duration::from_secs(10),
            None,
        )
        .unwrap();
    session.claim(FINISH.into());
    let done = terminal_status(&manager, &snapshot.id).await;
    assert_eq!(done.state, "failed");
    assert_eq!(done.error.unwrap(), Failure::Exchange.code());
    manager.cancel_active().await;
}
#[tokio::test]
async fn cancel_and_expiry_end_the_attempt_but_signout_remains_reusable() {
    let manager = Manager::new();
    let calls = Arc::new(AtomicUsize::new(0));
    let (snapshot, session) = manager
        .begin(
            "cancel".into(),
            authorizer(Outcome::Connected, calls.clone()),
            Duration::from_secs(10),
            None,
        )
        .unwrap();
    assert_eq!(
        manager.cancel(&snapshot.id).await.unwrap().state,
        "cancelled"
    );
    assert!(!session.claim(FINISH.into()));
    let (snapshot, _) = manager
        .begin(
            "expire".into(),
            authorizer(Outcome::Connected, calls.clone()),
            Duration::from_millis(10),
            None,
        )
        .unwrap();
    assert_eq!(
        terminal_status(&manager, &snapshot.id).await.state,
        "expired"
    );
    manager.cancel_active().await;
    let (next, _) = manager
        .begin(
            "next".into(),
            authorizer(Outcome::Connected, calls.clone()),
            Duration::from_secs(10),
            None,
        )
        .unwrap();
    assert_eq!(next.state, "waiting");
    manager.cancel_active().await;
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}
#[tokio::test]
async fn cancellation_drains_an_in_flight_exchange() {
    struct Dropped(Arc<AtomicUsize>);
    impl Drop for Dropped {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
    let manager = Manager::new();
    let dropped = Arc::new(AtomicUsize::new(0));
    let entered = Arc::new(Notify::new());
    let a = dropped.clone();
    let b = entered.clone();
    let handler: Authorizer = Arc::new(move |_| {
        let a = a.clone();
        let b = b.clone();
        Box::pin(async move {
            let _guard = Dropped(a);
            b.notify_one();
            std::future::pending().await
        })
    });
    let (snapshot, session) = manager
        .begin("drain".into(), handler, Duration::from_secs(10), None)
        .unwrap();
    session.claim(FINISH.into());
    entered.notified().await;
    manager.cancel(&snapshot.id).await.unwrap();
    assert_eq!(dropped.load(Ordering::SeqCst), 1);
}
#[tokio::test]
async fn shutdown_is_a_permanent_boundary() {
    let manager = Manager::new();
    let calls = Arc::new(AtomicUsize::new(0));
    let (snapshot, _) = manager
        .begin(
            "old".into(),
            authorizer(Outcome::Connected, calls.clone()),
            Duration::from_secs(10),
            None,
        )
        .unwrap();
    manager.shutdown();
    assert_eq!(manager.status(&snapshot.id).unwrap().state, "cancelled");
    assert!(
        manager
            .begin(
                "late".into(),
                authorizer(Outcome::Connected, calls),
                Duration::from_secs(10),
                None
            )
            .is_err()
    );
}

#[tokio::test]
async fn callbacks_only_run_scripts_on_own_finished_pages_and_claim_once() {
    let manager = Manager::new();
    let calls = Arc::new(AtomicUsize::new(0));
    let (snapshot, session) = manager
        .begin(
            "test".into(),
            authorizer(Outcome::Connected, calls.clone()),
            LOGIN_LIFETIME,
            None,
        )
        .unwrap();
    let page = page();
    let own = url(LOGIN_URL);
    let redirect = url("https://www.epicgames.com/id/api/redirect");
    assert!(
        session
            .initialization_script()
            .contains("mygs-sign-in-cancel://test")
    );
    assert!(session.page_load(&page, &own, true, false).is_none());
    assert!(session.page_load(&page, &redirect, false, true).is_none());
    assert!(
        session
            .page_load(
                &page,
                &url("https://other.test/id/api/redirect"),
                true,
                true
            )
            .is_none()
    );
    assert_eq!(
        session.page_load(&page, &redirect, true, false),
        Some(return_script(JSON_RETURN_SCRIPT, &page))
    );
    assert_eq!(
        session.page_load(&page, &own, true, true),
        Some(return_script(SSO_RETURN_SCRIPT, &page))
    );
    assert!(session.popup(&page, &url("about:blank")));
    assert!(!session.popup(&page, &url(FINISH)));
    assert!(!session.popup(&page, &url("about:blank")));
    assert!(!session.navigate(&page, &url(FINISH)));
    assert!(session.page_load(&page, &url(FINISH), true, true).is_none());
    assert_eq!(
        terminal_status(&manager, &snapshot.id).await.state,
        "connected"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    manager.cancel_active().await;
}

#[tokio::test]
async fn the_window_chooses_the_web_page_and_sends_the_finish_once_then_only_continue() {
    struct Fixture;
    impl View for Fixture {
        fn open(
            &self,
            session: Arc<Session>,
            page: Arc<Page>,
            title: String,
        ) -> futures_util::future::BoxFuture<'_, Result<()>> {
            Box::pin(async move {
                assert_eq!(title, "Fixture sign-in");
                assert!(!session.navigate(&page, &url(FINISH)));
                Ok(())
            })
        }
        fn close(&self) {}
    }
    let home = tempfile::tempdir().unwrap();
    let manager = Manager::new();
    let requests = Arc::new(AtomicUsize::new(0));
    let calls = requests.clone();
    let request: Requester = Arc::new(move |op, payload| {
        assert_eq!(op, "store.sign-in");
        let index = calls.fetch_add(1, Ordering::SeqCst);
        let (input, reply) = match index {
            0 => (
                json!({"input":"start"}),
                json!({"step":"choose","methods":["web_page","browser"]}),
            ),
            1 => (
                json!({"input":"choose","method":"web_page"}),
                json!({"step":"web_page","url":LOGIN_URL,"finish_prefix":page().finish.as_str(),"navigation":{"public_https":true}}),
            ),
            2 => (
                json!({"input":"web_page","finish_url":FINISH}),
                json!({"step":"waiting"}),
            ),
            3 => (
                json!({"input":"continue"}),
                json!({"step":"done","account":{"state":"connected"}}),
            ),
            _ => panic!("unexpected request"),
        };
        assert_eq!(payload, json!({"store":"fixture","input":input}));
        Box::pin(async move { Ok(reply) })
    });
    let snapshot = manager
        .start(
            request,
            |_, _| Arc::new(Fixture),
            home.path(),
            "fixture".into(),
            "Fixture".into(),
            "web_page",
        )
        .await
        .unwrap();
    assert_eq!(
        terminal_status(&manager, &snapshot.id).await.state,
        "connected"
    );
    assert_eq!(requests.load(Ordering::SeqCst), 4);
    manager.cancel_active().await;
}

#[test]
fn absolute_dns_names_cannot_bypass_local_exclusions() {
    for host in [
        "localhost.",
        "a.localhost.",
        "printer.local.",
        "host.internal.",
        "printer.",
        "127.0.0.1.",
        "[::ffff:127.0.0.1]",
    ] {
        assert!(!allowed_navigation(
            &page(),
            &url(&format!("https://{host}/"))
        ));
    }
    assert!(allowed_navigation(&page(), &url("https://provider.test./")));
}

#[tokio::test]
async fn browser_failures_survive_start_and_stop_the_session() {
    struct Broken(Failure);
    impl View for Broken {
        fn open(
            &self,
            session: Arc<Session>,
            _: Arc<Page>,
            _: String,
        ) -> futures_util::future::BoxFuture<'_, Result<()>> {
            Box::pin(async move {
                if self.0 == Failure::Terminated {
                    session.web_process_terminated();
                    Ok(())
                } else {
                    Err(anyhow::anyhow!("private diagnostic").context(self.0))
                }
            })
        }
        fn close(&self) {}
    }
    let home = tempfile::tempdir().unwrap();
    for failure in [Failure::Window, Failure::WebKit, Failure::Terminated] {
        let manager = Manager::new();
        let request: Requester = Arc::new(|_, _| {
            Box::pin(async {
                Ok(
                    json!({"step":"web_page","url":LOGIN_URL,"finish_prefix":page().finish.as_str(),"navigation":{"public_https":true}}),
                )
            })
        });
        let error = manager
            .start(
                request,
                |_, _| Arc::new(Broken(failure)),
                home.path(),
                "fixture".into(),
                String::new(),
                "web_page",
            )
            .await
            .err()
            .unwrap();
        assert_eq!(Failure::from_error(&error), failure);
        assert!(!format!("{error:#}").contains("private"));
        let inner = manager.inner.lock().unwrap();
        assert!(inner.running.is_none());
        assert_eq!(
            inner.history.back().unwrap().error.as_deref(),
            Some(failure.code())
        );
    }
}

#[tokio::test]
async fn primary_close_immediately_blocks_late_provider_windows() {
    let manager = Manager::new();
    let (snapshot, session) = manager
        .begin(
            "owner".into(),
            authorizer(Outcome::Connected, Arc::default()),
            LOGIN_LIFETIME,
            None,
        )
        .unwrap();
    assert!(session.popup(&page(), &url("about:blank")));
    session.cancel();
    assert!(!session.popup(&page(), &url("about:blank")));
    assert_eq!(manager.status(&snapshot.id).unwrap().state, "cancelled");
    manager.cancel_active().await;
}
