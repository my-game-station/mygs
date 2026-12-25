//! Decoder checks that passed, kept between streams: each stream is a new process and would
//! decode the test clips again before it asks for the picture. Only passes are kept, in the
//! runtime directory, which a restart of the device clears.
//!
//! The file is removed when it is read and written again when the stream ends with a decoder
//! that still works. One that fails, hangs or crashes leaves nothing: a wrong entry costs one
//! stream at most.
use anyhow::Result;
use mygs_host::operations::jobs;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

const VERSION: u32 = 1;
/// Something the machine's description misses can still change; check again after a day.
const KEEP_SECS: u64 = 24 * 60 * 60;

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
struct Memory {
    version: u32,
    /// Kernel, GPUs, their drivers and this program. Another machine's file is no memory.
    machine: String,
    /// Each passed check and when it ran, in seconds since 1970.
    passed: BTreeMap<String, u64>,
}

/// This stream's checks, until it ends.
static HELD: Mutex<Option<Memory>> = Mutex::new(None);

fn path() -> Result<PathBuf> {
    let home = mygs_library::home::get();
    Ok(home
        .runtime()?
        .join(mygs_library::layout::SOCKETS)
        .join("decoder-checks.json"))
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// Nothing when any part is unknown: then every start checks again.
fn machine() -> Option<String> {
    use std::os::unix::fs::MetadataExt;
    let gpus =
        mss_media::encoder_cache::known_fingerprint(Path::new("/"), mss_media::va_driver_version)?;
    let program = std::fs::metadata("/proc/self/exe").ok()?;
    Some(format!(
        "{gpus}|{}:{}:{}.{}",
        program.ino(),
        program.size(),
        program.mtime(),
        program.mtime_nsec()
    ))
}

/// What is remembered for this machine; an unreadable or foreign file is nothing.
fn load(path: &Path, machine: String, now: u64) -> Memory {
    let mut passed = jobs::read(path)
        .ok()
        .flatten()
        .and_then(|value| serde_json::from_value::<Memory>(value).ok())
        .filter(|memory| memory.version == VERSION && memory.machine == machine)
        .map(|memory| memory.passed)
        .unwrap_or_default();
    // A time in the future is a clock that moved: not trusted either.
    passed.retain(|_, at| now.checked_sub(*at).is_some_and(|age| age < KEEP_SECS));
    Memory {
        version: VERSION,
        machine,
        passed,
    }
}

/// Read the memory and remove its file. A file that stays could be used again: then nothing
/// is remembered.
fn take(path: &Path, machine: String, now: u64) -> Option<Memory> {
    let memory = load(path, machine, now);
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => None,
        _ => Some(memory),
    }
}

/// Write `memory` with what another stream wrote meanwhile.
fn keep(path: &Path, memory: Memory, now: u64) -> Result<()> {
    if memory.passed.is_empty() {
        return Ok(());
    }
    let mut kept = load(path, memory.machine, now);
    kept.passed.extend(memory.passed);
    jobs::persist(path, &kept)
}

/// Before the decoder checks. Blocking.
pub fn recall() {
    let (Ok(path), Some(machine)) = (path(), machine()) else {
        return;
    };
    let memory = take(&path, machine, now());
    if let Some(memory) = &memory {
        mss_player::know_passed_probes(memory.passed.keys().cloned());
    }
    *HELD.lock().unwrap() = memory;
}

/// After the decoder checks: hold the new passes until the stream ends.
pub fn checked() {
    let new = mss_player::take_passed_probes();
    if let Some(memory) = HELD.lock().unwrap().as_mut() {
        let now = now();
        memory
            .passed
            .extend(new.into_iter().map(|name| (name, now)));
    }
}

/// Lives as long as the stream plays, so every way out of it, but no crash, comes by here.
#[derive(Default)]
pub struct Stream {
    /// The decoder worked when last seen.
    pub decoding: bool,
}
impl Drop for Stream {
    fn drop(&mut self) {
        if mss_player::take_probe_doubt() {
            forget();
        } else if self.decoding {
            give_back();
        }
    }
}

/// One small write to memory-backed storage.
fn give_back() {
    let Some(memory) = HELD.lock().unwrap().take() else {
        return;
    };
    if let Err(error) = path().and_then(|path| keep(&path, memory, now())) {
        mygs_library::log::line("video", &format!("decoder checks not kept: {error:#}"));
    }
}

/// A decoder let the stream down: the next stream checks them all again.
/// shortcut: a second stream open at the same time gives back what it read before this, which
/// costs one more start; share a lock and a forget time if two streams at once become common.
pub fn forget() {
    HELD.lock().unwrap().take();
    if let Ok(path) = path() {
        let _ = std::fs::remove_file(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const START: u64 = 1_000_000;

    fn memory(machine: &str, passed: &[(&str, u64)]) -> Memory {
        Memory {
            version: VERSION,
            machine: machine.into(),
            passed: passed.iter().map(|(n, at)| ((*n).into(), *at)).collect(),
        }
    }
    fn names(path: &Path, machine: &str, now: u64) -> Vec<String> {
        load(path, machine.into(), now).passed.into_keys().collect()
    }

    #[test]
    fn a_stream_that_does_not_end_well_leaves_nothing_remembered() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("run/decoder-checks.json");
        keep(&path, memory("pc", &[("hevc", START)]), START).unwrap();

        // The first stream uses the entry and fails, hangs or crashes.
        let used = take(&path, "pc".into(), START + 1).unwrap();
        assert_eq!(used, memory("pc", &[("hevc", START)]));
        // The next one knows nothing, so its full check runs.
        let next = take(&path, "pc".into(), START + 2).unwrap();
        assert!(next.passed.is_empty());

        // One that ends well gives the entry back with the time of its check.
        keep(&path, used, START + 3).unwrap();
        assert_eq!(
            take(&path, "pc".into(), START + 4).unwrap(),
            memory("pc", &[("hevc", START)])
        );
    }

    #[test]
    fn only_this_machines_fresh_passes_in_a_sound_file_are_remembered() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("run/decoder-checks.json");
        assert!(names(&path, "pc", START).is_empty());
        keep(&path, memory("pc", &[]), START).unwrap();
        assert!(!path.exists(), "nothing passed, nothing written");
        keep(&path, memory("pc", &[("hevc", START)]), START).unwrap();
        keep(&path, memory("pc", &[("av1", START + 9)]), START + 9).unwrap();
        assert_eq!(names(&path, "pc", START + 9), ["av1", "hevc"]);
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);

        assert!(names(&path, "pc with a new driver", START + 9).is_empty());
        assert_eq!(names(&path, "pc", START + KEEP_SECS), ["av1"]);
        assert!(names(&path, "pc", START - 1).is_empty(), "the clock moved");
        for broken in [
            "{".to_owned(),
            format!(r#"{{"version":2,"machine":"pc","passed":{{"hevc":{START}}}}}"#),
            format!(r#"{{"version":1,"passed":{{"hevc":{START}}}}}"#),
        ] {
            std::fs::write(&path, broken).unwrap();
            assert!(names(&path, "pc", START).is_empty());
        }
        // A new pass replaces the broken file.
        keep(&path, memory("pc", &[("h264", START)]), START).unwrap();
        assert_eq!(names(&path, "pc", START), ["h264"]);
    }
}
