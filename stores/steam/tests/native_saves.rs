#[path = "../../home_for_tests.rs"]
mod home_for_tests;

use mygs_store_steam::native_saves::*;
use std::{
    fs,
    os::unix::fs::{MetadataExt, PermissionsExt, symlink},
    path::Path,
};
const ACCOUNT: &str = "76561198000000000";
fn fixture() -> (
    tempfile::TempDir,
    std::path::PathBuf,
    NativeRoots,
    NativeRoots,
    Vec<SaveDirectory>,
) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("steam-state");
    let old = NativeRoots::for_home(temp.path().join("old-home"));
    let new = NativeRoots::for_home(temp.path().join("new-home"));
    fs::create_dir_all(old.data.join("Game/save")).unwrap();
    fs::write(old.data.join("Game/save/current.dat"), b"current progress").unwrap();
    fs::File::options()
        .write(true)
        .open(old.data.join("Game/save/current.dat"))
        .unwrap()
        .set_times(
            fs::FileTimes::new().set_modified(
                std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000),
            ),
        )
        .unwrap();
    bind(&root, "123", ACCOUNT, NativeBackend::Hybrid, &old).unwrap();
    let mappings = vec![SaveDirectory {
        root: SaveRoot::Data,
        relative: "Game/save".into(),
    }];
    (temp, root, old, new, mappings)
}
fn target(roots: NativeRoots, backend: NativeBackend) -> NativeBinding {
    NativeBinding {
        roots,
        backend,
        directories: vec![],
        accepted_migration: false,
    }
}
#[test]
fn explicit_native_save_copy_preserves_original_and_changes_only_reviewed_account_mapping() {
    let (_temp, root, old, new, mappings) = fixture();
    let review = preview_migration(
        &root,
        "123",
        ACCOUNT,
        target(new.clone(), NativeBackend::Standalone),
        mappings,
        &|| false,
    )
    .unwrap();
    assert_eq!(
        review.summary.directories[0].files,
        vec![std::path::PathBuf::from("current.dat")]
    );
    apply_migration(&root, &review, &|| false, &|| Ok(())).unwrap();
    let before = old.data.join("Game/save/current.dat");
    let after = new.data.join("Game/save/current.dat");
    assert_eq!(fs::read(&after).unwrap(), b"current progress");
    assert_ne!(
        fs::metadata(&before).unwrap().ino(),
        fs::metadata(&after).unwrap().ino()
    );
    assert_eq!(
        fs::metadata(&before).unwrap().mtime(),
        fs::metadata(&after).unwrap().mtime()
    );
    assert_eq!(
        inspect(&root, "123", ACCOUNT).unwrap().unwrap().backend,
        NativeBackend::Standalone
    );
    bind(&root, "123", ACCOUNT, NativeBackend::Standalone, &new).unwrap();
    assert!(bind(&root, "123", ACCOUNT, NativeBackend::Hybrid, &old).is_err());
    fs::write(after, b"new target progress").unwrap();
    assert_eq!(fs::read(before).unwrap(), b"current progress");
}
#[test]
fn destination_progress_is_never_overwritten_on_retry_or_return_to_previous_mode() {
    let (_temp, root, old, new, mappings) = fixture();
    let review = preview_migration(
        &root,
        "123",
        ACCOUNT,
        target(new.clone(), NativeBackend::Standalone),
        mappings.clone(),
        &|| false,
    )
    .unwrap();
    apply_migration(&root, &review, &|| false, &|| Ok(())).unwrap();
    fs::write(
        new.data.join("Game/save/current.dat"),
        b"new standalone progress",
    )
    .unwrap();
    assert!(
        preview_migration(
            &root,
            "123",
            ACCOUNT,
            target(old.clone(), NativeBackend::Hybrid),
            mappings,
            &|| false
        )
        .err()
        .unwrap()
        .to_string()
        .contains("different or newer progress")
    );
    assert_eq!(
        fs::read(old.data.join("Game/save/current.dat")).unwrap(),
        b"current progress"
    );
    assert_eq!(
        fs::read(new.data.join("Game/save/current.dat")).unwrap(),
        b"new standalone progress"
    );
}
#[test]
fn identical_destination_can_be_reused_but_extras_are_a_conflict() {
    let (_temp, root, _old, new, mappings) = fixture();
    fs::create_dir_all(new.data.join("Game/save")).unwrap();
    fs::write(new.data.join("Game/save/current.dat"), b"current progress").unwrap();
    fs::set_permissions(
        new.data.join("Game/save/current.dat"),
        fs::Permissions::from_mode(0o600),
    )
    .unwrap();
    let review = preview_migration(
        &root,
        "123",
        ACCOUNT,
        target(new.clone(), NativeBackend::Standalone),
        mappings.clone(),
        &|| false,
    )
    .unwrap();
    assert!(review.summary.directories[0].reuse_existing);
    assert_eq!(review.summary.copy_bytes, 0);
    fs::write(new.data.join("Game/save/extra.dat"), b"newer data").unwrap();
    assert!(apply_migration(&root, &review, &|| false, &|| Ok(())).is_err());
    assert!(
        preview_migration(
            &root,
            "123",
            ACCOUNT,
            target(new, NativeBackend::Standalone),
            mappings,
            &|| false
        )
        .is_err()
    );
}
#[test]
fn rejects_other_account_traversal_whole_roots_and_links_without_touching_mapping() {
    let (_temp, root, old, new, mappings) = fixture();
    let before = fs::read(root.join("native-save-mappings/123.json")).unwrap();
    assert!(
        preview_migration(
            &root,
            "123",
            "76561198000000001",
            target(new.clone(), NativeBackend::Standalone),
            mappings.clone(),
            &|| false
        )
        .is_err()
    );
    for relative in ["", ".", "../Game", "/absolute"] {
        assert!(
            preview_migration(
                &root,
                "123",
                ACCOUNT,
                target(new.clone(), NativeBackend::Standalone),
                vec![SaveDirectory {
                    root: SaveRoot::Home,
                    relative: relative.into()
                }],
                &|| false
            )
            .is_err()
        );
    }
    symlink("/tmp", old.data.join("Game/save/unsafe")).unwrap();
    assert!(
        preview_migration(
            &root,
            "123",
            ACCOUNT,
            target(new, NativeBackend::Standalone),
            mappings,
            &|| false
        )
        .is_err()
    );
    assert_eq!(
        fs::read(root.join("native-save-mappings/123.json")).unwrap(),
        before
    );
}
#[test]
fn changed_source_mapping_or_cancellation_prevents_activation() {
    let (_temp, root, old, new, mappings) = fixture();
    let review = preview_migration(
        &root,
        "123",
        ACCOUNT,
        target(new.clone(), NativeBackend::Standalone),
        mappings.clone(),
        &|| false,
    )
    .unwrap();
    assert!(apply_migration(&root, &review, &|| true, &|| Ok(())).is_err());
    assert_eq!(
        inspect(&root, "123", ACCOUNT).unwrap().unwrap().backend,
        NativeBackend::Hybrid
    );
    fs::write(
        old.data.join("Game/save/current.dat"),
        b"new source progress",
    )
    .unwrap();
    assert!(apply_migration(&root, &review, &|| false, &|| Ok(())).is_err());
    let review = preview_migration(
        &root,
        "123",
        ACCOUNT,
        target(new, NativeBackend::Standalone),
        mappings,
        &|| false,
    )
    .unwrap();
    bind(&root, "123", ACCOUNT, NativeBackend::Hybrid, &old).unwrap();
    assert!(apply_migration(&root, &review, &|| false, &|| Ok(())).is_err());
}
#[test]
fn authority_change_during_copy_preserves_old_launch_mapping() {
    let (_temp, root, _old, new, mappings) = fixture();
    let review = preview_migration(
        &root,
        "123",
        ACCOUNT,
        target(new, NativeBackend::Standalone),
        mappings,
        &|| false,
    )
    .unwrap();
    let calls = std::cell::Cell::new(0);
    assert!(
        apply_migration(&root, &review, &|| false, &|| {
            calls.set(calls.get() + 1);
            anyhow::ensure!(calls.get() < 3, "client started");
            Ok(())
        })
        .is_err()
    );
    assert_eq!(
        inspect(&root, "123", ACCOUNT).unwrap().unwrap().backend,
        NativeBackend::Hybrid
    );
}
#[test]
fn partial_explicit_mappings_never_copy_other_native_files() {
    let (_temp, root, old, new, mappings) = fixture();
    fs::create_dir_all(old.config.join("AnotherGame")).unwrap();
    fs::write(
        old.config.join("AnotherGame/save"),
        b"private unrelated progress",
    )
    .unwrap();
    let review = preview_migration(
        &root,
        "123",
        ACCOUNT,
        target(new.clone(), NativeBackend::Standalone),
        mappings,
        &|| false,
    )
    .unwrap();
    apply_migration(&root, &review, &|| false, &|| Ok(())).unwrap();
    assert!(!new.config.join("AnotherGame").exists());
    assert!(Path::new(&old.config.join("AnotherGame/save")).exists());
}

#[test]
fn final_authority_check_cannot_hide_a_source_save_change() {
    let (_temp, root, old, new, mappings) = fixture();
    let review = preview_migration(
        &root,
        "123",
        ACCOUNT,
        target(new, NativeBackend::Standalone),
        mappings,
        &|| false,
    )
    .unwrap();
    let calls = std::cell::Cell::new(0);
    let outcome = apply_migration(&root, &review, &|| false, &|| {
        calls.set(calls.get() + 1);
        if calls.get() == 4 {
            fs::write(
                old.data.join("Game/save/current.dat"),
                b"updated during final authority check",
            )?;
        }
        Ok(())
    });
    assert!(outcome.is_err());
    assert_eq!(
        inspect(&root, "123", ACCOUNT).unwrap().unwrap().backend,
        NativeBackend::Hybrid
    );
}

/// A record exactly as the removed v1 writer left it (migration input).
fn identical_save_tree(root: &Path) {
    fs::create_dir_all(root.join("Game/save")).unwrap();
    fs::write(root.join("Game/save/current.dat"), b"current progress").unwrap();
}
#[test]
fn target_ancestor_swap_after_review_cannot_activate_outside_progress() {
    let (temp, root, old, new, mappings) = fixture();
    identical_save_tree(&new.data);
    let outside = temp.path().join("outside");
    identical_save_tree(&outside);
    let review = preview_migration(
        &root,
        "123",
        ACCOUNT,
        target(new.clone(), NativeBackend::Standalone),
        mappings,
        &|| false,
    )
    .unwrap();
    let retained = temp.path().join("retained-target");
    fs::rename(&new.data, &retained).unwrap();
    symlink(&outside, &new.data).unwrap();
    assert!(apply_migration(&root, &review, &|| false, &|| Ok(())).is_err());
    assert_eq!(
        inspect(&root, "123", ACCOUNT).unwrap().unwrap().backend,
        NativeBackend::Hybrid
    );
    assert_eq!(
        fs::read(old.data.join("Game/save/current.dat")).unwrap(),
        b"current progress"
    );
    assert_eq!(
        fs::read(retained.join("Game/save/current.dat")).unwrap(),
        b"current progress"
    );
    assert_eq!(
        fs::read(outside.join("Game/save/current.dat")).unwrap(),
        b"current progress"
    );
}
#[test]
fn final_authority_callback_cannot_replace_a_reused_targets_ancestor() {
    let (temp, root, _old, new, mappings) = fixture();
    identical_save_tree(&new.data);
    let outside = temp.path().join("outside");
    identical_save_tree(&outside);
    let review = preview_migration(
        &root,
        "123",
        ACCOUNT,
        target(new.clone(), NativeBackend::Standalone),
        mappings,
        &|| false,
    )
    .unwrap();
    let retained = temp.path().join("retained-target");
    let calls = std::cell::Cell::new(0);
    let result = apply_migration(&root, &review, &|| false, &|| {
        calls.set(calls.get() + 1);
        if calls.get() == 3 {
            fs::rename(&new.data, &retained)?;
            symlink(&outside, &new.data)?;
        }
        Ok(())
    });
    assert!(result.is_err());
    assert_eq!(
        inspect(&root, "123", ACCOUNT).unwrap().unwrap().backend,
        NativeBackend::Hybrid
    );
    assert_eq!(
        fs::read(retained.join("Game/save/current.dat")).unwrap(),
        b"current progress"
    );
    assert_eq!(
        fs::read(outside.join("Game/save/current.dat")).unwrap(),
        b"current progress"
    );
}
#[test]
fn publication_callback_cannot_redirect_staged_native_saves_outside_target_root() {
    let (temp, root, _old, new, mappings) = fixture();
    let outside = temp.path().join("outside");
    identical_save_tree(&outside);
    let review = preview_migration(
        &root,
        "123",
        ACCOUNT,
        target(new.clone(), NativeBackend::Standalone),
        mappings,
        &|| false,
    )
    .unwrap();
    let retained = temp.path().join("retained-target");
    let calls = std::cell::Cell::new(0);
    let result = apply_migration(&root, &review, &|| false, &|| {
        calls.set(calls.get() + 1);
        if calls.get() == 3 {
            fs::rename(&new.data, &retained)?;
            symlink(&outside, &new.data)?;
        }
        Ok(())
    });
    assert!(result.is_err());
    assert_eq!(
        inspect(&root, "123", ACCOUNT).unwrap().unwrap().backend,
        NativeBackend::Hybrid
    );
    assert_eq!(
        fs::read(outside.join("Game/save/current.dat")).unwrap(),
        b"current progress"
    );
    assert_eq!(
        fs::read_dir(retained.join("Game")).unwrap().count(),
        0,
        "Owned staging must clean up through its pinned original parent"
    );
}

#[test]
fn target_ancestor_replacement_during_hashing_is_rechecked_before_activation() {
    let (temp, root, _old, new, mappings) = fixture();
    identical_save_tree(&new.data);
    let outside = temp.path().join("outside");
    identical_save_tree(&outside);
    let review = preview_migration(
        &root,
        "123",
        ACCOUNT,
        target(new.clone(), NativeBackend::Standalone),
        mappings,
        &|| false,
    )
    .unwrap();
    let retained = temp.path().join("retained-target");
    let phase = std::cell::Cell::new(0);
    let swapped = std::cell::Cell::new(false);
    let outcome = apply_migration(
        &root,
        &review,
        &|| {
            if phase.get() == 3 && !swapped.replace(true) {
                fs::rename(&new.data, &retained).unwrap();
                symlink(&outside, &new.data).unwrap();
            }
            false
        },
        &|| {
            phase.set(phase.get() + 1);
            Ok(())
        },
    );
    assert!(swapped.get());
    assert!(outcome.is_err());
    assert_eq!(
        inspect(&root, "123", ACCOUNT).unwrap().unwrap().backend,
        NativeBackend::Hybrid
    );
    assert_eq!(
        fs::read(retained.join("Game/save/current.dat")).unwrap(),
        b"current progress"
    );
    assert_eq!(
        fs::read(outside.join("Game/save/current.dat")).unwrap(),
        b"current progress"
    );
}
