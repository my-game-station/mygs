//! Loads Valve's library once, on first use, and forwards its exports.
use std::ffi::{CStr, c_char, c_int, c_void};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::AtomicBool;

/// Valve's library for the stand-in at `own`:
/// `<runtime>/native/sdk64/steamclient.so` gives `<runtime>/linux64/steamclient.so`.
/// `own` must have its links resolved: the account HOME reaches the stand-in
/// through a `.steam/sdk64` link.
pub fn real_library_path(own: &Path) -> PathBuf {
    let dir = own.parent().unwrap_or(Path::new("/"));
    let runtime = dir.parent().and_then(Path::parent).unwrap_or(dir);
    runtime.join("linux64/steamclient.so")
}

type CreateFn = unsafe extern "C" fn(*const c_char, *mut c_int) -> *mut c_void;
// Every forwarded export takes at most six integer or pointer arguments and
// returns in rax or nothing, so on the SysV ABI this signature passes any of them
// through. The Breakpad exports take app and build ids, a Steam id, strings and
// exception info, as libsteam_api's `SteamAPI_SetMiniDumpComment` and
// `SteamAPI_WriteMiniDump` pass them.
type ExportFn = unsafe extern "C" fn(usize, usize, usize, usize, usize, usize) -> usize;

const EXPORTS: [&CStr; 12] = [
    c"Steam_BGetCallback",
    c"Steam_GetAPICallResult",
    c"Steam_FreeLastCallback",
    c"Steam_ReleaseThreadLocalMemory",
    c"Steam_IsKnownInterface",
    c"Steam_NotifyMissingInterface",
    c"Breakpad_SteamMiniDumpInit",
    c"Breakpad_SteamSetAppID",
    c"Breakpad_SteamSetSteamID",
    c"Breakpad_SteamWriteMiniDumpSetComment",
    c"Breakpad_SteamWriteMiniDumpUsingExceptionInfoWithBuildId",
    c"Breakpad_SteamSendMiniDump",
];

struct Real {
    create: Option<CreateFn>,
    exports: [Option<ExportFn>; EXPORTS.len()],
}

static REAL: OnceLock<Option<Real>> = OnceLock::new();
static NOT_LOADED: AtomicBool = AtomicBool::new(false);
static NO_CREATE: AtomicBool = AtomicBool::new(false);

fn real() -> Option<&'static Real> {
    REAL.get_or_init(load).as_ref()
}

fn load() -> Option<Real> {
    let Some(own) = own_path() else {
        crate::log_once(&NOT_LOADED, "own path unknown, Valve's library not loaded");
        return None;
    };
    let mut path = real_library_path(&own).into_os_string().as_bytes().to_vec();
    path.push(0);
    // RTLD_LOCAL keeps Valve's symbols from replacing anything else in the game.
    let handle = unsafe { libc::dlopen(path.as_ptr().cast(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
    if handle.is_null() {
        crate::log_once(&NOT_LOADED, "Valve's library did not load");
        return None;
    }
    let find = |name: &CStr| {
        let symbol = unsafe { libc::dlsym(handle, name.as_ptr()) };
        (!symbol.is_null()).then_some(symbol)
    };
    let create = find(c"CreateInterface")
        .map(|s| unsafe { std::mem::transmute::<*mut c_void, CreateFn>(s) });
    if create.is_none() {
        crate::log_once(&NO_CREATE, "Valve's library has no CreateInterface");
    }
    Some(Real {
        create,
        exports: EXPORTS.map(|name| {
            find(name).map(|s| unsafe { std::mem::transmute::<*mut c_void, ExportFn>(s) })
        }),
    })
}

/// The stand-in's own file, links resolved.
pub(crate) fn own_path() -> Option<PathBuf> {
    let mut info: libc::Dl_info = unsafe { std::mem::zeroed() };
    let found = unsafe { libc::dladdr(real_library_path as *const c_void, &mut info) };
    if found == 0 || info.dli_fname.is_null() {
        return None;
    }
    let raw = Path::new(std::ffi::OsStr::from_bytes(
        unsafe { CStr::from_ptr(info.dli_fname) }.to_bytes(),
    ));
    // Resolve the directory only: a stand-in that is itself a link still finds
    // Valve's library beside the directory it was installed in.
    let resolved = raw
        .parent()
        .zip(raw.file_name())
        .and_then(|(dir, file)| std::fs::canonicalize(dir).ok().map(|d| d.join(file)));
    Some(resolved.unwrap_or_else(|| raw.to_path_buf()))
}

/// Valve's `CreateInterface`, with `SteamClient` objects wrapped. Null, like a
/// missing library, when Valve's library is not there.
///
/// # Safety
/// `name` is null or a NUL-terminated string; `rc` is null or writable.
#[unsafe(no_mangle)]
#[allow(non_snake_case)]
pub unsafe extern "C" fn CreateInterface(name: *const c_char, rc: *mut c_int) -> *mut c_void {
    let Some(create) = real().and_then(|r| r.create) else {
        if !rc.is_null() {
            unsafe { *rc = 1 };
        }
        return std::ptr::null_mut();
    };
    let object = unsafe { create(name, rc) };
    if name.is_null() || object.is_null() {
        return object;
    }
    crate::client::wrap(unsafe { CStr::from_ptr(name) }, object)
}

macro_rules! forward {
    ($($index:literal $name:ident),* $(,)?) => {$(
        /// Forwarded unchanged to Valve's export; 0 when it is missing.
        ///
        /// # Safety
        /// The arguments of Valve's export of this name.
        #[unsafe(no_mangle)]
        #[allow(non_snake_case)]
        pub unsafe extern "C" fn $name(
            a: usize, b: usize, c: usize, d: usize, e: usize, f: usize,
        ) -> usize {
            match real().and_then(|r| r.exports[$index]) {
                Some(export) => unsafe { export(a, b, c, d, e, f) },
                None => 0,
            }
        }
    )*};
}

forward! {
    0 Steam_BGetCallback,
    1 Steam_GetAPICallResult,
    2 Steam_FreeLastCallback,
    3 Steam_ReleaseThreadLocalMemory,
    4 Steam_IsKnownInterface,
    5 Steam_NotifyMissingInterface,
    6 Breakpad_SteamMiniDumpInit,
    7 Breakpad_SteamSetAppID,
    8 Breakpad_SteamSetSteamID,
    9 Breakpad_SteamWriteMiniDumpSetComment,
    10 Breakpad_SteamWriteMiniDumpUsingExceptionInfoWithBuildId,
    11 Breakpad_SteamSendMiniDump,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn real_library_is_two_up_in_linux64() {
        assert_eq!(
            real_library_path(Path::new("/r/native/sdk64/steamclient.so")),
            Path::new("/r/linux64/steamclient.so")
        );
    }
}
