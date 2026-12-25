#[cfg(all(test, not(windows)))]
#[path = "native/hwnd/mod.rs"]
mod hwnd;
#[cfg(any(windows, test))]
mod inbox;
#[cfg(windows)]
mod native;

#[cfg(windows)]
fn main() -> std::io::Result<()> {
    native::run()
}
#[cfg(not(windows))]
fn main() {
    eprintln!("Run the Windows build in the launcher's Wine prefix.");
    std::process::exit(1);
}

// The provider tables and decoders have no COM dependency.
#[cfg(all(test, not(windows)))]
mod native {
    mod accessible2;
    mod msaa;
    mod uia;
}
