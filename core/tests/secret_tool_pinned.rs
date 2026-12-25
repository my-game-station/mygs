//! G3: once a test pinned the home, the keyring is closed: `secret_tool` refuses with
//! the typed unavailable error before it starts `secret-tool`.
use mygs_library::secret_tool::{self, Unavailable};

#[test]
fn a_pinned_home_never_reaches_the_secret_service() {
    let base = tempfile::tempdir().unwrap();
    mygs_library::home::pin(base.path()).unwrap();
    assert!(mygs_library::home::pinned());
    // Adapters and extension builds get the pinned home too.
    let home = mygs_extension::adapter::minimal_env()
        .find(|(name, _)| name == "HOME")
        .map(|(_, value)| value);
    assert_eq!(home.as_deref(), base.path().join("home").to_str());
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    for error in [
        runtime
            .block_on(secret_tool::run(vec!["search".into()], None))
            .unwrap_err(),
        runtime
            .block_on(secret_tool::store(
                "MyGS",
                vec!["app".into(), "mygs".into()],
                "x",
            ))
            .unwrap_err(),
    ] {
        assert!(error.is::<Unavailable>());
        // Only the pinned refusal says this; a started secret-tool fails differently.
        assert!(
            format!("{error:#}").contains("pinned test home"),
            "{error:#}"
        );
    }
}
