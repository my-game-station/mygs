//! A child that inherits `MYGS_TEST_HOME_PIN` is pinned from its first question, even
//! when `pinned()` comes before any `get()`.
const CHILD: &str = "MYGS_TEST_INHERITED_PIN_CHILD";

#[test]
fn an_inherited_pin_holds_before_the_first_get() {
    if std::env::var_os(CHILD).is_some() {
        assert!(mygs_library::home::pinned());
        let base = std::path::PathBuf::from(std::env::var_os(CHILD).unwrap());
        let home = mygs_library::home::get();
        assert_eq!(home.home.as_deref(), Some(base.join("home").as_path()));
        assert_eq!(
            home.config.as_deref(),
            Some(base.join("home/.config").as_path())
        );
        // A parent's directory outside the pin never holds.
        assert_eq!(
            home.data.as_deref(),
            Some(base.join("home/.local/share").as_path())
        );
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "an_inherited_pin_holds_before_the_first_get"])
        .env(CHILD, base.path())
        .env(mygs_library::home::PIN_VARIABLE, base.path())
        .env("HOME", base.path().join("home"))
        .env_remove("XDG_CONFIG_HOME")
        .env("XDG_DATA_HOME", "/elsewhere/data")
        .status()
        .unwrap();
    assert!(status.success());
}
