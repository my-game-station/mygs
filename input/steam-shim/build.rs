//! Builds the fake Valve library the forwarding tests load and the C ABI probe the unit
//! tests load. Neither is packaged.
use std::{path::PathBuf, process::Command};

fn main() {
    // Pad reader threads run code from this library; the game must never unload it under them.
    println!("cargo:rustc-cdylib-link-arg=-Wl,-z,nodelete");
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    let compiler = cc::Build::new().get_compiler();
    // The fake Valve library (forwarding tests) and the C callers that check our struct
    // returns against the C ABI (input_tests.rs).
    for (source, library, env) in [
        ("fake", "libfake_steamclient.so", "MYGS_STEAM_SHIM_FAKE"),
        ("abi_probe", "libabi_probe.so", "MYGS_STEAM_SHIM_ABI_PROBE"),
    ] {
        let source = format!("tests/fake_real/{source}.c");
        println!("cargo:rerun-if-changed={source}");
        let built = out.join(library);
        let status = Command::new(compiler.path())
            .args(["-shared", "-fPIC", "-O1", "-Wall", "-Wextra", "-o"])
            .arg(&built)
            .arg(&source)
            .status()
            .expect("run C compiler");
        assert!(status.success(), "building {library} failed");
        println!("cargo:rustc-env={env}={}", built.display());
    }
}
