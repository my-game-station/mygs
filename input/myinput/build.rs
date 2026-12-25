fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("linux") {
        return;
    }
    println!("cargo:rerun-if-changed=native/isolated_ei.c");
    let library = pkg_config::Config::new()
        .atleast_version("1.0")
        .probe("libei-1.0")
        .expect("Linux input requires libei development headers");
    let mut build = cc::Build::new();
    build.file("native/isolated_ei.c");
    for directory in library.include_paths {
        build.include(directory);
    }
    build.warnings(true).compile("mygs_isolated_ei");
}
