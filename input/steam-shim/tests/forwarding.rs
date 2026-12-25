//! Loads the built stand-in from a runtime layout beside a fake Valve library
//! (`tests/fake_real/fake.c`) and checks what it forwards and what it answers.
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::{Path, PathBuf};

type Export = unsafe extern "C" fn(usize) -> usize;
type CreateInterface = unsafe extern "C" fn(*const c_char, *mut c_int) -> *mut c_void;
type Slot = unsafe extern "C" fn(*mut c_void, isize, isize, *const c_char) -> isize;

/// The cdylib cargo built for this test run. Cargo's build directory keeps one
/// `<unit>/out/` per unit (`build/mygs-steam-shim/<hash>/out/`) and the older
/// layout keeps `deps/`; the newest copy is the one built for this run.
fn built_shim() -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    let out = exe.parent().unwrap();
    let mut found: Vec<PathBuf> = std::fs::read_dir(out.join("../.."))
        .into_iter()
        .flatten()
        .flatten()
        .map(|unit| unit.path().join("out/libsteamclient.so"))
        .chain([out.join("libsteamclient.so")])
        .filter(|p| p.exists())
        .collect();
    found.sort_by_key(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok());
    found.pop().expect("libsteamclient.so built for this test")
}

/// `<root>/runtime/native/sdk64/steamclient.so`, with the fake as
/// `<root>/runtime/linux64/steamclient.so` when `with_real`, reached through a
/// `<root>/home/.steam/sdk64` link as the account HOME reaches it. Returns the
/// path to load.
fn runtime(test: &str, with_real: bool) -> PathBuf {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(test);
    let _ = std::fs::remove_dir_all(&root);
    let sdk64 = root.join("runtime/native/sdk64");
    std::fs::create_dir_all(&sdk64).unwrap();
    std::fs::copy(built_shim(), sdk64.join("steamclient.so")).unwrap();
    if with_real {
        std::fs::create_dir_all(root.join("runtime/linux64")).unwrap();
        std::fs::copy(
            env!("MYGS_STEAM_SHIM_FAKE"),
            root.join("runtime/linux64/steamclient.so"),
        )
        .unwrap();
    }
    std::fs::create_dir_all(root.join("home/.steam")).unwrap();
    std::os::unix::fs::symlink(&sdk64, root.join("home/.steam/sdk64")).unwrap();
    root.join("home/.steam/sdk64/steamclient.so")
}

fn open(path: &Path) -> *mut c_void {
    let path = CString::new(path.as_os_str().as_encoded_bytes()).unwrap();
    let handle = unsafe { libc::dlopen(path.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
    assert!(!handle.is_null(), "{:?}", unsafe {
        CStr::from_ptr(libc::dlerror())
    });
    handle
}

fn symbol(handle: *mut c_void, name: &str) -> *mut c_void {
    let name = CString::new(name).unwrap();
    let found = unsafe { libc::dlsym(handle, name.as_ptr()) };
    assert!(!found.is_null(), "{name:?} exported");
    found
}

fn create(handle: *mut c_void, name: &CStr) -> *mut c_void {
    let create: CreateInterface = unsafe { std::mem::transmute(symbol(handle, "CreateInterface")) };
    let mut rc = -1;
    unsafe { create(name.as_ptr(), &mut rc) }
}

fn call_slot(object: *mut c_void, index: usize, name: &CStr) -> isize {
    unsafe {
        let vtable = *object.cast::<*const Slot>();
        (*vtable.add(index))(object, 1, 2, name.as_ptr())
    }
}

#[test]
fn forwards_every_export() {
    let shim = open(&runtime("forwards_every_export", true));
    let probe = c"Probe001";
    assert_eq!(create(shim, probe), probe.as_ptr() as *mut c_void);
    for (name, sentinel) in [
        ("Steam_BGetCallback", 7),
        ("Steam_GetAPICallResult", 2),
        ("Steam_FreeLastCallback", 3),
        ("Steam_ReleaseThreadLocalMemory", 4),
        ("Steam_IsKnownInterface", 5),
        ("Steam_NotifyMissingInterface", 6),
        ("Breakpad_SteamMiniDumpInit", 8),
        ("Breakpad_SteamSetAppID", 9),
        ("Breakpad_SteamSetSteamID", 10),
        ("Breakpad_SteamWriteMiniDumpSetComment", 11),
        (
            "Breakpad_SteamWriteMiniDumpUsingExceptionInfoWithBuildId",
            12,
        ),
        ("Breakpad_SteamSendMiniDump", 13),
    ] {
        let export: Export = unsafe { std::mem::transmute(symbol(shim, name)) };
        assert_eq!(unsafe { export(9) }, sentinel * 100 + 9, "{name}");
    }
}

/// Every Breakpad export of the installed Valve library is one the stand-in forwards.
#[test]
#[ignore = "steam runtime"]
fn forwards_every_breakpad_export_of_valves_library() {
    let valve = Path::new(&std::env::var_os("HOME").unwrap())
        .join(".local/share/mygs/steam/runtime/linux64/steamclient.so");
    let listed = std::process::Command::new("nm")
        .args(["-D", "--defined-only"])
        .arg(&valve)
        .output()
        .unwrap();
    assert!(listed.status.success());
    let theirs: Vec<String> = String::from_utf8_lossy(&listed.stdout)
        .lines()
        .filter_map(|line| line.split_whitespace().nth(2))
        .filter(|name| name.starts_with("Breakpad_"))
        .map(str::to_owned)
        .collect();
    assert!(!theirs.is_empty());
    let shim = open(&runtime("forwards_every_breakpad_export", false));
    for name in theirs {
        symbol(shim, &name);
    }
}

#[test]
fn wraps_only_input_interfaces() {
    let shim = open(&runtime("wraps_only_input_interfaces", true));
    let client = create(shim, c"SteamClient020");
    assert!(!client.is_null());

    let user = c"SteamUser023";
    assert_eq!(call_slot(client, 12, user), user.as_ptr() as isize);
    let input = c"SteamInput006";
    let answered = call_slot(client, 12, input);
    assert_ne!(answered, input.as_ptr() as isize);
    assert_ne!(answered, 0);
    let controller = c"SteamController008";
    assert_ne!(
        call_slot(client, 12, controller),
        controller.as_ptr() as isize
    );
    // GetISteamController (26) and GetISteamInput (38) never reach Valve's.
    assert_ne!(call_slot(client, 26, controller), 126);
    assert_ne!(call_slot(client, 38, input), 138);
    // A version the stand-in does not declare goes to Valve's library, never null.
    for name in [c"SteamInput003", c"SteamInput099", c"SteamController002"] {
        assert_eq!(
            call_slot(client, 12, name),
            name.as_ptr() as isize,
            "{name:?}"
        );
    }
    assert_eq!(call_slot(client, 26, c"SteamController002"), 126);
    assert_eq!(call_slot(client, 38, c"SteamInput003"), 138);
    // Every other slot reaches the real object with the real `this`.
    for slot in (0..42).filter(|s| ![12, 26, 38].contains(s)) {
        assert_eq!(
            call_slot(client, slot, user),
            100 + slot as isize,
            "slot {slot}"
        );
    }

    assert_eq!(
        create(shim, c"SteamClient020"),
        client,
        "one wrapper per object"
    );
    // A version we do not know passes through unwrapped.
    let unknown = create(shim, c"SteamClient099");
    assert_ne!(unknown, client);
    assert_eq!(call_slot(unknown, 26, controller), 126);
}

#[test]
fn finds_real_library_beside_a_linked_stand_in() {
    // The stand-in file itself is a link to a copy elsewhere.
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("linked_stand_in");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("elsewhere")).unwrap();
    std::fs::create_dir_all(root.join("runtime/native/sdk64")).unwrap();
    std::fs::create_dir_all(root.join("runtime/linux64")).unwrap();
    std::fs::copy(built_shim(), root.join("elsewhere/steamclient.so")).unwrap();
    std::os::unix::fs::symlink(
        root.join("elsewhere/steamclient.so"),
        root.join("runtime/native/sdk64/steamclient.so"),
    )
    .unwrap();
    std::fs::copy(
        env!("MYGS_STEAM_SHIM_FAKE"),
        root.join("runtime/linux64/steamclient.so"),
    )
    .unwrap();
    let shim = open(&root.join("runtime/native/sdk64/steamclient.so"));
    let client = create(shim, c"SteamClient020");
    assert!(!client.is_null());
    assert_eq!(call_slot(client, 0, c"SteamUser023"), 100);
}

#[test]
fn missing_real_library_returns_null() {
    let shim = open(&runtime("missing_real_library_returns_null", false));
    assert!(create(shim, c"SteamClient020").is_null());
    let export: Export = unsafe { std::mem::transmute(symbol(shim, "Steam_BGetCallback")) };
    assert_eq!(unsafe { export(1) }, 0);
}
