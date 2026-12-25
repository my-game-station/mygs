//! A test process that pinned its home never finds, starts or addresses the
//! owner's Steam client, and never connects to a Steam session socket in the owner's own
//! directories, whatever root it is handed. One test: it changes the process environment.
use mygs_store_steam::{client, policy, session_coordinator};
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

#[test]
fn a_pinned_process_never_reaches_the_owners_steam() {
    let pin = tempfile::tempdir().unwrap();
    mygs_library::home::pin(pin.path()).unwrap();
    // A stand-in for the owner's config directory, which is what the environment names.
    let owner = tempfile::tempdir().unwrap();
    unsafe { std::env::set_var("XDG_CONFIG_HOME", owner.path()) };
    let root = owner.path().join("mygs/steam");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::write(root.join("core-session.key"), "a".repeat(64)).unwrap();
    std::fs::set_permissions(
        root.join("core-session.key"),
        std::fs::Permissions::from_mode(0o600),
    )
    .unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        // The owner's live session owner, listening.
        let listener = tokio::net::UnixListener::bind(root.join("core-session.sock")).unwrap();
        std::fs::set_permissions(
            root.join("core-session.sock"),
            std::fs::Permissions::from_mode(0o600),
        )
        .unwrap();
        let error = session_coordinator::status(&root).await.unwrap_err();
        assert!(
            format!("{error:#}").contains("owner's own state"),
            "{error:#}"
        );
        assert!(
            tokio::time::timeout(Duration::from_millis(300), listener.accept())
                .await
                .is_err(),
            "the pinned process connected to the owner's session socket"
        );
        // No Steam client is found, seen, started or handed a URL.
        assert!(policy::installed_command().is_none());
        assert!(!client::running());
        let started = client::ensure_running().await;
        assert!(started.is_err(), "a pinned process started a Steam client");
        assert!(client::hand_over("steam://open/main").is_err());
    });
}
