//! The data folder. nile keeps its files in `nile/` (it gets the data folder as
//! `NILE_CONFIG_PATH`): `library.json`, `installed.json`, and its session
//! (`current_user.json` and one `<hash>.enc`), which is there only while nile runs.
//! MyGS adds `account.json` (the signed-in account, no secret), `titles.json` (the titles of
//! installed games kept over a sign-out) and `partial/<game>` (a download in progress).
//! Folders are 0700 and MyGS's files 0600, written atomically with a version field; links are
//! refused.
use anyhow::{Context, Result, ensure};
use serde_json::{Map, Value, json};
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub(crate) const VERSION: u64 = 1;
const LIMIT: u64 = 32 * 1024 * 1024;
static TEMP_ID: AtomicU64 = AtomicU64::new(0);

/// A private folder: created 0700, never a link.
pub(crate) fn private_dir(path: &Path) -> Result<()> {
    ensure!(path.is_absolute(), "Amazon data folder must be absolute");
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
        .context("Could not create the Amazon data folder")?;
    let meta = fs::symlink_metadata(path)?;
    ensure!(
        meta.is_dir() && !meta.file_type().is_symlink(),
        "Amazon data folder must not be a link"
    );
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    Ok(())
}

/// A regular file's bytes, never through a link; `None` when missing or refused.
pub(crate) fn read_bytes(path: &Path) -> Option<Vec<u8>> {
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(path)
        .ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > LIMIT {
        return None;
    }
    let mut bytes = Vec::new();
    Read::by_ref(&mut file)
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    Some(bytes)
}

pub(crate) fn read(path: &Path) -> Option<Value> {
    serde_json::from_slice(&read_bytes(path)?).ok()
}

/// Writes atomically at 0600 in a private folder.
pub(crate) fn write_bytes(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path.parent().context("Amazon file has no folder")?;
    private_dir(parent)?;
    let tmp = parent.join(format!(
        ".mygs-{}-{}.tmp",
        std::process::id(),
        TEMP_ID.fetch_add(1, Ordering::Relaxed)
    ));
    let result = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result.context("Could not write an Amazon file")
}

pub(crate) fn write(path: &Path, value: &Value) -> Result<()> {
    write_bytes(path, value.to_string().as_bytes())
}

/// The data folder's layout.
#[derive(Clone)]
pub(crate) struct Data(pub PathBuf);

impl Data {
    pub fn root(&self) -> &Path {
        &self.0
    }
    pub fn nile_dir(&self) -> PathBuf {
        self.0.join("nile")
    }
    pub fn nile(&self, file: &str) -> PathBuf {
        self.nile_dir().join(file)
    }
    pub fn account_path(&self) -> PathBuf {
        self.0.join("account.json")
    }
    pub fn titles_path(&self) -> PathBuf {
        self.0.join("titles.json")
    }
    pub fn partial_dir(&self) -> PathBuf {
        self.0.join("partial")
    }
    /// The marker a download writes before nile starts: only a folder it names is ever
    /// removed, so a folder no download of MyGS started is never deleted.
    pub fn partial(&self, game: &str) -> PathBuf {
        self.partial_dir().join(game)
    }

    /// The signed-in account (`version`, `account` hash, `name`); `None` when signed out.
    pub fn account(&self) -> Option<Value> {
        read(&self.account_path()).filter(|a| a["account"].is_string())
    }

    /// `account.json` can be read, but names no account. A file that cannot be read is an error.
    pub fn account_damaged(&self) -> Result<bool> {
        let path = self.account_path();
        if fs::symlink_metadata(&path).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) {
            return Ok(false);
        }
        ensure!(
            read_bytes(&path).is_some(),
            "The Amazon account file is unreadable"
        );
        Ok(self.account().is_none())
    }

    /// nile's entitlements, each with a `product`.
    pub fn library(&self) -> Option<Vec<Value>> {
        match read(&self.nile("library.json")) {
            Some(Value::Array(games)) => Some(games),
            _ => None,
        }
    }

    /// nile's installed games by id: `version`, `path`, `size`. Not one uninstalled since.
    pub fn installed(&self) -> Map<String, Value> {
        let mut out = Map::new();
        if let Some(Value::Array(games)) = read(&self.nile("installed.json")) {
            for game in games {
                if let Some(id) = game["id"].as_str()
                    && !self.is_forgotten(id)
                {
                    out.insert(id.to_owned(), game.clone());
                }
            }
        }
        out
    }

    pub fn record(&self, game: &str) -> Option<Value> {
        self.installed().remove(game)
    }

    /// The kept title of an installed game. The extension wrote the titles without a version.
    pub fn title(&self, game: &str) -> Option<String> {
        let file = read(&self.titles_path())?;
        let titles = if file.get("version").is_some() {
            &file["titles"]
        } else {
            &file
        };
        titles[game].as_str().map(str::to_owned)
    }

    pub fn keep_titles(&self, titles: Map<String, Value>) -> Result<()> {
        write(
            &self.titles_path(),
            &json!({"version": VERSION, "titles": titles}),
        )
    }

    /// The game folder a partial download started, from its marker.
    pub fn partial_path(&self, game: &str) -> Option<PathBuf> {
        read(&self.partial(game))?["path"]
            .as_str()
            .map(PathBuf::from)
    }

    /// nile's session files: `current_user.json` and the account's `.enc` file.
    pub fn session_names(&self) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(self.nile_dir())
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| session_name(n))
            .collect();
        names.sort();
        names
    }

    pub fn drop_session(&self) {
        for name in self.session_names() {
            let _ = fs::remove_file(self.nile(&name));
        }
    }

    /// nile writes with its own umask: its regular files are made 0600 after each run.
    pub fn secure_nile(&self) {
        for entry in fs::read_dir(self.nile_dir())
            .into_iter()
            .flatten()
            .flatten()
        {
            if entry.file_type().is_ok_and(|t| t.is_file()) {
                let _ = fs::set_permissions(entry.path(), fs::Permissions::from_mode(0o600));
            }
        }
    }
}

pub(crate) fn session_name(name: &str) -> bool {
    (name == "current_user.json" || name.ends_with(".enc"))
        && !name.starts_with('.')
        && !name.contains('/')
}

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Base64, not hex: the Secret Service keeps at most 8 KiB and nile's .enc file is about 4.5 KB.
pub(crate) fn encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, b)| n | (*b as u32) << (16 - 8 * i));
        for i in 0..4 {
            out.push(if i <= chunk.len() {
                ALPHABET[(n >> (18 - 6 * i) & 63) as usize] as char
            } else {
                '='
            });
        }
    }
    out
}

pub(crate) fn decode(text: &str) -> Option<Vec<u8>> {
    let text = text.as_bytes();
    if !text.len().is_multiple_of(4) {
        return None;
    }
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    for (index, chunk) in text.chunks(4).enumerate() {
        let last = index + 1 == text.len() / 4;
        let pad = chunk.iter().rev().take_while(|b| **b == b'=').count();
        if pad > 2 || (pad > 0 && !last) {
            return None;
        }
        let mut n = 0u32;
        for (i, b) in chunk[..4 - pad].iter().enumerate() {
            let v = ALPHABET.iter().position(|a| a == b)? as u32;
            n |= v << (18 - 6 * i);
        }
        out.extend_from_slice(&n.to_be_bytes()[1..4 - pad]);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_round_trips_and_refuses_bad_text() {
        for len in 0..10 {
            let bytes: Vec<u8> = (0..len).map(|i| (i * 37 + 200) as u8).collect();
            assert_eq!(decode(&encode(&bytes)).unwrap(), bytes);
        }
        assert_eq!(encode(b"Man"), "TWFu");
        assert_eq!(encode(b"Ma"), "TWE=");
        assert_eq!(decode("TQ==").unwrap(), b"M");
        for bad in ["not base64!", "TQ=", "T===", "TQ==TQ=="] {
            assert_eq!(decode(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_session_copy_fits_the_secret_service() {
        let bytes: Vec<u8> = (0..4600u32).map(|i| (i * 7) as u8).collect();
        let copy =
            json!({"x.enc": encode(&bytes), "current_user.json": encode(&[b'x'; 72])}).to_string();
        assert!(
            mygs_library::secret_tool::valid_secret(&copy),
            "{}",
            copy.len()
        );
    }

    #[test]
    fn files_are_private_and_links_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let data = Data(dir.path().join("amazon"));
        data.keep_titles(Map::from_iter([("g".into(), json!("Game"))]))
            .unwrap();
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&data.titles_path()), 0o600);
        assert_eq!(mode(data.root()), 0o700);
        assert_eq!(data.title("g").as_deref(), Some("Game"));
        // The extension's titles.json had no version.
        write(&data.titles_path(), &json!({"g": "Old"})).unwrap();
        assert_eq!(data.title("g").as_deref(), Some("Old"));
        let elsewhere = dir.path().join("elsewhere.json");
        fs::write(&elsewhere, r#"{"version":1,"account":"x"}"#).unwrap();
        std::os::unix::fs::symlink(&elsewhere, data.account_path()).unwrap();
        assert!(data.account().is_none());
    }
}
