//! Long-lived Steam credentials stay in the desktop Secret Service, not game-readable files.
//! Secret Service is an at-rest boundary, not a sandbox against arbitrary same-UID code.
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
#[cfg(test)]
use serde_json::json;
use std::{
    future::Future,
    io::Read,
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::Path,
    pin::Pin,
};
const LIMIT: usize = 64 * 1024;
pub(crate) const UNAVAILABLE_MESSAGE: &str = "Unlock the desktop keyring, then retry Steam. MyGS requires the Secret Service and /usr/bin/secret-tool";
#[derive(Debug, Clone, Copy)]
pub(crate) struct CredentialStoreUnavailable;
impl std::fmt::Display for CredentialStoreUnavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(UNAVAILABLE_MESSAGE)
    }
}
impl std::error::Error for CredentialStoreUnavailable {}
type VaultFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T>> + Send + 'a>>;
/// The platform boundary is injectable for deterministic tests without an owner's keyring.
pub trait CredentialVault: Send + Sync {
    fn get<'a>(
        &'a self,
        profile: &'a str,
        account: &'a str,
        id: &'a str,
    ) -> VaultFuture<'a, String>;
    fn put<'a>(
        &'a self,
        profile: &'a str,
        account: &'a str,
        id: &'a str,
        token: &'a str,
    ) -> VaultFuture<'a, ()>;
}
pub struct SecretService;
fn attributes(profile: &str, account: &str, id: &str) -> Vec<String> {
    [
        "application",
        "app.mygs.steam",
        "profile",
        profile,
        "account",
        account,
        "credential_id",
        id,
    ]
    .into_iter()
    .map(str::to_owned)
    .collect()
}
use mygs_library::secret_tool::valid_secret as valid_token;
impl CredentialVault for SecretService {
    fn get<'a>(&'a self, p: &'a str, a: &'a str, id: &'a str) -> VaultFuture<'a, String> {
        Box::pin(async move {
            mygs_library::secret_tool::lookup(attributes(p, a, id))
                .await
                .context(CredentialStoreUnavailable)
        })
    }
    fn put<'a>(
        &'a self,
        p: &'a str,
        a: &'a str,
        id: &'a str,
        token: &'a str,
    ) -> VaultFuture<'a, ()> {
        Box::pin(async move {
            ensure!(valid_token(token), "Invalid Steam session");
            mygs_library::secret_tool::store("MyGS Steam account", attributes(p, a, id), token)
                .await
                .context(CredentialStoreUnavailable)?;
            ensure!(
                self.get(p, a, id).await? == token,
                CredentialStoreUnavailable
            );
            Ok(())
        })
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionMetadata {
    pub version: u8,
    pub steam_id: String,
    pub account_name: String,
    pub credential_ref: String,
}
pub struct Session {
    pub refresh_token: String,
    pub steam_id: String,
    pub account_name: String,
}
#[derive(Clone)]
pub struct CredentialPreview {
    pub metadata: SessionMetadata,
    pub fingerprint: String,
}
fn ensure_root(root: &Path) -> Result<()> {
    ensure!(
        root.is_absolute()
            && !root.components().any(|c| matches!(
                c,
                std::path::Component::ParentDir | std::path::Component::CurDir
            )),
        "Invalid Steam profile"
    );
    for p in root.ancestors() {
        if let Ok(m) = std::fs::symlink_metadata(p) {
            ensure!(
                !m.file_type().is_symlink(),
                "Steam credentials cannot follow profile links"
            );
        }
    }
    std::fs::create_dir_all(root)?;
    let m = root.metadata()?;
    ensure!(
        m.uid() == unsafe { libc::geteuid() } && m.is_dir(),
        "Steam profile has another owner"
    );
    std::fs::set_permissions(root, std::fs::Permissions::from_mode(0o700))?;
    Ok(())
}
fn session_lock(root: &Path) -> Result<mygs_library::exclusive_lock::ExclusiveLock> {
    ensure_root(root)?;
    let f = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(root.join("credential-session.lock"))?;
    let m = f.metadata()?;
    ensure!(
        m.is_file() && m.uid() == unsafe { libc::geteuid() } && m.permissions().mode() & 0o077 == 0,
        "Invalid Steam credential lock"
    );
    mygs_library::exclusive_lock::ExclusiveLock::try_new(f)
        .ok()
        .context("Steam account storage is busy. Retry after the other operation finishes")
}
fn protect_credential_memory() -> Result<()> {
    // This process retrieves a protected token. Disable
    // OS dumps here as well as in its helper children; do not alter dumpability,
    // which is used by the existing /proc ownership and pidfd guards.
    let limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    ensure!(
        unsafe { libc::setrlimit(libc::RLIMIT_CORE, &limit) } == 0,
        "Could not protect Steam credential memory from core dumps"
    );
    Ok(())
}
fn read_bytes(root: &Path) -> Result<Option<Vec<u8>>> {
    protect_credential_memory()?;
    let path = root.join("session.json");
    let mut file = match std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let m = file.metadata()?;
    ensure!(
        m.is_file()
            && m.uid() == unsafe { libc::geteuid() }
            && m.permissions().mode() & 0o077 == 0
            && m.len() <= LIMIT as u64,
        "Steam account state must be a private file owned by this user"
    );
    let mut bytes = Vec::new();
    Read::by_ref(&mut file)
        .take((LIMIT + 1) as u64)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= LIMIT, "Invalid Steam account state");
    Ok(Some(bytes))
}
fn metadata(bytes: &[u8]) -> Result<SessionMetadata> {
    let v: Value = serde_json::from_slice(bytes).context("Invalid Steam account state")?;
    ensure!(v["version"] == 2, "Unsupported Steam session format");
    let id = v["steamId"]
        .as_str()
        .context("Invalid Steam account identity")?;
    let name = v["accountName"]
        .as_str()
        .context("Invalid Steam account identity")?;
    ensure!(
        id.len() == 17
            && id.bytes().all(|b| b.is_ascii_digit())
            && !name.is_empty()
            && name.len() <= 256,
        "Invalid Steam account identity"
    );
    let credential_ref = v["credentialRef"]
        .as_str()
        .context("Invalid Steam credential reference")?;
    ensure!(
        credential_ref.len() == 64
            && credential_ref
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
        "Invalid Steam credential reference"
    );
    Ok(SessionMetadata {
        version: 2,
        steam_id: id.into(),
        account_name: name.into(),
        credential_ref: credential_ref.into(),
    })
}
fn fingerprint(bytes: &[u8]) -> Result<String> {
    Ok(mygs_library::sha256_hex(
        std::str::from_utf8(bytes).context("Invalid Steam account state")?,
    ))
}
fn profile(root: &Path) -> Result<String> {
    let root = root.canonicalize()?;
    ensure!(root.is_absolute(), "Invalid Steam profile");
    Ok(mygs_library::sha256_hex(
        root.to_str().context("Invalid Steam profile")?,
    ))
}
pub fn preview_session(root: &Path) -> Result<Option<CredentialPreview>> {
    read_bytes(root)?
        .map(|b| {
            Ok(CredentialPreview {
                metadata: metadata(&b)?,
                fingerprint: fingerprint(&b)?,
            })
        })
        .transpose()
}
pub fn read_metadata(root: &Path) -> Result<Option<SessionMetadata>> {
    Ok(preview_session(root)?.map(|p| p.metadata))
}
pub async fn load_session(root: &Path) -> Result<Session> {
    load_session_with(root, &SecretService).await
}
pub async fn load_session_with(root: &Path, vault: &dyn CredentialVault) -> Result<Session> {
    let _lock = session_lock(root)?;
    let bytes = read_bytes(root)?.context("Connect a Steam account in Settings first")?;
    let meta = metadata(&bytes)?;
    let token = vault
        .get(&profile(root)?, &meta.steam_id, &meta.credential_ref)
        .await?;
    Ok(Session {
        refresh_token: token,
        steam_id: meta.steam_id,
        account_name: meta.account_name,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    };
    #[derive(Default)]
    struct Memory {
        items: Mutex<BTreeMap<String, String>>,
        failed: AtomicBool,
    }
    impl CredentialVault for Memory {
        fn get<'a>(&'a self, p: &'a str, a: &'a str, id: &'a str) -> VaultFuture<'a, String> {
            Box::pin(async move {
                ensure!(!self.failed.load(Ordering::SeqCst), "locked");
                self.items
                    .lock()
                    .unwrap()
                    .get(&format!("{p}:{a}:{id}"))
                    .cloned()
                    .context("missing")
            })
        }
        fn put<'a>(
            &'a self,
            p: &'a str,
            a: &'a str,
            id: &'a str,
            t: &'a str,
        ) -> VaultFuture<'a, ()> {
            Box::pin(async move {
                ensure!(!self.failed.load(Ordering::SeqCst), "locked");
                self.items
                    .lock()
                    .unwrap()
                    .insert(format!("{p}:{a}:{id}"), t.into());
                Ok(())
            })
        }
    }
    const ACCOUNT: &str = "76561198000000000";
    const REFERENCE: &str = "a";
    fn signed_in(root: &Path) {
        ensure_root(root).unwrap();
        let p = root.join("session.json");
        std::fs::write(&p, json!({"version":2,"steamId":ACCOUNT,"accountName":"fixture","credentialRef":REFERENCE.repeat(64)}).to_string()).unwrap();
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    async fn keep(root: &Path, vault: &Memory) {
        vault
            .put(
                &profile(root).unwrap(),
                ACCOUNT,
                &REFERENCE.repeat(64),
                "CANARY_REFRESH_TOKEN",
            )
            .await
            .unwrap();
    }
    #[tokio::test]
    async fn the_token_comes_from_the_keyring_and_a_locked_one_blocks_auth() {
        let root = tempfile::tempdir().unwrap();
        signed_in(root.path());
        let vault = Memory::default();
        keep(root.path(), &vault).await;
        let session = load_session_with(root.path(), &vault).await.unwrap();
        assert_eq!(session.refresh_token, "CANARY_REFRESH_TOKEN");
        let before = std::fs::read(root.path().join("session.json")).unwrap();
        vault.failed.store(true, Ordering::SeqCst);
        assert!(load_session_with(root.path(), &vault).await.is_err());
        assert_eq!(
            std::fs::read(root.path().join("session.json")).unwrap(),
            before
        );
    }
    #[tokio::test]
    async fn copied_metadata_cannot_redeem_a_different_profile_keyring_item() {
        let temp = tempfile::tempdir().unwrap();
        let a = temp.path().join("a");
        let b = temp.path().join("b");
        signed_in(&a);
        ensure_root(&b).unwrap();
        let vault = Memory::default();
        keep(&a, &vault).await;
        load_session_with(&a, &vault).await.unwrap();
        std::fs::copy(a.join("session.json"), b.join("session.json")).unwrap();
        assert!(load_session_with(&b, &vault).await.is_err());
    }
    #[test]
    fn metadata_preview_never_needs_the_secret_service() {
        let root = tempfile::tempdir().unwrap();
        signed_in(root.path());
        let p = preview_session(root.path()).unwrap().unwrap();
        assert_eq!(p.metadata.steam_id, ACCOUNT);
        assert_eq!(p.fingerprint.len(), 64);
    }
    #[test]
    fn a_token_in_the_file_is_refused() {
        let root = tempfile::tempdir().unwrap();
        signed_in(root.path());
        let p = root.path().join("session.json");
        std::fs::write(
            &p,
            json!({"refreshToken":"CANARY","steamId":ACCOUNT,"accountName":"fixture"}).to_string(),
        )
        .unwrap();
        assert!(read_metadata(root.path()).is_err());
    }
    #[test]
    fn credential_readers_disable_os_core_dumps_without_changing_process_ownership() {
        protect_credential_memory().unwrap();
        let mut limit = libc::rlimit {
            rlim_cur: 1,
            rlim_max: 1,
        };
        assert_eq!(unsafe { libc::getrlimit(libc::RLIMIT_CORE, &mut limit) }, 0);
        assert_eq!((limit.rlim_cur, limit.rlim_max), (0, 0));
    }
}
