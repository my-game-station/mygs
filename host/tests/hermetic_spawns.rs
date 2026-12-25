//! Guard: every `myhost` a host test starts goes through `support/pinned_host.rs`, so
//! it runs pinned and never reaches the owner's data, keyring, Steam or the network.
use std::path::{Path, PathBuf};

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

#[test]
fn every_myhost_a_test_starts_is_pinned() {
    let tests = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let mut files = Vec::new();
    rust_files(&tests, &mut files);
    // Split so this file does not match itself.
    let binary = concat!("CARGO_BIN_EXE_", "myhost\"");
    let offenders: Vec<_> = files
        .iter()
        .filter(|path| !path.ends_with("support/pinned_host.rs"))
        .filter(|path| std::fs::read_to_string(path).unwrap().contains(binary))
        .collect();
    assert!(
        files.len() > 20 && offenders.is_empty(),
        "start myhost through support/pinned_host.rs (mygs_host, mygs_host_async, mygs_host_binary): {offenders:?}"
    );
}
