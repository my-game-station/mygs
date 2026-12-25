//! The account: `account.json` (name and account hash, no token) says whether one is signed
//! in without a keyring read; the refresh token is in the vault; the access token is kept in
//! memory only.
use crate::files::{self, VERSION};
use crate::gog::{self, error};
use crate::gogdl::AuthRun;
use crate::store::Gog;
use mygs_store_contract::{Account, AccountState, StoreResult, codes};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::atomic::Ordering;

pub(crate) const KEYRING_MESSAGE: &str = "Unlock the desktop keyring, then retry GOG";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct AccountFile {
    pub version: u32,
    /// `log::account` of the GOG user id; the vault item's key.
    pub account: String,
    #[serde(default)]
    pub name: Option<String>,
    /// GOG refused the kept session; sign in again.
    #[serde(default)]
    pub expired: bool,
}

fn now() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

/// The access token runs out within a minute (gogdl's own margin).
fn expired(token: &Value) -> bool {
    let issued = token["loginTime"].as_f64().unwrap_or(0.0);
    let lasts = token["expires_in"].as_f64().unwrap_or(0.0);
    now() > issued + lasts - 60.0
}

impl Gog {
    fn account_path(&self) -> PathBuf {
        self.data.join("account.json")
    }

    pub(crate) fn account_file(&self) -> StoreResult<Option<AccountFile>> {
        files::read(&self.account_path())
    }

    /// From files alone: no process starts.
    pub(crate) fn account(&self) -> StoreResult<Account> {
        let file = self.account_file()?;
        let state = match &file {
            _ if self.locked.load(Ordering::Relaxed) => AccountState::Unavailable,
            None => AccountState::SignedOut,
            Some(file) if file.expired => AccountState::Expired,
            Some(_) => AccountState::Connected,
        };
        Ok(Account {
            state,
            name: file
                .and_then(|f| f.name)
                .filter(|_| state != AccountState::SignedOut),
            avatar: None,
            message: (state == AccountState::Unavailable).then(|| KEYRING_MESSAGE.into()),
            synced_at: self.synced_at(),
            waiting: false,
        })
    }

    pub(crate) fn signed_in(&self) -> StoreResult<bool> {
        Ok(self.account_file()?.is_some_and(|f| !f.expired))
    }

    /// Every vault failure is the keyring's; `account` reports it until a call succeeds.
    fn vault<T>(&self, result: anyhow::Result<T>) -> StoreResult<T> {
        self.locked.store(result.is_err(), Ordering::Relaxed);
        result.map_err(|cause| {
            error(codes::KEYRING_LOCKED, KEYRING_MESSAGE)
                .with_detail(mygs_library::log::redact(&format!("{cause:#}")).into_owned())
        })
    }

    /// Keeps `token` as the session of `account`: its refresh token in the vault, read back
    /// to verify, and the whole token in memory.
    /// `kept` is the refresh token the vault holds already, if known.
    fn keep(
        &self,
        account: &str,
        mut token: Value,
        kept: Option<&str>,
        session: &mut Option<Value>,
    ) -> StoreResult<()> {
        let fresh = token["refresh_token"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        if kept != Some(fresh.as_str()) {
            self.vault(self.vault.put(account, &fresh))?;
            if self.vault(self.vault.get(account))?.as_deref() != Some(fresh.as_str()) {
                self.locked.store(true, Ordering::Relaxed);
                return Err(error(codes::KEYRING_LOCKED, KEYRING_MESSAGE)
                    .with_detail("the stored token did not read back"));
            }
        }
        if !token["loginTime"].is_number() {
            token["loginTime"] = json!(now());
        }
        *session = Some(token);
        Ok(())
    }

    /// A usable token (access and refresh), renewed from the vault's refresh token when the
    /// one in memory runs out.
    pub(crate) fn token(&self) -> StoreResult<Value> {
        let mut session = self.session.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(token) = session.as_ref().filter(|t| !expired(t)) {
            return Ok(token.clone());
        }
        let file = self
            .account_file()?
            .filter(|f| !f.expired)
            .ok_or_else(|| error(codes::SIGNIN_REQUIRED, "Sign in to GOG first"))?;
        let refresh = match session.as_ref().and_then(|t| t["refresh_token"].as_str()) {
            Some(kept) => kept.to_owned(),
            None => self
                .vault(self.vault.get(&file.account))?
                .ok_or_else(|| error(codes::SIGNIN_REQUIRED, "Sign in to GOG again"))?,
        };
        let token = match gog::refresh(&*self.web, &refresh) {
            Err(refused) if refused.code == codes::SIGNIN_REQUIRED => {
                files::write(
                    &self.account_path(),
                    &AccountFile {
                        expired: true,
                        ..file
                    },
                )?;
                *session = None;
                mygs_library::log::line("gog", "session refused; sign in again");
                return Err(refused);
            }
            other => other?,
        };
        self.keep(&file.account, token.clone(), Some(&refresh), &mut session)?;
        Ok(session.clone().unwrap_or(token))
    }

    /// After a gogdl run: gogdl may have refreshed the tokens in its auth file.
    pub(crate) fn finish_run(&self, run: &AuthRun) -> StoreResult<()> {
        let (Some(left), Some(file)) = (run.read_back(), self.account_file()?) else {
            return Ok(());
        };
        let mut session = self.session.lock().unwrap_or_else(|e| e.into_inner());
        let kept = session
            .as_ref()
            .and_then(|t| t["refresh_token"].as_str())
            .map(str::to_owned);
        if kept.is_some() && kept.as_deref() != left["refresh_token"].as_str() {
            self.keep(&file.account, left, kept.as_deref(), &mut session)?;
        }
        Ok(())
    }

    /// Finishes a sign-in with the address the sign-in page ended at.
    pub(crate) fn sign_in(&self, finish_url: &str) -> StoreResult<Account> {
        let code = gog::code_from(finish_url).ok_or_else(|| {
            error(
                codes::SIGNIN_REJECTED,
                "GOG sign in did not finish. Sign in again",
            )
        })?;
        let token = gog::exchange(&*self.web, &code)?;
        let (name, user) = gog::user(&*self.web, token["access_token"].as_str().unwrap_or(""))?;
        let account = mygs_library::log::account(&user);
        let mut session = self.session.lock().unwrap_or_else(|e| e.into_inner());
        *session = None;
        self.keep(&account, token, None, &mut session)?;
        files::write(
            &self.account_path(),
            &AccountFile {
                version: VERSION,
                account: account.clone(),
                name: Some(name),
                expired: false,
            },
        )?;
        drop(session);
        mygs_library::log::line("gog", &format!("signed in account={account}"));
        self.account()
    }

    /// Removes the vault item, the account and the owned-games cache. Installs stay.
    pub(crate) fn sign_out(&self) -> StoreResult<()> {
        let mut session = self.session.lock().unwrap_or_else(|e| e.into_inner());
        if files::damaged::<AccountFile>(&self.account_path())? {
            // The file names no account: every item goes before it does.
            self.vault(self.vault.remove_all())?;
        } else if let Some(file) = self.account_file()? {
            self.vault(self.vault.remove(&file.account))?;
        }
        *session = None;
        files::remove(&self.account_path())?;
        files::remove(&self.library_path())?;
        mygs_library::log::line("gog", "signed out");
        Ok(())
    }
}
