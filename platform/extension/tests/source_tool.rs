//! `mygs-source`: keygen, sign and certify, checked with the same `sources::verify` the host uses.
use mygs_extension::sources::verify;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output};

const URL: &str = "https://example.org/index.json";

fn run(args: &[&Path]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_mygs-source"))
        .args(args)
        .output()
        .unwrap()
}

fn tool(sub: &str, a: &Path, b: Option<&Path>) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_mygs-source"));
    cmd.arg(sub).arg(a);
    if let Some(b) = b {
        cmd.arg(b);
    }
    cmd.output().unwrap()
}

fn keygen(path: &Path) -> String {
    let out = tool("keygen", path, None);
    assert!(out.status.success());
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

fn index(path: &Path, key: &str) {
    let body = serde_json::json!({
        "format": 1, "serial": 1, "url": URL, "name": "Mine", "publisher": "Me", "key": key,
        "entries": [{"id": "demo", "type": "emulator", "repository": "https://github.com/o/r",
            "name": "Demo", "publisher": "Me", "updated": "2026-12-21"}]
    });
    std::fs::write(path, serde_json::to_vec_pretty(&body).unwrap()).unwrap();
}

#[test]
fn keygen_sign_certify_roundtrip_verifies() {
    let dir = tempfile::tempdir().unwrap();
    let (own, mygs) = (dir.path().join("own.pk8"), dir.path().join("mygs.pk8"));
    let (own_pub, mygs_pub) = (keygen(&own), keygen(&mygs));
    let file = dir.path().join("index.json");
    index(&file, &own_pub);

    assert!(tool("certify", &mygs, Some(&file)).status.success());
    assert!(tool("sign", &own, Some(&file)).status.success());

    let bytes = std::fs::read(&file).unwrap();
    let sig = std::fs::read(dir.path().join("index.json.sig")).unwrap();
    let got = verify(URL, &bytes, &sig, None, &[&mygs_pub]).unwrap();
    assert!(got.certified);
    assert_eq!(got.entries.len(), 1);
    let other = verify(URL, &bytes, &sig, None, &[&own_pub]).unwrap();
    assert!(!other.certified);
}

#[test]
fn keygen_is_private_prints_only_the_public_key_and_never_overwrites() {
    let dir = tempfile::tempdir().unwrap();
    let key = dir.path().join("k.pk8");
    let out = tool("keygen", &key, None);
    let printed = String::from_utf8(out.stdout).unwrap();
    assert_eq!(printed.trim().len(), 44);
    assert_eq!(
        std::fs::metadata(&key).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let before = std::fs::read(&key).unwrap();
    assert!(!tool("keygen", &key, None).status.success());
    assert_eq!(std::fs::read(&key).unwrap(), before);
}

#[test]
fn sign_refuses_a_foreign_key_and_a_broken_index() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = (dir.path().join("a.pk8"), dir.path().join("b.pk8"));
    let a_pub = keygen(&a);
    keygen(&b);
    let file = dir.path().join("index.json");
    index(&file, &a_pub);
    assert!(!tool("sign", &b, Some(&file)).status.success());
    std::fs::write(&file, "{not json").unwrap();
    assert!(!tool("sign", &a, Some(&file)).status.success());
    assert!(!dir.path().join("index.json.sig").exists());
    assert!(!run(&[]).status.success());
}
