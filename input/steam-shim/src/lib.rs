//! MyGS's `steamclient.so` stand-in. It sits at `<runtime>/native/sdk64/`,
//! forwards everything to Valve's `<runtime>/linux64/steamclient.so`, and
//! answers only the Steam Input interfaces (`SteamInput*`, `SteamController*`)
//! from [`input::process`]. 64-bit Linux only (Itanium C++ ABI).

#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
compile_error!("the Steam stand-in is 64-bit Linux only");

pub mod abi;
pub mod actions;
mod client;
mod controller;
mod feedback;
mod forward;
pub mod glyphs;
pub mod input;
pub mod origins;
pub mod pads;
mod rumble;
pub mod seats;

use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};

pub use forward::real_library_path;

/// One line on stderr per event kind for the life of the process.
fn log_once(flag: &AtomicBool, message: &str) {
    if !flag.swap(true, Ordering::Relaxed) {
        log(message);
    }
}

/// One line on stderr.
fn log(message: &str) {
    // Never eprintln!: a failed write would panic inside an extern "C" frame and abort the game.
    let _ = writeln!(std::io::stderr(), "mygs-steam-shim: {message}");
}
