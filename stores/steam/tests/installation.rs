#[path = "../../home_for_tests.rs"]
mod home_for_tests;

use mygs_store_steam::installation::{
    Manager, inspect_installation, installation_id, installation_references,
    preferred_installation, revalidate_managed_installation, set_preferred,
};
use serde_json::json;
use sha1::{Digest, Sha1};
use std::{
    fs,
    path::{Path, PathBuf},
};

fn copy(library: &Path, app: &str, title: &str, build: &str) -> PathBuf {
    let directory = library.join("steamapps/common").join(title);
    fs::create_dir_all(&directory).unwrap();
    fs::write(directory.join("game"), "fake fixture content").unwrap();
    fs::write(library.join(format!("steamapps/appmanifest_{app}.acf")),format!(r#""AppState" {{ "appid" "{app}" "name" "{title}" "installdir" "{title}" "StateFlags" "4" "buildid" "{build}" "InstalledDepots" {{ "10" {{"manifest" "100" "size" "20"}} }} }}"#)).unwrap();
    directory
}
fn own(root: &Path, app: &str, directory: &Path) {
    fs::create_dir_all(root).unwrap();
    fs::write(root.join("installs.json"),serde_json::to_vec(&json!({app:{"appId":app,"installDir":directory,"platform":"linux","version":"42","depots":[{"depotId":"10","manifestId":"100"}],"manifestHash":format!("{:x}", Sha1::digest(fs::read(directory.parent().unwrap().parent().unwrap().join(format!("appmanifest_{app}.acf"))).unwrap())),"pending":false}})).unwrap()).unwrap();
}

#[test]
fn external_content_is_read_only_even_in_the_managed_default_folder() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().join("private");
    let library = fixture.path().join("data/mygs/sources/steam/library");
    let directory = copy(&library, "1", "Fixture", "42");
    let reference = inspect_installation(&root, "1", &directory).unwrap();
    assert_eq!(reference.manager, Manager::Steam);
    assert!(!reference.mutation_allowed);
    assert_eq!(reference.build_id, "42");
    assert_eq!(reference.depots["10"], "100");
    assert_eq!(reference.reason.as_deref(), Some("external_installation"));
    assert!(!root.exists());
}

#[test]
fn only_the_complete_quiescent_state_is_installed() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().join("private");
    let library = fixture.path().join("official");
    let directory = copy(&library, "1", "Fixture", "42");
    let acf = library.join("steamapps/appmanifest_1.acf");
    let original = fs::read_to_string(&acf).unwrap();
    assert!(
        inspect_installation(&root, "1", &directory)
            .unwrap()
            .installed
    );
    for flags in ["260", "6", "1028", "0", "invalid"] {
        let changed = original.replace(
            "\"StateFlags\" \"4\"",
            &format!("\"StateFlags\" \"{flags}\""),
        );
        fs::write(&acf, &changed).unwrap();
        let external = inspect_installation(&root, "1", &directory).unwrap();
        assert!(
            !external.installed,
            "unstable external state {flags} was installed"
        );
        // A Steam app copy with a pending update asks for the update, not a verify.
        let code = revalidate_managed_installation(&root, "1", &directory)
            .unwrap_err()
            .downcast::<mygs_store_contract::StoreError>()
            .unwrap()
            .code;
        let pending = matches!(flags, "260" | "6" | "1028");
        assert_eq!(
            code == "update-required",
            pending,
            "state {flags} answered {code}"
        );
        // The Steam client applies a pending update itself: its route takes the copy.
        let client = mygs_store_steam::validate_installation_for(
            &root,
            "1",
            &directory,
            mygs_store_steam::policy::Backend::Hybrid,
        );
        assert_eq!(client.is_ok(), pending, "state {flags} answered {client:?}");
        assert_eq!(
            mygs_store_steam::ensure_installation_idle(&root, "1", &directory).is_ok(),
            pending
        );
        own(&root, "1", &directory);
        let managed = inspect_installation(&root, "1", &directory).unwrap();
        assert!(
            !managed.installed && !managed.mutation_allowed,
            "matching registry hash must not make state {flags} ready"
        );
        assert!(revalidate_managed_installation(&root, "1", &directory).is_err());
        // A MyGS-managed copy needs its exact build on every route.
        assert!(
            mygs_store_steam::validate_installation_for(
                &root,
                "1",
                &directory,
                mygs_store_steam::policy::Backend::Hybrid,
            )
            .is_err()
        );
        fs::remove_file(root.join("installs.json")).unwrap();
        assert_eq!(fs::read_to_string(&acf).unwrap(), changed);
    }
}

#[test]
fn explicit_management_requires_matching_path_build_and_depot_identity() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().join("private");
    let library = fixture.path().join("managed");
    let directory = copy(&library, "1", "Fixture", "42");
    own(&root, "1", &directory);
    assert!(
        inspect_installation(&root, "1", &directory)
            .unwrap()
            .mutation_allowed
    );
    revalidate_managed_installation(&root, "1", &directory).unwrap();
    let acf = library.join("steamapps/appmanifest_1.acf");
    let original = fs::read_to_string(&acf).unwrap();
    fs::write(&acf, original.replace("\"42\"", "\"43\"")).unwrap();
    let changed = inspect_installation(&root, "1", &directory).unwrap();
    assert_eq!(changed.manager, Manager::Mygs);
    assert!(!changed.mutation_allowed);
    assert_eq!(changed.reason.as_deref(), Some("installation_changed"));
    assert!(revalidate_managed_installation(&root, "1", &directory).is_err());
    fs::write(&acf, original.replace("\"100\"", "\"101\"")).unwrap();
    assert!(
        !inspect_installation(&root, "1", &directory)
            .unwrap()
            .mutation_allowed
    );
    fs::write(&acf, &original).unwrap();
    let external = copy(&fixture.path().join("official"), "1", "Fixture", "42");
    assert_eq!(
        inspect_installation(&root, "1", &external).unwrap().manager,
        Manager::Steam
    );
    assert_eq!(fs::read_to_string(&acf).unwrap(), original);
}

#[test]
fn references_keep_copies_and_app_identities_distinct() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().join("private");
    let official = fixture.path().join("official");
    let managed = fixture.path().join("managed");
    let source = copy(&official, "1", "Same title", "42");
    let imported = copy(&managed, "1", "Same title", "42");
    copy(&official, "2", "Different app same display title", "42");
    own(&root, "1", &imported);
    let references = installation_references(
        &root,
        "1",
        &[official.clone(), managed.clone(), official.clone()],
    )
    .unwrap();
    assert_eq!(references.len(), 2);
    assert_eq!(references[0].manager, Manager::Mygs);
    assert_eq!(references[1].install_dir, source);
    assert_ne!(references[0].id, references[1].id);
    assert_ne!(
        installation_id("1", &source).unwrap(),
        installation_id("2", &source).unwrap()
    );
    let acf = official.join("steamapps/appmanifest_1.acf");
    let before = fs::read(&acf).unwrap();
    set_preferred(&root, "1", Some(&references[1].id), &references).unwrap();
    assert_eq!(
        preferred_installation(&root, "1").unwrap(),
        Some(references[1].id.clone())
    );
    assert_eq!(fs::read(&acf).unwrap(), before);
    assert!(set_preferred(&root, "2", Some(&references[1].id), &references).is_err());
    assert!(set_preferred(&root, "1", Some("/arbitrary/path"), &references).is_err());
    fs::remove_file(&acf).unwrap();
    assert!(set_preferred(&root, "1", Some(&references[1].id), &references).is_err());
    assert_eq!(
        preferred_installation(&root, "1").unwrap(),
        Some(references[1].id.clone())
    );
    set_preferred(&root, "1", None, &references).unwrap();
    assert_eq!(preferred_installation(&root, "1").unwrap(), None);
}

#[test]
fn malformed_or_incomplete_installation_never_grants_mutation() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().join("private");
    let library = fixture.path().join("managed");
    let directory = copy(&library, "1", "Fixture", "42");
    own(&root, "1", &directory);
    let acf = library.join("steamapps/appmanifest_1.acf");
    let original = fs::read_to_string(&acf).unwrap();
    fs::write(
        &acf,
        original.replace("\"StateFlags\" \"4\"", "\"StateFlags\" \"2\""),
    )
    .unwrap();
    assert!(
        !inspect_installation(&root, "1", &directory)
            .unwrap()
            .mutation_allowed
    );
    fs::write(&acf, original.replace("\"appid\" \"1\"", "\"appid\" \"2\"")).unwrap();
    assert!(inspect_installation(&root, "1", &directory).is_err());
    fs::write(&acf, &original).unwrap();
    let values = fs::read_to_string(root.join("installs.json")).unwrap();
    fs::write(
        root.join("installs.json"),
        values.replace("\"pending\":false", "\"pending\":true"),
    )
    .unwrap();
    assert_eq!(
        inspect_installation(&root, "1", &directory)
            .unwrap()
            .reason
            .as_deref(),
        Some("installation_in_progress")
    );
}

#[test]
fn harmless_registration_changes_allow_play_but_wait_for_helper_reconciliation_before_mutation() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().join("private");
    let library = fixture.path().join("managed");
    let directory = copy(&library, "1", "Fixture", "42");
    own(&root, "1", &directory);
    let acf = library.join("steamapps/appmanifest_1.acf");
    let original = fs::read_to_string(&acf).unwrap();
    fs::write(&acf, original.replacen('{', "{\"LastPlayed\" \"123\"", 1)).unwrap();
    let changed = inspect_installation(&root, "1", &directory).unwrap();
    assert!(!changed.mutation_allowed);
    assert_eq!(
        changed.reason.as_deref(),
        Some("registration_metadata_changed")
    );
    revalidate_managed_installation(&root, "1", &directory).unwrap();
}

#[test]
fn windows_on_linux_content_uses_override_source_platform() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().join("private");
    let library = fixture.path().join("official");
    let directory = copy(&library, "1", "Fixture", "42");
    let acf = library.join("steamapps/appmanifest_1.acf");
    let original = fs::read_to_string(&acf).unwrap();
    fs::write(&acf,original.replacen('{',"{\"UserConfig\" {\"platform_override_source\" \"windows\" \"platform_override_dest\" \"linux\"}",1)).unwrap();
    assert_eq!(
        inspect_installation(&root, "1", &directory)
            .unwrap()
            .platform
            .as_deref(),
        Some("windows")
    );
}

#[test]
fn interrupted_import_publication_blocks_only_its_new_copy_before_registry_commit() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().join("private");
    let source = copy(&fixture.path().join("official"), "1", "Fixture", "42");
    let target = copy(&fixture.path().join("managed"), "1", "Fixture", "42");
    fs::create_dir_all(&root).unwrap();
    fs::write(
        root.join("import-1.json"),
        serde_json::to_vec(&json!({"appId":"1","installDir":target,"phase":"publishing"})).unwrap(),
    )
    .unwrap();
    let pending = inspect_installation(&root, "1", &target).unwrap();
    assert!(!pending.installed);
    assert!(!pending.mutation_allowed);
    assert_eq!(pending.reason.as_deref(), Some("import_in_progress"));
    assert!(revalidate_managed_installation(&root, "1", &target).is_err());
    revalidate_managed_installation(&root, "1", &source).unwrap();
    fs::remove_file(root.join("import-1.json")).unwrap();
    revalidate_managed_installation(&root, "1", &target).unwrap();
}

#[test]
fn realistic_large_owned_file_registries_are_read_without_the_discovery_manifest_limit() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().join("private");
    let library = fixture.path().join("managed");
    let directory = copy(&library, "1", "Fixture", "42");
    own(&root, "1", &directory);
    let path = root.join("installs.json");
    let mut records: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    records["1"]["files"] = json!(
        (0..16000)
            .map(|index| json!({"path":format!("content/file-{index}.dat"),"sha1":"a".repeat(40)}))
            .collect::<Vec<_>>()
    );
    fs::write(&path, serde_json::to_vec(&records).unwrap()).unwrap();
    assert!(fs::metadata(&path).unwrap().len() > 1024 * 1024);
    assert!(
        inspect_installation(&root, "1", &directory)
            .unwrap()
            .mutation_allowed
    );
}

#[test]
fn import_recovery_exposes_only_validated_selection_and_never_allows_restart_after_publication() {
    use mygs_store_steam::installation::import_recovery;
    let root = tempfile::tempdir().unwrap();
    assert!(import_recovery(root.path(), "620").unwrap().is_none());
    let path = root.path().join("import-620.json");
    let mut journal = json!({"version":1,"appId":"620","sourceDir":"/steam/steamapps/common/Portal","destinationLibrary":"/mygs/library","phase":"copying","stage":"/private/stage","unexpected":"must not escape"});
    fs::write(&path, serde_json::to_vec(&journal).unwrap()).unwrap();
    let recovery = import_recovery(root.path(), "620").unwrap().unwrap();
    assert!(recovery.restart_allowed);
    assert_eq!(
        serde_json::to_value(&recovery).unwrap(),
        json!({"sourceDir":"/steam/steamapps/common/Portal","destinationLibrary":"/mygs/library","phase":"copying","restartAllowed":true})
    );
    journal["phase"] = json!("publishing");
    fs::write(&path, serde_json::to_vec(&journal).unwrap()).unwrap();
    assert!(
        !import_recovery(root.path(), "620")
            .unwrap()
            .unwrap()
            .restart_allowed
    );
    journal["sourceDir"] = json!("relative");
    fs::write(&path, serde_json::to_vec(&journal).unwrap()).unwrap();
    assert!(import_recovery(root.path(), "620").is_err());
    journal["sourceDir"] = json!("/steam/../other");
    fs::write(&path, serde_json::to_vec(&journal).unwrap()).unwrap();
    assert!(import_recovery(root.path(), "620").is_err());
}
