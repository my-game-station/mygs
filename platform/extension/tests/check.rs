//! `my-extension-check`: an extension folder's adapter answers every required method of its
//! types with valid shapes.
use std::path::Path;
use std::process::Command;

fn manifest(id: &str, version: &str, protocol: u32, roles: &str) -> String {
    format!(
        "id = \"{id}\"\nname = \"Test\"\nversion = \"{version}\"\nlicense = \"MIT\"\nprotocol = {protocol}\n\
         roles = {roles}\nadapter = \"bin/adapter\"\n[assets]\nicon = \"i.png\"\nlogo = \"l.png\"\n\
         badge = \"b.svg\"\n[install.release]\nasset = \"t-{{version}}.tar.zst\"\n\
         sha256_asset = \"{{asset}}.sha256\"\n"
    )
}

/// An extension folder holding `manifest` and `program` as its adapter, and a data folder with
/// the given files.
fn extension(manifest: &str, program: &str, data: &[(&str, &str)]) -> tempfile::TempDir {
    let t = tempfile::tempdir().unwrap();
    let ext = t.path().join("ext");
    std::fs::create_dir_all(ext.join("bin")).unwrap();
    std::fs::write(ext.join("myextension.toml"), manifest).unwrap();
    std::os::unix::fs::symlink(program, ext.join("bin/adapter")).unwrap();
    for (name, text) in data {
        let path = t.path().join("data").join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    std::fs::create_dir_all(t.path().join("data")).unwrap();
    t
}

fn check(t: &Path) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_my-extension-check"))
        .arg(t.join("ext"))
        .arg(t.join("data"))
        .output()
        .unwrap();
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
    )
}

#[test]
fn check_passes_the_test_adapters_and_asks_account_methods_only_of_account_stores() {
    let emulator = extension(
        &manifest("testemu", "0.1.0", 2, "[\"emulator\"]"),
        env!("CARGO_BIN_EXE_mygs-test-adapter"),
        &[("games/a.rom", "A")],
    );
    let (ok, out) = check(emulator.path());
    assert!(ok, "{out}");

    let launcher = extension(
        &manifest("testport", "0.1.0", 3, "[\"launcher\"]"),
        env!("CARGO_BIN_EXE_mygs-test-adapter"),
        &[
            ("games/a.rom", "A"),
            ("protocol", "3"),
            ("roles", "[\"launcher\"]"),
        ],
    );
    let (ok, out) = check(launcher.path());
    assert!(ok, "{out}");

    let store_manifest = manifest("teststore", "1.0.0", 3, "[\"store\"]");
    let store = extension(
        &store_manifest,
        env!("CARGO_BIN_EXE_mygs-test-store-adapter"),
        &[],
    );
    let (ok, out) = check(store.path());
    assert!(ok, "{out}");

    let no_account = extension(
        &store_manifest,
        env!("CARGO_BIN_EXE_mygs-test-store-adapter"),
        &[("mode", "no-account")],
    );
    let (ok, out) = check(no_account.path());
    assert!(!ok, "{out}");
    assert!(
        out.lines().any(|l| l.starts_with("store: account.get")),
        "{out}"
    );
    assert!(
        out.lines()
            .any(|l| l.starts_with("store: account.sign_in_step")),
        "{out}"
    );
    assert!(!out.contains("fixture-token"), "{out}");

    // A store without the account capability is not asked for account methods.
    let accountless = extension(
        &store_manifest,
        env!("CARGO_BIN_EXE_mygs-test-store-adapter"),
        &[
            ("mode", "no-account"),
            ("fixture.json", r#"{"capabilities": ["launch"]}"#),
        ],
    );
    let (ok, out) = check(accountless.path());
    assert!(ok, "{out}");

    let missing = tempfile::tempdir().unwrap();
    let (ok, out) = check(missing.path());
    assert!(!ok);
    assert!(out.starts_with("manifest:"), "{out}");
}
