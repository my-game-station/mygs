//! G2: home and XDG directories come only from `mygs_library::home`, so a test that
//! pins it covers every path. A raw `env::var("HOME" | "XDG_...")` read is allowed only in
//! `core/src/home.rs`, in `bin/` entry points, in test code, and as the adapter fallback.
use std::path::{Path, PathBuf};

const ROOTS: &[&str] = &["core", "platform", "input", "stores", "host/src", "mss"];

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if path.is_dir() {
            if !matches!(name.as_ref(), "bin" | "tests" | "target" | "node_modules") {
                rust_files(&path, out);
            }
        } else if name.ends_with(".rs") && !name.ends_with("tests.rs") {
            out.push(path);
        }
    }
}

/// The raw reads in `source` before its `#[cfg(test)]` part, whitespace ignored.
fn raw_reads(source: &str) -> Vec<String> {
    let code = source.split("#[cfg(test)]").next().unwrap_or_default();
    let compact: String = code.chars().filter(|c| !c.is_whitespace()).collect();
    let mut found = Vec::new();
    for call in ["var_os(", "var("] {
        for (at, _) in compact.match_indices(call) {
            let argument = &compact[at + call.len()..];
            if argument.starts_with("\"HOME\"") || argument.starts_with("\"XDG_") {
                found.push(argument.split(')').next().unwrap_or_default().to_owned());
            }
        }
    }
    found
}

#[test]
fn only_the_home_module_reads_home_and_xdg_from_the_environment() {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut files = Vec::new();
    for root in ROOTS {
        rust_files(&workspace.join(root), &mut files);
    }
    assert!(files.len() > 100, "the scan found too few files");
    let home = workspace.join("core/src/home.rs");
    let offenders: Vec<_> = files
        .iter()
        .filter(|path| path.canonicalize().unwrap() != home.canonicalize().unwrap())
        // mygs-library depends on mygs-extension, so its adapter HOME is set from `home::get()`
        // and falls back to the environment only before that (`adapter::set_home`).
        .filter(|path| !path.ends_with("platform/extension/src/adapter.rs"))
        .filter_map(|path| {
            let reads = raw_reads(&std::fs::read_to_string(path).unwrap());
            (!reads.is_empty()).then(|| format!("{}: {reads:?}", path.display()))
        })
        .collect();
    assert!(
        offenders.is_empty(),
        "resolve these through mygs_library::home::get(): {offenders:#?}"
    );
}

/// Each store test program includes `stores/home_for_tests.rs`, which moves its home away from
/// the owner's before any test runs; the one that tests the pin itself sets its own.
#[test]
fn every_store_test_program_has_a_home_of_its_own() {
    let stores = Path::new(env!("CARGO_MANIFEST_DIR")).join("../stores");
    let (mut programs, mut offenders) = (0, Vec::new());
    for store in std::fs::read_dir(stores).unwrap().flatten() {
        let manifest = std::fs::read_to_string(store.path().join("Cargo.toml"));
        if !manifest.is_ok_and(|text| text.contains("mygs-library"))
            || store.file_name() == "contract"
        {
            continue;
        }
        let tests = std::fs::read_dir(store.path().join("tests")).unwrap();
        let tests = tests.flatten().map(|entry| entry.path());
        let tests = tests.filter(|path| path.extension().is_some_and(|e| e == "rs"));
        for program in tests.chain([store.path().join("src/lib.rs")]) {
            programs += 1;
            let source = std::fs::read_to_string(&program).unwrap();
            let own = source.contains("/home_for_tests.rs\"]") || source.contains("home::pin(");
            if !own {
                offenders.push(program);
            }
        }
    }
    assert!(programs >= 8, "the scan found too few test programs");
    assert!(
        offenders.is_empty(),
        "include stores/home_for_tests.rs: {offenders:#?}"
    );
}

#[test]
fn the_scan_sees_split_reads_and_skips_tests() {
    assert_eq!(
        raw_reads("let h = std::env::var_os(\n    \"HOME\",\n);"),
        vec!["\"HOME\",".to_owned()]
    );
    assert_eq!(raw_reads("env::var(\"XDG_DATA_HOME\")").len(), 1);
    assert!(raw_reads("env::var(\"MYGS_HOME\")").is_empty());
    assert!(raw_reads("#[cfg(test)]\nmod t { fn f() { std::env::var(\"HOME\"); } }").is_empty());
}
