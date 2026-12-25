//! The nile session lives in the desktop Secret Service, one item per account under
//! `app mygs store amazon account <log::account hash>`, holding a copy of nile's session files.
//! Those files are written into `nile/` only while a nile run needs them, read back after it
//! (nile refreshes its tokens) and removed when the last such run ends. `account.json` says
//! who is signed in without a Secret Service read.
use crate::files::{self, Data, VERSION};
use anyhow::{Context, Result};
use mygs_store_contract::{ErrorCategory, StoreError, StoreResult, codes};
use serde_json::{Map, Value, json};
use std::sync::{Arc, Mutex};

pub const KEYRING_MESSAGE: &str = "Unlock the desktop keyring, then retry Amazon Games";

/// Where the session copy is kept. Injectable so tests never reach the owner's keyring.
pub trait SessionVault: Send + Sync {
    /// The secret, or `None` when the Secret Service holds no such item.
    fn get(&self, account: &str) -> Result<Option<String>>;
    fn put(&self, account: &str, secret: &str) -> Result<()>;
    fn remove(&self, account: &str) -> Result<()>;
    /// The items of every account, for a sign-out that cannot read which one it is.
    fn remove_all(&self) -> Result<()>;
}

/// The desktop Secret Service through `secret-tool`.
pub struct SecretService;

fn attributes(account: &str) -> Vec<String> {
    ["app", "mygs", "store", "amazon", "account", account]
        .into_iter()
        .map(str::to_owned)
        .collect()
}

fn block_on<T>(future: impl std::future::Future<Output = Result<T>>) -> Result<T> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("no runtime for the Secret Service")?
        .block_on(future)
}

impl SessionVault for SecretService {
    fn get(&self, account: &str) -> Result<Option<String>> {
        block_on(mygs_library::secret_tool::find(attributes(account)))
    }
    fn put(&self, account: &str, secret: &str) -> Result<()> {
        block_on(mygs_library::secret_tool::store(
            "MyGS Amazon Games account",
            attributes(account),
            secret,
        ))
    }
    fn remove(&self, account: &str) -> Result<()> {
        block_on(mygs_library::secret_tool::clear(attributes(account)))
    }
    fn remove_all(&self) -> Result<()> {
        block_on(mygs_library::secret_tool::clear(
            ["app", "mygs", "store", "amazon"].map(str::to_owned).into(),
        ))
    }
}

pub(crate) fn keyring(error: anyhow::Error) -> StoreError {
    StoreError::new(
        ErrorCategory::Account,
        codes::KEYRING_LOCKED,
        KEYRING_MESSAGE,
    )
    .with_detail(mygs_library::log::redact(&format!("{error:#}")).into_owned())
}

pub(crate) fn sign_in_required() -> StoreError {
    StoreError::new(
        ErrorCategory::Account,
        codes::SIGNIN_REQUIRED,
        "Sign in to Amazon Games first",
    )
}

fn storage(error: anyhow::Error) -> StoreError {
    StoreError::new(
        ErrorCategory::Storage,
        codes::STORAGE,
        "MyGS could not write its Amazon Games files",
    )
    .with_detail(format!("{error:#}"))
}

#[derive(Default)]
struct State {
    /// nile runs holding the session files now.
    users: usize,
    /// The copy the Secret Service holds, as last read or written.
    copy: Option<String>,
}

pub(crate) struct Session {
    data: Data,
    vault: Arc<dyn SessionVault>,
    state: Mutex<State>,
}

/// One nile run's hold on the session files; the files go when the last hold ends.
pub(crate) struct Lease<'a> {
    session: &'a Session,
    account: Option<String>,
}

impl Drop for Lease<'_> {
    fn drop(&mut self) {
        if let Some(account) = self.account.take() {
            self.session.release(&account);
        }
    }
}

impl Session {
    pub fn new(data: Data, vault: Arc<dyn SessionVault>) -> Self {
        Self {
            data,
            vault,
            state: Mutex::new(State::default()),
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn account(&self) -> Option<String> {
        self.data.account()?["account"].as_str().map(str::to_owned)
    }

    /// The session files for one nile run. Signed out: an empty hold, or `signin-required`
    /// when the run needs the account.
    pub fn lease(&self, needed: bool) -> StoreResult<Lease<'_>> {
        let Some(account) = self.account() else {
            return if needed {
                Err(sign_in_required())
            } else {
                Ok(Lease {
                    session: self,
                    account: None,
                })
            };
        };
        let mut state = self.state();
        if state.users == 0 {
            // Files left by a run MyGS did not finish are not trusted over the vault's copy.
            self.data.drop_session();
            let copy = self.vault.get(&account).map_err(keyring)?.ok_or_else(|| {
                StoreError::new(
                    ErrorCategory::Account,
                    codes::SIGNIN_REQUIRED,
                    "Sign in to Amazon Games again",
                )
            })?;
            self.restore(&copy).map_err(storage)?;
            state.copy = Some(copy);
        }
        state.users += 1;
        Ok(Lease {
            session: self,
            account: Some(account),
        })
    }

    fn restore(&self, copy: &str) -> Result<()> {
        let Ok(Value::Object(files)) = serde_json::from_str::<Value>(copy) else {
            anyhow::bail!("the session copy is not an object");
        };
        for (name, text) in &files {
            if let (true, Some(bytes)) = (
                files::session_name(name),
                text.as_str().and_then(files::decode),
            ) {
                files::write_bytes(&self.data.nile(name), &bytes)?;
            }
        }
        Ok(())
    }

    /// nile's session files as one secret; `None` when nile holds no session.
    fn copy(&self) -> Option<String> {
        if !self.data.nile("current_user.json").is_file() {
            return None;
        }
        let mut copy = Map::new();
        for name in self.data.session_names() {
            if let Some(bytes) = files::read_bytes(&self.data.nile(&name)) {
                copy.insert(name, json!(files::encode(&bytes)));
            }
        }
        Some(Value::Object(copy).to_string())
    }

    /// Stores `copy` and reads it back.
    fn keep(&self, account: &str, copy: &str) -> StoreResult<()> {
        if !mygs_library::secret_tool::valid_secret(copy) {
            return Err(StoreError::new(
                ErrorCategory::Internal,
                codes::STORE_FAILED,
                "Amazon Games returned an unsupported session",
            ));
        }
        self.vault.put(account, copy).map_err(keyring)?;
        match self.vault.get(account).map_err(keyring)? {
            Some(read) if read == copy => Ok(()),
            _ => Err(keyring(anyhow::anyhow!(
                "the stored session did not read back"
            ))),
        }
    }

    fn release(&self, account: &str) {
        let mut state = self.state();
        // A sign-out meanwhile ends the account: its session is not written back.
        if self.account().as_deref() == Some(account)
            && let Some(copy) = self.copy()
            && state.copy.as_deref() != Some(copy.as_str())
        {
            match self.keep(account, &copy) {
                Ok(()) => state.copy = Some(copy),
                Err(e) => mygs_library::log::line(
                    "amazon",
                    &format!("session not kept: {} {}", e.code, e.detail),
                ),
            }
        }
        state.users = state.users.saturating_sub(1);
        if state.users == 0 {
            self.data.drop_session();
            state.copy = None;
        }
    }

    /// After nile registered this device: the session goes to the Secret Service and
    /// `account.json` names the account. Returns the account hash.
    pub fn adopt(&self) -> StoreResult<String> {
        let state = self.state();
        let user = files::read(&self.data.nile("current_user.json")).unwrap_or_default();
        let id = user["user_id"]
            .as_str()
            .or(user["name"].as_str())
            .filter(|s| !s.is_empty() && s.len() <= 256);
        let (Some(id), Some(copy)) = (id, self.copy()) else {
            return Err(StoreError::new(
                ErrorCategory::Account,
                codes::SIGNIN_REJECTED,
                "Amazon did not accept this sign in. Sign in again",
            ));
        };
        let account = mygs_library::log::account(id);
        self.keep(&account, &copy)?;
        let name: Option<String> = user["name"]
            .as_str()
            .map(|s| s.chars().filter(|c| !c.is_control()).take(128).collect());
        files::write(
            &self.data.account_path(),
            &json!({"version": VERSION, "account": account, "name": name}),
        )
        .map_err(storage)?;
        if state.users == 0 {
            self.data.drop_session();
        }
        Ok(account)
    }

    /// Sign-out: the Secret Service item, then `account.json`.
    pub fn forget(&self) -> StoreResult<()> {
        match self.account() {
            Some(account) => self.vault.remove(&account).map_err(keyring)?,
            // The file names no account: every item goes before it does.
            None if self.data.account_damaged().map_err(storage)? => {
                self.vault.remove_all().map_err(keyring)?;
            }
            None => {}
        }
        match std::fs::remove_file(self.data.account_path()) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(storage(e.into())),
            _ => Ok(()),
        }
    }
}
