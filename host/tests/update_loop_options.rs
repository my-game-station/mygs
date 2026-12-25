//! The update loop is always on with the daily timing; only the environment switch turns it off.
use mygs_host::host_daemon::{Options, extension_updates, extensions::InstallerConfig};
use std::time::Duration;

#[test]
fn the_update_loop_runs_daily_unless_switched_off() {
    let timing = InstallerConfig::default().checks;
    assert_eq!(
        (timing.first, timing.every, timing.retry),
        (
            Duration::from_secs(300),
            Duration::from_secs(86_400),
            Duration::from_secs(600)
        )
    );
    let dir = tempfile::tempdir().unwrap();
    // This test binary runs alone, so setting the environment here races with nothing.
    unsafe { std::env::set_var("XDG_RUNTIME_DIR", dir.path()) };
    let options = Options::from_env(Some(dir.path().join("profile"))).unwrap();
    assert_eq!(options.installer.checks, timing);
    assert!(extension_updates::loop_enabled());
    unsafe { std::env::set_var("MYGS_EXTENSION_UPDATE_CHECKS", "off") };
    assert!(!extension_updates::loop_enabled());
}
