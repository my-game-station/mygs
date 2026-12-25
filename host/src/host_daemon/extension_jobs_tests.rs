use super::release_orphaned_leases;
use crate::host_library::extension_environments::ensure;
use crate::operations::transfers::{Registry, SystemClock};
use mygs_downloads::{ExtensionJob, JobPhase};
use mygs_runners::{EnvironmentOperation, EnvironmentStore};
use std::sync::Arc;

/// A host killed while a compat job held its environment leaves the job's `Installer` lease on
/// disk; the next start gives it back (and leaves a game's lease alone).
#[tokio::test]
async fn a_restart_gives_back_an_interrupted_compat_jobs_lease() {
    let temp = tempfile::tempdir().unwrap();
    let store = EnvironmentStore::new(temp.path().join("config"), temp.path().join("data"));
    let keys = ["main".to_owned(), "other".to_owned()];
    ensure(&store, "teststore", "Test", &keys).unwrap();
    let jobs = temp.path().join("jobs");
    let open = || Registry::open(jobs.clone(), Default::default(), Arc::new(SystemClock)).unwrap();
    let submit = |registry: &Registry, item: &str, key: &str| {
        registry
            .submit_extension(
                "teststore",
                None,
                None,
                None,
                ExtensionJob {
                    item: item.into(),
                    label: "Setup".into(),
                    steps: vec!["Setting up".into()],
                    admission: Default::default(),
                    notify: Default::default(),
                    changes_software: true,
                    resumable: false,
                    cleanup: false,
                    game: None,
                },
                serde_json::json!({"plan": {"compat": {"environment": key}}}),
            )
            .unwrap()
    };
    let registry = open();
    let job = submit(&registry, "setup", "main");
    let other = submit(&registry, "other", "other");
    store
        .acquire(
            "ext-teststore-main",
            &job.id,
            EnvironmentOperation::Installer,
        )
        .unwrap();
    store
        .acquire("ext-teststore-other", "playing", EnvironmentOperation::Game)
        .unwrap();
    drop(registry);

    let registry = open();
    assert_eq!(registry.get(&job.id).unwrap().phase, JobPhase::Failed);
    assert_eq!(registry.get(&other.id).unwrap().phase, JobPhase::Failed);
    release_orphaned_leases(&registry, &store);
    assert!(store.record("ext-teststore-main").unwrap().lease.is_none());
    let game = store.record("ext-teststore-other").unwrap().lease.unwrap();
    assert_eq!(game.operation_id, "playing");
}

#[test]
fn compat_jobs_get_only_the_set_graphical_session_variables() {
    let env = super::session_env(|name| match name {
        "DISPLAY" => Some(":0".into()),
        "WAYLAND_DISPLAY" => Some("wayland-1".into()),
        _ => None,
    });
    assert_eq!(
        env,
        [
            ("DISPLAY".to_owned(), ":0".to_owned()),
            ("WAYLAND_DISPLAY".to_owned(), "wayland-1".to_owned())
        ]
    );
}
