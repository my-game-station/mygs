//! The Epic token lives in the desktop Secret Service. Legendary sees it only as a
//! `user.json` in a private run directory under the Epic state folder while it runs; the
//! token Legendary leaves there is read back and kept when its expiry is newer.
use crate::files::{InvalidJson, private_dir, read_json, write_json};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    future::Future,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};
use tokio::sync::Mutex;

pub const KEYRING_MESSAGE: &str = "Unlock the desktop keyring, then retry Epic";

#[derive(Debug, Clone, Copy)]
pub struct KeyringUnavailable;
impl std::fmt::Display for KeyringUnavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(KEYRING_MESSAGE)
    }
}
impl std::error::Error for KeyringUnavailable {}

pub type VaultFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T>> + Send + 'a>>;

/// One item per Epic account (an account id hash) holding Legendary's whole `user.json`.
/// Injectable so tests never reach the owner's keyring.
pub trait EpicVault: Send + Sync {
    fn get<'a>(&'a self, account: &'a str) -> VaultFuture<'a, String>;
    fn put<'a>(&'a self, account: &'a str, secret: &'a str) -> VaultFuture<'a, ()>;
    fn remove<'a>(&'a self, account: &'a str) -> VaultFuture<'a, ()>;
    /// The items of every account, for a sign-out that cannot read which one it is.
    fn remove_all(&self) -> VaultFuture<'_, ()>;
}

pub struct SecretService;
fn attributes(account: &str) -> Vec<String> {
    ["app", "mygs", "store", "epic", "account", account]
        .into_iter()
        .map(str::to_owned)
        .collect()
}
impl EpicVault for SecretService {
    fn get<'a>(&'a self, account: &'a str) -> VaultFuture<'a, String> {
        Box::pin(async move {
            mygs_library::secret_tool::lookup(attributes(account))
                .await
                .context(KeyringUnavailable)
        })
    }
    fn put<'a>(&'a self, account: &'a str, secret: &'a str) -> VaultFuture<'a, ()> {
        Box::pin(async move {
            mygs_library::secret_tool::store("MyGS Epic account", attributes(account), secret)
                .await
                .context(KeyringUnavailable)?;
            ensure!(self.get(account).await? == secret, KeyringUnavailable);
            Ok(())
        })
    }
    fn remove<'a>(&'a self, account: &'a str) -> VaultFuture<'a, ()> {
        Box::pin(async move {
            mygs_library::secret_tool::clear(attributes(account))
                .await
                .context(KeyringUnavailable)
        })
    }
    fn remove_all(&self) -> VaultFuture<'_, ()> {
        Box::pin(async move {
            mygs_library::secret_tool::clear(
                ["app", "mygs", "store", "epic"].map(str::to_owned).into(),
            )
            .await
            .context(KeyringUnavailable)
        })
    }
}

/// `metadata.json` in the Epic root: enough for `status` without a vault read. No token.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct AccountMetadata {
    pub version: u8,
    pub account: String,
    pub display_name: Option<String>,
    /// Epic refused the stored session (invalid grant); sign in again to reconnect.
    #[serde(default)]
    pub expired: bool,
}

/// Seconds since the epoch of Epic's `expires_at` (`2026-11-12T10:00:00.000Z`, UTC).
pub(crate) fn unix_time(text: &str) -> Option<i64> {
    let n = |r: std::ops::Range<usize>| text.get(r)?.parse::<i64>().ok();
    let (y, m, d) = (n(0..4)?, n(5..7)?, n(8..10)?);
    let (hh, mm, ss) = (n(11..13)?, n(14..16)?, n(17..19)?);
    // Days from the civil date (Howard Hinnant's algorithm).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    let days = era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468;
    Some(days * 86_400 + hh * 3600 + mm * 60 + ss)
}

fn expiry(user: &Value) -> Option<i64> {
    user.get("expires_at")
        .and_then(Value::as_str)
        .and_then(unix_time)
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// Legendary refreshes when less than 10 minutes remain; refresh ahead of that, under the lock.
pub(crate) fn would_refresh(user: &Value) -> bool {
    expiry(user).is_none_or(|at| at - now() < 15 * 60)
}

fn account_of(user: &Value) -> Result<String> {
    let id = user
        .get("account_id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && s.len() <= 256)
        // The store contract code signin-rejected depends on this text (contract.rs `classify`).
        .context("Epic sign in did not complete. Request a new authorization code and retry")?;
    ensure!(
        user.get("refresh_token")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty()),
        // The store contract code signin-rejected depends on this text (contract.rs `classify`).
        "Epic sign in did not complete. Request a new authorization code and retry"
    );
    Ok(mygs_library::sha256_hex(id))
}

/// Names Legendary may create in its configuration directory; a run links them even before
/// they exist so its writes land in the shared state.
const STATE_FILES: &[&str] = &[
    "installed.json",
    "installed.json.lock",
    "assets.json",
    "entitlements.json",
    "achievements.json",
    "aliases.json",
    "version.json",
    "overlay_version.json",
    "overlay_install.json",
    "config.ini",
];
const RUN_PREFIX: &str = "run-";
static NEXT_RUN: AtomicU64 = AtomicU64::new(0);

/// A private Legendary configuration for one run: links to the shared state and, when the
/// run needs the account, `user.json`. Removed when dropped.
pub(crate) struct RunConfig {
    dir: PathBuf,
}
impl RunConfig {
    pub fn path(&self) -> &Path {
        &self.dir
    }
    /// `sync-saves` writes its save path into the installed list: this run gets a copy and a
    /// lock of its own, so MyGS's list never names a private folder, is never cut off by a
    /// stop, and two games sync at once.
    pub fn own_installed_list(&self, state: &Path) -> Result<()> {
        for name in ["installed.json", "installed.json.lock"] {
            // A lock that could not be linked is not there.
            let _ = std::fs::remove_file(self.dir.join(name));
        }
        let installed: Option<Value> = read_json(&state.join("installed.json"))?;
        write_json(
            &self.dir.join("installed.json"),
            &installed.unwrap_or_else(|| serde_json::json!({})),
        )
    }
    fn read_back(&self) -> Result<Option<Value>> {
        read_json(&self.dir.join("user.json"))
    }
}
impl Drop for RunConfig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

pub(crate) struct Accounts {
    root: PathBuf,
    runtime: PathBuf,
    vault: Arc<dyn EpicVault>,
    /// Epic refresh tokens rotate: one refresh at a time per account.
    pub refresh: Mutex<()>,
    store: Mutex<()>,
    /// The last vault access failed; `status` reports it without another vault read.
    locked: AtomicBool,
}

impl Accounts {
    pub fn new(root: PathBuf, runtime: PathBuf, vault: Arc<dyn EpicVault>) -> Self {
        Self {
            root,
            runtime,
            vault,
            refresh: Mutex::new(()),
            store: Mutex::new(()),
            locked: AtomicBool::new(false),
        }
    }

    /// Every vault failure is the keyring's: one message, and the `keyring_locked` state.
    fn vault<T>(&self, result: Result<T>) -> Result<T> {
        self.locked.store(result.is_err(), Ordering::Relaxed);
        result.context(KeyringUnavailable)
    }

    /// `signed_out`, `signed_in`, `expired` or `keyring_locked`, from metadata alone.
    pub fn state(&self) -> Result<(Option<AccountMetadata>, &'static str)> {
        let meta = self.metadata()?;
        let state = match &meta {
            _ if self.locked.load(Ordering::Relaxed) => "keyring_locked",
            None => "signed_out",
            Some(meta) if meta.expired => "expired",
            Some(_) => "signed_in",
        };
        Ok((meta, state))
    }

    pub fn mark_expired(&self) -> Result<()> {
        if let Some(mut meta) = self.metadata()? {
            meta.expired = true;
            write_json(&self.metadata_path(), &meta)?;
        }
        Ok(())
    }

    fn metadata_path(&self) -> PathBuf {
        self.root.join("metadata.json")
    }

    pub fn metadata(&self) -> Result<Option<AccountMetadata>> {
        read_json(&self.metadata_path())
    }

    /// The signed-in account's `user.json`, or none when signed out.
    pub async fn session(&self) -> Result<Option<Value>> {
        let Some(meta) = self.metadata()? else {
            return Ok(None);
        };
        let secret = self.vault(self.vault.get(&meta.account).await)?;
        serde_json::from_str(&secret)
            .map(Some)
            .map_err(|_| KeyringUnavailable.into())
    }

    /// Stores `user` when it is the signed-in account (or nobody is) and its expiry is newer
    /// than the stored one. Returns whether the vault now holds `user`.
    pub async fn keep(&self, user: &Value) -> Result<bool> {
        let account = account_of(user)?;
        let _store = self.store.lock().await;
        let meta = self.metadata()?;
        if let Some(meta) = &meta {
            if meta.account != account {
                return Ok(false);
            }
            if let Ok(current) = self.vault.get(&account).await
                && let Ok(current) = serde_json::from_str::<Value>(&current)
                && expiry(&current) >= expiry(user)
            {
                return Ok(false);
            }
        }
        let secret = serde_json::to_string(user)?;
        ensure!(
            mygs_library::secret_tool::valid_secret(&secret),
            "Epic returned an unsupported session"
        );
        self.vault(self.vault.put(&account, &secret).await)?;
        let display_name = user
            .get("displayName")
            .and_then(Value::as_str)
            .map(|s| s.chars().filter(|c| !c.is_control()).take(128).collect());
        write_json(
            &self.metadata_path(),
            &AccountMetadata {
                version: 1,
                account,
                display_name,
                expired: false,
            },
        )?;
        Ok(true)
    }

    /// Sign out: the vault item, then the metadata.
    pub async fn forget(&self) -> Result<()> {
        let _store = self.store.lock().await;
        match self.metadata() {
            Ok(Some(meta)) => self.vault(self.vault.remove(&meta.account).await)?,
            Ok(None) => {}
            // The file names no account: every item goes before it does.
            Err(error) if error.is::<InvalidJson>() => {
                self.vault(self.vault.remove_all().await)?;
            }
            Err(error) => return Err(error),
        }
        match std::fs::remove_file(self.metadata_path()) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        }
    }

    /// A private run directory for Legendary with `state` as its shared configuration.
    pub fn run_config(&self, state: &Path, user: Option<&Value>) -> Result<RunConfig> {
        private_dir(&self.runtime)?;
        for dir in ["manifests", "metadata", "tmp"] {
            private_dir(&state.join(dir))?;
        }
        let dir = self.runtime.join(format!(
            "{RUN_PREFIX}{}-{}-{}",
            std::process::id(),
            NEXT_RUN.fetch_add(1, Ordering::Relaxed),
            now()
        ));
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&dir)
            .context("Could not create a private Epic run directory")?;
        let run = RunConfig { dir };
        let mut names: Vec<_> = STATE_FILES.iter().map(|s| (*s).into()).collect();
        for entry in std::fs::read_dir(state)? {
            names.push(entry?.file_name());
        }
        names.sort();
        names.dedup();
        for name in names {
            if name == "user.json" || name == "user.json.lock" {
                continue;
            }
            if name.to_string_lossy().ends_with(".lock") {
                // Legendary opens its lock files with O_NOFOLLOW: a hard link shares the lock
                // with other runs; without one this run locks only itself.
                let shared = state.join(&name);
                let _ = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .mode(0o600)
                    .open(&shared);
                if std::fs::hard_link(&shared, run.dir.join(&name)).is_err() {
                    mygs_library::log::line("epic", "Legendary lock not shared with this run");
                }
                continue;
            }
            std::os::unix::fs::symlink(state.join(&name), run.dir.join(&name))?;
        }
        if let Some(user) = user {
            write_json(&run.dir.join("user.json"), user)?;
        }
        Ok(run)
    }

    /// After a run: keep the token Legendary left if it is newer. The directory goes on drop.
    /// Returns false when Legendary dropped the session (an invalid grant).
    pub async fn finish(&self, run: &RunConfig) -> Result<bool> {
        match run.read_back()? {
            Some(user) => {
                self.keep(&user).await?;
                Ok(true)
            }
            None => Ok(false),
        }
    }

    /// At host start: a `user.json` left in the Epic root, a transfer or a stale run directory
    /// moves into the vault if newer and is deleted. Kept while the keyring is unavailable.
    pub async fn keep_leftovers(&self) -> Result<()> {
        let mut files = vec![self.root.join("legendary/user.json")];
        if let Ok(transfers) = std::fs::read_dir(self.root.join("transfers")) {
            files.extend(
                transfers
                    .flatten()
                    .map(|entry| entry.path().join("legendary/user.json")),
            );
        }
        let mut runs = vec![];
        if let Ok(entries) = std::fs::read_dir(&self.runtime) {
            for entry in entries.flatten() {
                // Only directories of a host process that is gone: another live host or
                // this one may be running Legendary in its own.
                let name = entry.file_name().to_string_lossy().into_owned();
                let dead = name
                    .strip_prefix(RUN_PREFIX)
                    .and_then(|rest| rest.split('-').next())
                    .and_then(|pid| pid.parse::<u32>().ok())
                    .is_some_and(|pid| {
                        pid != std::process::id()
                            && !Path::new("/proc").join(pid.to_string()).exists()
                    });
                if dead && entry.file_type().is_ok_and(|t| t.is_dir()) {
                    files.push(entry.path().join("user.json"));
                    runs.push(entry.path());
                }
            }
        }
        let mut result = Ok(());
        for file in files {
            if std::fs::symlink_metadata(&file).is_err() {
                continue;
            }
            match read_json::<Value>(&file) {
                Ok(Some(user)) if account_of(&user).is_ok() => {
                    if let Err(error) = self.keep(&user).await {
                        result = Err(error);
                        continue;
                    }
                }
                _ => {}
            }
            let _ = std::fs::remove_file(&file);
        }
        for run in runs {
            if !run.join("user.json").exists() {
                let _ = std::fs::remove_dir_all(run);
            }
        }
        result
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::os::unix::fs::MetadataExt;
    use std::sync::atomic::AtomicBool;

    #[derive(Default)]
    pub struct Memory {
        pub items: std::sync::Mutex<BTreeMap<String, String>>,
        pub locked: AtomicBool,
    }
    impl EpicVault for Memory {
        fn get<'a>(&'a self, account: &'a str) -> VaultFuture<'a, String> {
            Box::pin(async move {
                ensure!(!self.locked.load(Ordering::SeqCst), KeyringUnavailable);
                self.items
                    .lock()
                    .unwrap()
                    .get(account)
                    .cloned()
                    .context(KeyringUnavailable)
            })
        }
        fn put<'a>(&'a self, account: &'a str, secret: &'a str) -> VaultFuture<'a, ()> {
            Box::pin(async move {
                ensure!(!self.locked.load(Ordering::SeqCst), KeyringUnavailable);
                self.items
                    .lock()
                    .unwrap()
                    .insert(account.into(), secret.into());
                Ok(())
            })
        }
        fn remove<'a>(&'a self, account: &'a str) -> VaultFuture<'a, ()> {
            Box::pin(async move {
                ensure!(!self.locked.load(Ordering::SeqCst), KeyringUnavailable);
                self.items.lock().unwrap().remove(account);
                Ok(())
            })
        }
        fn remove_all(&self) -> VaultFuture<'_, ()> {
            Box::pin(async move {
                ensure!(!self.locked.load(Ordering::SeqCst), KeyringUnavailable);
                self.items.lock().unwrap().clear();
                Ok(())
            })
        }
    }

    fn user(token: &str, expires: &str) -> Value {
        serde_json::json!({"account_id":"acct","displayName":"Player","refresh_token":token,"access_token":format!("{token}-access"),"expires_at":expires})
    }
    fn accounts(dir: &Path) -> (Accounts, Arc<Memory>) {
        let vault = Arc::new(Memory::default());
        let root = dir.join("epic");
        private_dir(&root.join("legendary")).unwrap();
        (
            Accounts::new(root, dir.join("runtime/mygs-epic"), vault.clone()),
            vault,
        )
    }
    fn files_containing(dir: &Path, needle: &str) -> Vec<PathBuf> {
        let mut found = vec![];
        for entry in walk(dir) {
            if std::fs::read(&entry).is_ok_and(|b| String::from_utf8_lossy(&b).contains(needle)) {
                found.push(entry);
            }
        }
        found
    }
    pub fn walk(dir: &Path) -> Vec<PathBuf> {
        let mut out = vec![];
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let meta = std::fs::symlink_metadata(entry.path()).unwrap();
            if meta.is_dir() {
                out.extend(walk(&entry.path()));
            } else if meta.is_file() {
                out.push(entry.path());
            }
        }
        out
    }

    #[test]
    fn epic_expiry_parses_as_utc_seconds() {
        assert_eq!(unix_time("1970-01-01T00:00:00.000Z"), Some(0));
        assert_eq!(unix_time("2000-03-01T00:00:00Z"), Some(951_868_800));
        assert_eq!(unix_time("2026-11-12T10:20:30.123Z"), Some(1_794_478_830));
        assert_eq!(unix_time("soon"), None);
        assert!(would_refresh(&user("t", "2000-01-01T00:00:00.000Z")));
        assert!(!would_refresh(&user("t", "2999-01-01T00:00:00.000Z")));
    }

    #[tokio::test]
    async fn signing_out_with_damaged_metadata_clears_the_keyring_first() {
        let dir = tempfile::tempdir().unwrap();
        let (accounts, vault) = accounts(dir.path());
        accounts
            .keep(&user("first", "2030-01-01T00:00:00.000Z"))
            .await
            .unwrap();
        std::fs::write(accounts.metadata_path(), "{\"account\":").unwrap();
        vault.locked.store(true, Ordering::SeqCst);
        assert!(accounts.forget().await.is_err());
        assert!(accounts.metadata_path().exists());
        assert_eq!(vault.items.lock().unwrap().len(), 1);
        vault.locked.store(false, Ordering::SeqCst);
        accounts.forget().await.unwrap();
        assert!(!accounts.metadata_path().exists());
        assert!(vault.items.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn newer_expiry_replaces_the_token_and_older_does_not() {
        let dir = tempfile::tempdir().unwrap();
        let (accounts, _) = accounts(dir.path());
        assert!(accounts.metadata().unwrap().is_none());
        assert!(
            accounts
                .keep(&user("first", "2030-01-01T00:00:00.000Z"))
                .await
                .unwrap()
        );
        assert!(
            accounts
                .keep(&user("newer", "2030-01-02T00:00:00.000Z"))
                .await
                .unwrap()
        );
        assert!(
            !accounts
                .keep(&user("older", "2030-01-01T12:00:00.000Z"))
                .await
                .unwrap()
        );
        let session = accounts.session().await.unwrap().unwrap();
        assert_eq!(session["refresh_token"], "newer");
        let meta = accounts.metadata().unwrap().unwrap();
        assert_eq!(meta.display_name.as_deref(), Some("Player"));
        assert!(files_containing(dir.path(), "newer").is_empty());
        assert!(files_containing(dir.path(), "acct\"").is_empty());
    }

    #[tokio::test]
    async fn locked_keyring_reports_the_keyring_and_writes_no_file() {
        let dir = tempfile::tempdir().unwrap();
        let (accounts, vault) = accounts(dir.path());
        vault.locked.store(true, Ordering::SeqCst);
        let error = accounts
            .keep(&user("secret-token", "2030-01-01T00:00:00.000Z"))
            .await
            .unwrap_err();
        assert!(error.is::<KeyringUnavailable>());
        assert_eq!(error.to_string(), KEYRING_MESSAGE);
        assert!(accounts.metadata().unwrap().is_none());
        assert!(files_containing(dir.path(), "secret-token").is_empty());
    }

    #[tokio::test]
    async fn run_config_shares_state_and_leaves_no_token_after_it() {
        let dir = tempfile::tempdir().unwrap();
        let (accounts, _) = accounts(dir.path());
        let state = dir.path().join("epic/legendary");
        std::fs::write(state.join("installed.json"), "{}").unwrap();
        let session = user("run-token", "2030-01-01T00:00:00.000Z");
        let run = accounts.run_config(&state, Some(&session)).unwrap();
        let path = run.path().to_owned();
        assert!(path.starts_with(dir.path().join("runtime/mygs-epic")));
        assert_eq!(
            std::fs::read_to_string(path.join("installed.json")).unwrap(),
            "{}"
        );
        // Legendary opens lock files with O_NOFOLLOW: a hard link of the shared lock.
        let lock = std::fs::symlink_metadata(path.join("installed.json.lock")).unwrap();
        assert!(lock.is_file());
        assert_eq!(
            lock.ino(),
            std::fs::metadata(state.join("installed.json.lock"))
                .unwrap()
                .ino()
        );
        // Legendary writes through the links into the shared state.
        std::fs::write(path.join("assets.json"), "[]").unwrap();
        std::fs::write(path.join("metadata/game.json"), "{}").unwrap();
        let mut refreshed = user("rotated", "2030-02-01T00:00:00.000Z");
        refreshed["displayName"] = "Renamed".into();
        std::fs::write(path.join("user.json"), refreshed.to_string()).unwrap();
        assert!(accounts.finish(&run).await.unwrap());
        drop(run);
        assert!(!path.exists());
        assert!(state.join("assets.json").is_file());
        assert!(state.join("metadata/game.json").is_file());
        assert!(!state.join("user.json").exists());
        assert_eq!(
            accounts.session().await.unwrap().unwrap()["refresh_token"],
            "rotated"
        );
        assert!(files_containing(dir.path(), "rotated").is_empty());
        let run = accounts.run_config(&state, None).unwrap();
        assert!(!run.path().join("user.json").exists());
        assert!(!accounts.finish(&run).await.unwrap());
    }

    #[tokio::test]
    async fn leftover_files_move_into_the_vault_and_are_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let (accounts, vault) = accounts(dir.path());
        let canonical = dir.path().join("epic/legendary/user.json");
        let transfer = dir.path().join("epic/transfers/game/legendary/user.json");
        let stale = dir.path().join("runtime/mygs-epic/run-4194303-0/user.json");
        let live = dir.path().join(format!(
            "runtime/mygs-epic/run-{}-0/user.json",
            std::process::id()
        ));
        private_dir(live.parent().unwrap()).unwrap();
        private_dir(transfer.parent().unwrap()).unwrap();
        private_dir(stale.parent().unwrap()).unwrap();
        let write = |path: &Path, value: Value| std::fs::write(path, value.to_string()).unwrap();
        write(&canonical, user("canonical", "2030-01-02T00:00:00.000Z"));
        write(
            &transfer,
            user("transfer-older", "2030-01-01T00:00:00.000Z"),
        );
        write(&stale, user("stale-newest", "2030-01-03T00:00:00.000Z"));
        write(&live, user("live-run", "2030-01-04T00:00:00.000Z"));
        vault.locked.store(true, Ordering::SeqCst);
        assert!(accounts.keep_leftovers().await.is_err());
        assert!(canonical.exists() && transfer.exists() && stale.exists());
        vault.locked.store(false, Ordering::SeqCst);
        accounts.keep_leftovers().await.unwrap();
        assert!(!canonical.exists() && !transfer.exists());
        assert!(!stale.parent().unwrap().exists());
        assert!(live.exists());
        assert_eq!(
            accounts.session().await.unwrap().unwrap()["refresh_token"],
            "stale-newest"
        );
        accounts.keep_leftovers().await.unwrap();
    }

    #[tokio::test]
    async fn forget_removes_the_item_and_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let (accounts, vault) = accounts(dir.path());
        accounts
            .keep(&user("t", "2030-01-01T00:00:00.000Z"))
            .await
            .unwrap();
        accounts.forget().await.unwrap();
        assert!(vault.items.lock().unwrap().is_empty());
        assert!(accounts.metadata().unwrap().is_none());
        accounts.forget().await.unwrap();
    }
}
