use mygs_downloads::{JobKey, JobStatus, RequestKind, Scheduler, Settings};

fn fixture() -> (tempfile::TempDir, std::sync::Arc<Scheduler>) {
    let dir = tempfile::tempdir().unwrap();
    let queue = Scheduler::for_root(dir.path().to_path_buf()).unwrap();
    (dir, queue)
}
fn key(id: &str) -> JobKey {
    JobKey::new(if id == "4" { "store-a" } else { "store-b" }, id)
}
fn state(queue: &Scheduler, id: &str) -> JobStatus {
    queue.subscribe(&key(id)).unwrap().borrow().state
}
fn user(queue: &Scheduler, id: &str) {
    queue.register(key(id), RequestKind::User).unwrap();
}

#[test]
fn fourth_user_waits_for_oldest_transport_to_stop_then_resumes_fifo() {
    let (_dir, queue) = fixture();
    for id in ["1", "2", "3", "4"] {
        user(&queue, id);
    }
    assert_eq!(state(&queue, "1"), JobStatus::Paused);
    assert_eq!(state(&queue, "4"), JobStatus::Queued);
    assert_eq!(queue.snapshots().iter().filter(|j| j.active).count(), 3);
    queue.acknowledge_stopped(&key("1")).unwrap();
    assert_eq!(state(&queue, "4"), JobStatus::Running);
    user(&queue, "5");
    assert_eq!(state(&queue, "2"), JobStatus::Paused);
    queue.acknowledge_stopped(&key("2")).unwrap();
    queue.finish(&key("4"), true).unwrap();
    assert_eq!(state(&queue, "1"), JobStatus::Running);
    assert_eq!(state(&queue, "2"), JobStatus::Paused);
    queue.finish(&key("5"), true).unwrap();
    assert_eq!(state(&queue, "2"), JobStatus::Running);
}

#[test]
fn gaming_includes_new_requests_and_manual_pause_survives_other_holds() {
    let (_dir, queue) = fixture();
    user(&queue, "1");
    queue.pause(&key("1")).unwrap();
    queue.set_gaming(true).unwrap();
    queue.acknowledge_stopped(&key("1")).unwrap();
    user(&queue, "2");
    assert!(!queue.subscribe(&key("2")).unwrap().borrow().should_run());
    queue.set_gaming(false).unwrap();
    assert_eq!(state(&queue, "1"), JobStatus::Paused);
    assert_eq!(state(&queue, "2"), JobStatus::Running);
    queue.set_gaming(true).unwrap();
    queue.resume(&key("1")).unwrap();
    assert_eq!(state(&queue, "1"), JobStatus::Paused);
    queue.acknowledge_stopped(&key("2")).unwrap();
    queue.set_gaming(false).unwrap();
    assert_eq!(state(&queue, "1"), JobStatus::Running);
}

#[test]
fn reducing_parallel_limit_waits_for_stop_and_increase_resumes_oldest() {
    let (_dir, queue) = fixture();
    for id in ["1", "2", "3"] {
        user(&queue, id);
    }
    queue
        .save_settings(Settings {
            max_parallel: 1,
            ..Settings::default()
        })
        .unwrap();
    assert_eq!(state(&queue, "1"), JobStatus::Paused);
    assert_eq!(state(&queue, "2"), JobStatus::Paused);
    queue.acknowledge_stopped(&key("1")).unwrap();
    queue.acknowledge_stopped(&key("2")).unwrap();
    queue.save_settings(Settings::default()).unwrap();
    assert_eq!(state(&queue, "1"), JobStatus::Running);
    assert_eq!(state(&queue, "2"), JobStatus::Running);
}

#[test]
fn automatic_updates_default_off_and_never_preempt_user_work() {
    let (_dir, queue) = fixture();
    assert!(!queue.settings().automatic_updates);
    queue.register(key("auto"), RequestKind::Automatic).unwrap();
    assert_eq!(state(&queue, "auto"), JobStatus::Paused);
    for id in ["1", "2", "3"] {
        user(&queue, id);
    }
    queue
        .save_settings(Settings {
            automatic_updates: true,
            ..Settings::default()
        })
        .unwrap();
    assert_eq!(state(&queue, "auto"), JobStatus::Queued);
    assert_eq!(state(&queue, "1"), JobStatus::Running);
    queue.finish(&key("1"), true).unwrap();
    assert_eq!(state(&queue, "auto"), JobStatus::Running);
}

#[test]
fn preferences_and_manual_intent_survive_restart() {
    let dir = tempfile::tempdir().unwrap();
    {
        let queue = Scheduler::for_root(dir.path().to_path_buf()).unwrap();
        user(&queue, "1");
        user(&queue, "2");
        queue.pause(&key("1")).unwrap();
        queue
            .save_settings(Settings {
                max_parallel: 2,
                ..Settings::default()
            })
            .unwrap();
    }
    let queue = Scheduler::for_root(dir.path().to_path_buf()).unwrap();
    assert_eq!(queue.settings().max_parallel, 2);
    assert_eq!(state(&queue, "1"), JobStatus::Paused);
    // Restored jobs reserve no slots until their provider registers again.
    assert!(!queue.subscribe(&key("2")).unwrap().borrow().active);
    user(&queue, "2");
    assert_eq!(state(&queue, "2"), JobStatus::Running);
    user(&queue, "1");
    assert_eq!(state(&queue, "1"), JobStatus::Paused);
}

#[test]
fn manual_resume_promotes_an_automatic_update_to_user_priority() {
    let (_dir, queue) = fixture();
    queue
        .save_settings(Settings {
            automatic_updates: true,
            ..Settings::default()
        })
        .unwrap();
    queue.register(key("auto"), RequestKind::Automatic).unwrap();
    queue.resume(&key("auto")).unwrap();
    queue.save_settings(Settings::default()).unwrap();
    assert_eq!(state(&queue, "auto"), JobStatus::Running);
    assert_eq!(
        queue.subscribe(&key("auto")).unwrap().borrow().kind,
        RequestKind::User
    );
}

#[test]
fn cancelled_transport_retains_its_slot_until_acknowledgement() {
    let (_dir, queue) = fixture();
    queue
        .save_settings(Settings {
            max_parallel: 1,
            ..Settings::default()
        })
        .unwrap();
    user(&queue, "1");
    queue.cancel(&key("1")).unwrap();
    user(&queue, "2");
    assert_eq!(state(&queue, "2"), JobStatus::Queued);
    queue.acknowledge_stopped(&key("1")).unwrap();
    assert_eq!(state(&queue, "2"), JobStatus::Running);
}

#[test]
fn consecutive_new_requests_each_preempt_oldest_even_while_helpers_checkpoint() {
    let (_dir, queue) = fixture();
    for id in ["1", "2", "3", "4", "5"] {
        user(&queue, id);
    }
    assert_eq!(state(&queue, "1"), JobStatus::Paused);
    assert_eq!(state(&queue, "2"), JobStatus::Paused);
    queue.acknowledge_stopped(&key("1")).unwrap();
    queue.acknowledge_stopped(&key("2")).unwrap();
    assert_eq!(state(&queue, "4"), JobStatus::Running);
    assert_eq!(state(&queue, "5"), JobStatus::Running);
}

#[test]
fn stopped_acknowledgement_is_idempotent_without_waking_paused_provider() {
    let (_dir, queue) = fixture();
    let mut changes = queue.register(key("1"), RequestKind::User).unwrap();
    queue.pause(&key("1")).unwrap();
    queue.acknowledge_stopped(&key("1")).unwrap();
    changes.borrow_and_update();
    queue.acknowledge_stopped(&key("1")).unwrap();
    assert!(!changes.has_changed().unwrap());
}

#[test]
fn full_terminal_history_is_pruned_without_losing_paused_or_stopping_intent() {
    use serde_json::json;
    let dir = tempfile::tempdir().unwrap();
    let mut entries = (0..4094).map(|i| json!({
        "key":{"source":"store-b","id":format!("old-{i}")}, "kind":"user", "manual":false,
        "terminal":"completed", "submitted":i, "started":i, "auto_order":null, "pending":null
    })).collect::<Vec<_>>();
    entries.push(json!({
        "key":{"source":"store-b","id":"manual"}, "kind":"user", "manual":true,
        "terminal":null, "submitted":4094, "started":0, "auto_order":null, "pending":null
    }));
    entries.push(json!({
        "key":{"source":"store-b","id":"stopping"}, "kind":"user", "manual":false,
        "terminal":null, "submitted":4095, "started":0, "auto_order":null, "pending":null
    }));
    let state_dir = dir.path().join("downloads");
    std::fs::create_dir(&state_dir).unwrap();
    std::fs::write(
        state_dir.join("state.json"),
        serde_json::to_vec(&json!({
            "settings":Settings::default(), "entries":entries, "sequence":4096
        }))
        .unwrap(),
    )
    .unwrap();
    let queue = Scheduler::for_root(dir.path().to_path_buf()).unwrap();
    queue.register(key("stopping"), RequestKind::User).unwrap();
    queue.cancel(&key("stopping")).unwrap();
    user(&queue, "new");
    let snapshots = queue.snapshots();
    assert!(snapshots.len() <= 259);
    assert!(queue.subscribe(&key("old-0")).is_err());
    assert_eq!(state(&queue, "old-4093"), JobStatus::Completed);
    assert_eq!(state(&queue, "manual"), JobStatus::Paused);
    assert!(queue.subscribe(&key("stopping")).unwrap().borrow().active);
    drop(queue);
    let queue = Scheduler::for_root(dir.path().to_path_buf()).unwrap();
    assert_eq!(state(&queue, "manual"), JobStatus::Paused);
    user(&queue, "after-restart");
    assert_eq!(state(&queue, "after-restart"), JobStatus::Running);
}

/// automatic work runs only while the host is idle, whatever "Pause while
/// gaming" says.
#[test]
fn automatic_work_waits_while_gaming_even_with_pause_off() {
    let (_dir, queue) = fixture();
    queue
        .save_settings(Settings {
            pause_while_gaming: false,
            automatic_updates: true,
            ..Settings::default()
        })
        .unwrap();
    queue.set_gaming(true).unwrap();
    queue.register(key("auto"), RequestKind::Automatic).unwrap();
    let held = queue.subscribe(&key("auto")).unwrap().borrow().clone();
    assert_eq!(held.state, JobStatus::Paused);
    assert_eq!(held.pause_reasons, ["gaming"]);
    queue.set_gaming(false).unwrap();
    assert_eq!(state(&queue, "auto"), JobStatus::Running);
    queue.set_gaming(true).unwrap();
    assert!(!queue.subscribe(&key("auto")).unwrap().borrow().should_run());
    queue.acknowledge_stopped(&key("auto")).unwrap();
    // A pressed resume makes it the owner's request: it runs now.
    queue.resume(&key("auto")).unwrap();
    assert!(queue.subscribe(&key("auto")).unwrap().borrow().should_run());
}

#[test]
fn user_work_runs_while_gaming_when_pause_is_off() {
    let (_dir, queue) = fixture();
    queue
        .save_settings(Settings {
            pause_while_gaming: false,
            ..Settings::default()
        })
        .unwrap();
    queue.set_gaming(true).unwrap();
    user(&queue, "1");
    assert_eq!(state(&queue, "1"), JobStatus::Running);
}

#[test]
fn resuming_a_detached_download_waits_to_preempt_until_its_provider_attaches() {
    let (_dir, queue) = fixture();
    queue
        .save_settings(Settings {
            max_parallel: 1,
            ..Settings::default()
        })
        .unwrap();
    user(&queue, "1");
    queue.pause(&key("1")).unwrap();
    queue.detach(&key("1")).unwrap();
    user(&queue, "2");

    queue.resume(&key("1")).unwrap();
    assert_eq!(state(&queue, "2"), JobStatus::Running);
    assert_eq!(state(&queue, "1"), JobStatus::Queued);

    user(&queue, "1");
    assert_eq!(state(&queue, "2"), JobStatus::Paused);
    queue.acknowledge_stopped(&key("2")).unwrap();
    assert_eq!(state(&queue, "1"), JobStatus::Running);
}

#[test]
fn a_legacy_queue_upgrades_and_a_future_queue_is_preserved() {
    use serde_json::json;
    let dir = tempfile::tempdir().unwrap();
    let state_dir = dir.path().join("downloads");
    std::fs::create_dir(&state_dir).unwrap();
    let path = state_dir.join("state.json");
    let legacy = json!({"settings":Settings::default(), "entries":[], "sequence":0});
    std::fs::write(&path, serde_json::to_vec(&legacy).unwrap()).unwrap();
    let queue = Scheduler::for_root(dir.path().to_path_buf()).unwrap();
    user(&queue, "1");
    drop(queue);
    let mut saved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let version = saved["version"].clone();
    saved["version"] = json!(99);
    let future = serde_json::to_vec(&saved).unwrap();
    std::fs::write(&path, &future).unwrap();
    assert!(Scheduler::for_root(dir.path().to_path_buf()).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), future);
    assert_eq!(version, json!(1));
}

#[test]
fn the_state_file_is_written_only_when_its_contents_change() {
    use std::os::unix::fs::MetadataExt;
    let (dir, queue) = fixture();
    let path = dir.path().join("downloads/state.json");
    // Every write replaces the file, so its inode tells whether the last change wrote it.
    let inode = || std::fs::metadata(&path).unwrap().ino();
    assert!(!path.exists());
    queue.set_gaming(false).unwrap();
    let first = inode();
    for gaming in [true, false] {
        queue.set_gaming(gaming).unwrap();
        assert_eq!(inode(), first);
    }
    user(&queue, "1");
    let running = inode();
    assert_ne!(running, first);

    // A failed write leaves the old state in memory and is not taken for a written one.
    let blocked = path.with_extension(format!("{}.tmp", std::process::id()));
    std::fs::create_dir(&blocked).unwrap();
    assert!(queue.pause(&key("1")).is_err());
    assert_eq!(state(&queue, "1"), JobStatus::Running);
    std::fs::remove_dir(&blocked).unwrap();
    user(&queue, "1");
    assert_ne!(inode(), running);

    // A restarted host knows the file it read.
    let written = inode();
    drop(queue);
    let queue = Scheduler::for_root(dir.path().to_path_buf()).unwrap();
    queue.set_gaming(true).unwrap();
    assert_eq!(inode(), written);
}
