//! Included by every test program of a store: its home and XDG directories are a temporary tree
//! before the first test runs. A store takes them deep inside `mygs-runners` and its own
//! crate, so one test that forgot to say so would write in the owner's real folders.
use mygs_library::home;

extern "C" fn before_main() {
    // A child of a pinned test keeps its parent's tree.
    if std::env::var_os(home::PIN_VARIABLE).is_none() {
        let base = tempfile::Builder::new()
            .prefix("mygs-hermetic-")
            .tempdir()
            .unwrap();
        home::pin(&base.keep().canonicalize().unwrap()).unwrap();
    }
}

/// Run by the loader before `main`: no test can come first.
#[used]
#[unsafe(link_section = ".init_array")]
static BEFORE_MAIN: extern "C" fn() = before_main;

#[test]
fn no_path_of_these_tests_is_in_the_real_home() {
    let base = home::base().expect("these tests run in the real home");
    let dirs = home::get();
    for dir in [
        &dirs.home,
        &dirs.config,
        &dirs.data,
        &dirs.cache,
        &dirs.runtime,
    ] {
        assert!(dir.as_ref().unwrap().starts_with(base), "{dir:?}");
    }
}
