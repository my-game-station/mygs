//! The GOG refresh token lives in the desktop Secret Service, one item per account (a
//! `log::account` hash), like Epic's. Injectable so tests never reach the owner's keyring.
use anyhow::{Context, Result};

pub trait Vault: Send + Sync {
    /// The account's refresh token, `None` when the Secret Service holds no item for it.
    fn get(&self, account: &str) -> Result<Option<String>>;
    fn put(&self, account: &str, secret: &str) -> Result<()>;
    fn remove(&self, account: &str) -> Result<()>;
    /// The items of every account, for a sign-out that cannot read which one it is.
    fn remove_all(&self) -> Result<()>;
}

/// The Secret Service through `mygs_library::secret_tool`.
pub struct SecretService;

fn attributes(account: &str) -> Vec<String> {
    ["app", "mygs", "store", "gog", "account", account]
        .into_iter()
        .map(str::to_owned)
        .collect()
}

/// Runs a secret-tool call on its own thread and runtime: the store is called on the host's
/// blocking threads, where no runtime may be entered.
fn block<T: Send>(call: impl std::future::Future<Output = Result<T>> + Send) -> Result<T> {
    std::thread::scope(|scope| {
        scope
            .spawn(|| {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()?
                    .block_on(call)
            })
            .join()
            .map_err(|_| anyhow::anyhow!("secret-tool thread failed"))?
    })
}

impl Vault for SecretService {
    fn get(&self, account: &str) -> Result<Option<String>> {
        block(mygs_library::secret_tool::find(attributes(account)))
    }
    fn put(&self, account: &str, secret: &str) -> Result<()> {
        anyhow::ensure!(
            mygs_library::secret_tool::valid_secret(secret),
            "GOG returned an unsupported token"
        );
        block(mygs_library::secret_tool::store(
            "MyGS GOG account",
            attributes(account),
            secret,
        ))
        .context("GOG token not stored")
    }
    fn remove(&self, account: &str) -> Result<()> {
        block(mygs_library::secret_tool::clear(attributes(account)))
    }
    fn remove_all(&self) -> Result<()> {
        block(mygs_library::secret_tool::clear(
            ["app", "mygs", "store", "gog"].map(str::to_owned).into(),
        ))
    }
}
