//! The signed-in Steam account's avatar. The helper reports the persona avatar hash; the
//! host downloads the picture once from Steam's public avatar host, keeps it under the
//! MyGS Steam state folder and hands it to the app as a `data:` URL, so the app never
//! loads a remote address.
use anyhow::{Result, ensure};
use std::{
    collections::HashSet,
    fs,
    io::{Read, Write},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Mutex,
};

/// Steam's full avatars are 184 px JPEGs of a few kilobytes.
const LIMIT: u64 = 1024 * 1024;
const DIRECTORY: &str = "avatar";

/// 40 lowercase hex characters; the all-zero default avatar is no picture.
pub fn valid_hash(hash: &str) -> bool {
    hash.len() == 40
        && hash
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        && !hash.bytes().all(|b| b == b'0')
}

fn jpeg(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0xff, 0xd8, 0xff]) && bytes.len() as u64 <= LIMIT
}

fn file(root: &Path, hash: &str) -> PathBuf {
    root.join(DIRECTORY).join(format!("{hash}.jpg"))
}

/// The cached picture, when it is a regular private file holding a JPEG.
pub fn cached(root: &Path, hash: &str) -> Option<Vec<u8>> {
    if !valid_hash(hash) {
        return None;
    }
    let path = file(root, hash);
    let metadata = fs::symlink_metadata(&path).ok()?;
    if !metadata.is_file() || metadata.len() > LIMIT {
        return None;
    }
    let mut bytes = Vec::new();
    fs::File::open(&path)
        .ok()?
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    jpeg(&bytes).then_some(bytes)
}

/// Keep `bytes` as the only cached avatar.
pub fn store(root: &Path, hash: &str, bytes: &[u8]) -> Result<()> {
    ensure!(valid_hash(hash) && jpeg(bytes), "Invalid Steam avatar");
    let directory = root.join(DIRECTORY);
    fs::create_dir_all(&directory)?;
    let metadata = fs::symlink_metadata(&directory)?;
    ensure!(
        metadata.is_dir() && !metadata.file_type().is_symlink(),
        "Unsafe Steam avatar folder"
    );
    fs::set_permissions(&directory, fs::Permissions::from_mode(0o700))?;
    let mut temp = tempfile::NamedTempFile::new_in(&directory)?;
    temp.as_file()
        .set_permissions(fs::Permissions::from_mode(0o600))?;
    temp.write_all(bytes)?;
    let kept = file(root, hash);
    temp.persist(&kept)?;
    for entry in fs::read_dir(&directory)?.flatten() {
        if entry.path() != kept {
            let _ = fs::remove_file(entry.path());
        }
    }
    Ok(())
}

/// Names the account the cached picture is of (`log::account` of its Steam id).
const OWNER: &str = "account";

/// Note that the cached picture is `account`'s, for `kept`.
pub fn claim(root: &Path, account: &str) {
    let path = root.join(DIRECTORY).join(OWNER);
    if fs::read_to_string(&path).is_ok_and(|kept| kept == account) {
        return;
    }
    let write = || -> Result<()> {
        let mut temp = tempfile::NamedTempFile::new_in(root.join(DIRECTORY))?;
        temp.as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))?;
        temp.write_all(account.as_bytes())?;
        temp.persist(&path)?;
        Ok(())
    };
    if let Err(error) = write() {
        mygs_library::log::line("steam", &format!("avatar's account not kept: {error:#}"));
    }
}

/// The picture cached for `account`, while Steam has not said which one is current: at the
/// start, offline, or while a new one downloads.
pub fn kept(root: &Path, account: &str) -> Option<String> {
    let directory = root.join(DIRECTORY);
    if fs::read_to_string(directory.join(OWNER)).ok()? != account {
        return None;
    }
    fs::read_dir(&directory).ok()?.flatten().find_map(|entry| {
        let name = entry.file_name();
        cached(root, name.to_str()?.strip_suffix(".jpg")?).map(|bytes| encode(&bytes))
    })
}

/// Drop the cached avatar, for example after signing out. The next sign-in downloads it
/// again in the same host run.
pub fn forget(root: &Path) {
    // Held across the removal: a download still running cannot store after this.
    let mut tried = TRIED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(tried) = tried.as_mut() {
        tried.retain(|(tried_root, _)| tried_root != root);
    }
    let directory = root.join(DIRECTORY);
    if fs::symlink_metadata(&directory).is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink()) {
        let _ = fs::remove_dir_all(directory);
    }
}

/// Download the full-size avatar from Steam's public avatar host, with no credentials.
pub fn download(hash: &str) -> Option<Vec<u8>> {
    if !valid_hash(hash) {
        return None;
    }
    let url = format!("https://avatars.steamstatic.com/{hash}_full.jpg");
    let mut child = Command::new("curl")
        // -q ignores ~/.curlrc; omitting --location prevents redirect escapes.
        .args([
            "-q",
            "--fail",
            "--silent",
            "--globoff",
            "--proto",
            "=https",
            "--connect-timeout",
            "3",
            "--max-time",
            "6",
            "--max-filesize",
            &LIMIT.to_string(),
            "--",
            &url,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut bytes = Vec::new();
    let read = child.stdout.take()?.take(LIMIT + 1).read_to_end(&mut bytes);
    if read.is_err() || bytes.len() as u64 > LIMIT {
        let _ = child.kill();
        let _ = child.wait();
        return None;
    }
    (child.wait().ok()?.success() && jpeg(&bytes)).then_some(bytes)
}

/// Downloads already started (or tried) in this host run, per Steam state root, so a slow
/// or failing avatar host is not asked again on every status request.
static TRIED: Mutex<Option<HashSet<(PathBuf, String)>>> = Mutex::new(None);

/// Work handed to the blocking pool; status never waits for it.
pub type Job = Box<dyn FnOnce() + Send + 'static>;

/// The avatar for a status reply: the cached copy as a `data:` URL, or nothing yet. When
/// nothing is cached, one download per hash and run is handed to `spawn` without waiting;
/// a later status finds the picture in the cache.
pub fn status_url<F>(root: &Path, hash: &str, fetch: F, spawn: impl FnOnce(Job)) -> Option<String>
where
    F: FnOnce(&str) -> Option<Vec<u8>> + Send + 'static,
{
    if !valid_hash(hash) {
        return None;
    }
    if let Some(bytes) = cached(root, hash) {
        return Some(encode(&bytes));
    }
    let claimed = TRIED
        .lock()
        .ok()?
        .get_or_insert_with(HashSet::new)
        .insert((root.to_path_buf(), hash.to_owned()));
    if claimed {
        let (root, hash) = (root.to_path_buf(), hash.to_owned());
        spawn(Box::new(move || {
            let Some(bytes) = fetch(&hash).filter(|bytes| jpeg(bytes)) else {
                return;
            };
            // Store only while the claim stands: a sign-out (`forget`) since the claim
            // removed it, and the picture is discarded. The lock orders this with `forget`.
            let tried = TRIED
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if tried
                .as_ref()
                .is_some_and(|tried| tried.contains(&(root.clone(), hash.clone())))
            {
                let _ = store(&root, &hash, &bytes);
            }
        }));
    }
    None
}

fn encode(bytes: &[u8]) -> String {
    format!("data:image/jpeg;base64,{}", base64(bytes))
}

fn base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        for (i, shift) in [18, 12, 6, 0].into_iter().enumerate() {
            out.push(if i <= chunk.len() {
                TABLE[(n >> shift & 63) as usize] as char
            } else {
                '='
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const HASH: &str = "0123456789abcdef0123456789abcdef01234567";
    const PICTURE: &[u8] = &[0xff, 0xd8, 0xff, 0xe0, 1, 2, 3];

    #[test]
    fn hashes_are_forty_lowercase_hex_and_never_the_default() {
        assert!(valid_hash(HASH));
        assert!(!valid_hash(&"0".repeat(40)));
        assert!(!valid_hash(&HASH.to_uppercase()));
        assert!(!valid_hash(&HASH[1..]));
        assert!(!valid_hash("../../../../etc/passwd/0123456789abcdef01"));
    }

    #[test]
    fn base64_matches_the_standard_alphabet_and_padding() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(&[0xff, 0xfe, 0xfd, 0xfc]), "//79/A==");
    }

    /// Runs the detached download at once, as the blocking pool eventually does.
    fn now(job: Job) {
        job();
    }

    #[test]
    fn the_avatar_is_downloaded_once_then_served_from_the_cache() {
        let root = tempfile::tempdir().unwrap();
        let fetched = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = fetched.clone();
        // The first status has no picture yet; the download runs on its own.
        let first = status_url(
            root.path(),
            HASH,
            move |hash| {
                assert_eq!(hash, HASH);
                count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Some(PICTURE.to_vec())
            },
            now,
        );
        assert_eq!(first, None);
        assert_eq!(cached(root.path(), HASH).as_deref(), Some(PICTURE));
        let mode = fs::metadata(root.path().join("avatar/".to_owned() + HASH + ".jpg"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
        let count = fetched.clone();
        let second = status_url(
            root.path(),
            HASH,
            move |_| {
                count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                None
            },
            now,
        );
        assert_eq!(
            second.as_deref(),
            Some("data:image/jpeg;base64,/9j/4AECAw==")
        );
        assert_eq!(fetched.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[test]
    fn status_returns_at_once_while_the_download_is_slow() {
        let root = tempfile::tempdir().unwrap();
        let hash = "3123456789abcdef0123456789abcdef01234567";
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let started = std::time::Instant::now();
        let url = status_url(
            root.path(),
            hash,
            |_| {
                std::thread::sleep(std::time::Duration::from_millis(1500));
                Some(PICTURE.to_vec())
            },
            move |job| {
                std::thread::spawn(move || {
                    job();
                    let _ = done_tx.send(());
                });
            },
        );
        assert_eq!(url, None);
        assert!(started.elapsed() < std::time::Duration::from_millis(200));
        // A second status while it downloads does not start another download.
        assert_eq!(
            status_url(root.path(), hash, |_| panic!("fetched twice"), now),
            None
        );
        done_rx.recv().unwrap();
        assert!(status_url(root.path(), hash, |_| None, now).is_some());
    }

    #[test]
    fn a_failed_or_non_jpeg_download_is_not_retried_or_cached() {
        let root = tempfile::tempdir().unwrap();
        let hash = "1123456789abcdef0123456789abcdef01234567";
        assert_eq!(
            status_url(root.path(), hash, |_| Some(b"<html>".to_vec()), now),
            None
        );
        assert!(!root.path().join("avatar").exists());
        assert_eq!(
            status_url(root.path(), hash, |_| panic!("retried"), now),
            None
        );
    }

    #[test]
    fn the_kept_picture_is_only_its_own_accounts_and_goes_with_a_sign_out() {
        let root = tempfile::tempdir().unwrap();
        assert_eq!(kept(root.path(), "a"), None);
        store(root.path(), HASH, PICTURE).unwrap();
        assert_eq!(kept(root.path(), "a"), None, "whose it is is not known yet");
        claim(root.path(), "a");
        assert_eq!(kept(root.path(), "a"), Some(encode(PICTURE)));
        assert_eq!(kept(root.path(), "b"), None);
        // A new picture is another one until its account is noted again.
        let other = "5123456789abcdef0123456789abcdef01234567";
        store(root.path(), other, PICTURE).unwrap();
        assert_eq!(kept(root.path(), "a"), None);
        claim(root.path(), "a");
        forget(root.path());
        assert_eq!(kept(root.path(), "a"), None);
    }

    #[test]
    fn signing_out_and_in_again_fetches_the_avatar_again() {
        let root = tempfile::tempdir().unwrap();
        let hash = "4123456789abcdef0123456789abcdef01234567";
        assert_eq!(
            status_url(root.path(), hash, |_| Some(PICTURE.to_vec()), now),
            None
        );
        assert!(status_url(root.path(), hash, |_| None, now).is_some());
        forget(root.path());
        let fetched = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = fetched.clone();
        status_url(
            root.path(),
            hash,
            move |_| {
                flag.store(true, std::sync::atomic::Ordering::SeqCst);
                Some(PICTURE.to_vec())
            },
            now,
        );
        assert!(fetched.load(std::sync::atomic::Ordering::SeqCst));
        assert!(status_url(root.path(), hash, |_| None, now).is_some());
    }

    #[test]
    fn a_download_that_finishes_after_sign_out_is_discarded() {
        let root = tempfile::tempdir().unwrap();
        let hash = "5123456789abcdef0123456789abcdef01234567";
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        assert_eq!(
            status_url(
                root.path(),
                hash,
                move |_| {
                    release_rx.recv().unwrap();
                    Some(PICTURE.to_vec())
                },
                move |job| {
                    std::thread::spawn(move || {
                        job();
                        let _ = done_tx.send(());
                    });
                },
            ),
            None
        );
        forget(root.path());
        release_tx.send(()).unwrap();
        done_rx.recv().unwrap();
        assert!(cached(root.path(), hash).is_none());
        assert!(!root.path().join("avatar").exists());
    }

    #[test]
    fn a_new_avatar_replaces_the_old_one_and_sign_out_forgets_it() {
        let root = tempfile::tempdir().unwrap();
        let other = "2123456789abcdef0123456789abcdef01234567";
        store(root.path(), HASH, PICTURE).unwrap();
        store(root.path(), other, PICTURE).unwrap();
        assert!(cached(root.path(), HASH).is_none());
        assert!(cached(root.path(), other).is_some());
        forget(root.path());
        assert!(!root.path().join("avatar").exists());
    }

    #[test]
    fn a_symlinked_cache_file_is_ignored() {
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("elsewhere.jpg");
        fs::write(&target, PICTURE).unwrap();
        fs::create_dir(root.path().join("avatar")).unwrap();
        std::os::unix::fs::symlink(
            &target,
            root.path().join("avatar").join(format!("{HASH}.jpg")),
        )
        .unwrap();
        assert!(cached(root.path(), HASH).is_none());
    }
}
