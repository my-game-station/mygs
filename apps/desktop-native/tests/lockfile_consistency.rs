//! The native desktop app (apps/desktop-native) is its own Cargo workspace with its own
//! Cargo.lock, so iced and wgpu stay out of the root lock. It builds `mss-transport` and the
//! bridge by path, so the two lockfiles resolve shared crates independently and can drift.
//!
//! What must NOT drift is the transport stack: `mss-transport` and the crates that define
//! wire and TLS behaviour. This test parses both Cargo.lock files and fails if any of them
//! resolves to a different version in the two.
//!
//! ponytail: a hand-rolled Cargo.lock scanner (name/version/deps per [[package]])
//! avoids pulling in the `toml` crate for a format this simple.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

struct Pkg {
    versions: BTreeSet<String>,
    deps: BTreeSet<String>,
    /// Dependencies named with a version: Cargo writes one when several versions exist.
    pinned: BTreeMap<String, String>,
}

/// Parse a Cargo.lock into crate-name -> {versions, dependency names}. Dependency
/// entries may carry a version/source, so only the leading crate name is kept.
fn parse(path: &Path) -> BTreeMap<String, Pkg> {
    let text = std::fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()));
    let mut map: BTreeMap<String, Pkg> = BTreeMap::new();
    let mut name: Option<String> = None;
    let mut version: Option<String> = None;
    let mut deps: BTreeSet<String> = BTreeSet::new();
    let mut pinned: BTreeMap<String, String> = BTreeMap::new();
    let mut in_deps = false;

    let flush = |map: &mut BTreeMap<String, Pkg>,
                 name: &Option<String>,
                 version: &Option<String>,
                 deps: &BTreeSet<String>,
                 pinned: &BTreeMap<String, String>| {
        if let (Some(n), Some(v)) = (name, version) {
            let entry = map.entry(n.clone()).or_insert_with(|| Pkg {
                versions: BTreeSet::new(),
                deps: BTreeSet::new(),
                pinned: BTreeMap::new(),
            });
            entry.versions.insert(v.clone());
            entry.deps.extend(deps.iter().cloned());
            entry.pinned.extend(pinned.clone());
        }
    };

    for raw in text.lines() {
        let line = raw.trim();
        if line == "[[package]]" {
            flush(&mut map, &name, &version, &deps, &pinned);
            name = None;
            version = None;
            deps.clear();
            pinned.clear();
            in_deps = false;
        } else if let Some(rest) = line.strip_prefix("name = ") {
            name = Some(rest.trim().trim_matches('"').to_string());
            in_deps = false;
        } else if let Some(rest) = line.strip_prefix("version = ") {
            version = Some(rest.trim().trim_matches('"').to_string());
            in_deps = false;
        } else if line.starts_with("dependencies = [") {
            in_deps = true;
        } else if in_deps {
            if line.starts_with(']') {
                in_deps = false;
            } else {
                // Entry like: "quinn 0.11.12 registry+..."; keep the crate name.
                let dep = line.trim().trim_matches(|c| c == ',' || c == '"');
                let mut words = dep.split_whitespace();
                if let Some(first) = words.next()
                    && !first.is_empty()
                {
                    deps.insert(first.to_string());
                    if let Some(version) = words.next() {
                        pinned.insert(first.to_string(), version.to_string());
                    }
                }
            }
        } else {
            in_deps = false;
        }
    }
    flush(&mut map, &name, &version, &deps, &pinned);
    map
}

/// The shared runtime/wire/TLS surface that MUST agree across the two
/// workspaces. A full transitive closure of `mss-transport` is not usable here
/// because Cargo.lock does not mark dependency kinds, so the closure sweeps in
/// proc-macro and build-script toolchains (syn, system-deps, windows-*) that
/// legitimately differ once iced and wgpu are present on this side only. This set is
/// the transport/QUIC/TLS/async crates whose version defines on-wire behaviour;
/// `mss-transport`'s own direct dependencies (read from the lockfile) are added
/// automatically so a new direct dep is covered without editing this list.
const CRITICAL_TRANSITIVE: &[&str] = &[
    "quinn-proto",
    "quinn-udp",
    "rustls-pki-types",
    "rustls-webpki",
    "ring",
    "webpki-roots",
    "rustls-native-certs",
];

#[test]
fn transport_surface_versions_agree_across_lockfiles() {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    transport_surface_agrees(
        &manifest.join("Cargo.lock"),
        &manifest.join("../../Cargo.lock"),
    );
}

fn transport_surface_agrees(client_lock: &Path, streaming_lock: &Path) {
    assert!(
        client_lock.exists(),
        "client lockfile missing: {}",
        client_lock.display()
    );
    assert!(
        streaming_lock.exists(),
        "streaming lockfile missing: {}",
        streaming_lock.display()
    );

    let client = parse(client_lock);
    let streaming = parse(streaming_lock);
    let transport = client
        .get("mss-transport")
        .expect("mss-transport not found in the client lockfile");

    // Seed = mss-transport's own direct deps (authoritative, from the lockfile)
    // plus the curated runtime-critical transitive crates above.
    let mut surface: BTreeSet<String> = transport.deps.clone();
    surface.extend(CRITICAL_TRANSITIVE.iter().map(|s| s.to_string()));

    // The versions the transport itself uses: the one its entry names when a lock holds
    // several (the native app's text engine keeps an older `rustc-hash` beside it), else all.
    let used = |lock: &BTreeMap<String, Pkg>, name: &str| -> Option<BTreeSet<String>> {
        let pkg = lock.get(name)?;
        Some(
            match lock.get("mss-transport").and_then(|t| t.pinned.get(name)) {
                Some(version) => BTreeSet::from([version.clone()]),
                None => pkg.versions.clone(),
            },
        )
    };
    let mut mismatches = Vec::new();
    for name in &surface {
        // Only compare crates present in BOTH lockfiles; a crate one side does
        // not resolve is outside the shared surface.
        if let (Some(a), Some(b)) = (used(&client, name), used(&streaming, name))
            && a != b
        {
            mismatches.push(format!("  {name}: client {a:?} vs streaming {b:?}"));
        }
    }

    assert!(
        mismatches.is_empty(),
        "mss-transport's shared runtime surface resolves to different versions in \
         {} vs Cargo.lock.\n\
         Realign both workspaces (e.g. `cargo update -p <crate> --precise <v>`):\n{}",
        client_lock.display(),
        mismatches.join("\n")
    );
}
