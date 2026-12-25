//! Owner operations shared by desktop and headless clients. IPC adapters supply
//! verified account identity and the host's real kernel admission barriers.
use anyhow::Result;
use std::{
    future::Future,
    path::{Path, PathBuf},
    pin::Pin,
};
pub mod cloud;
pub mod cloud_cleanup;
pub mod cloud_upload;
pub mod coordinator;
pub mod discs;
pub mod environment;
mod history;
pub mod jobs;
pub mod launch_checks;
pub mod native_saves;
pub mod progress;
pub mod readiness;
pub mod transfers;
pub mod transfers_import;
pub type OwnerFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T>> + Send + 'a>>;
pub trait OwnerContext: Send + Sync {
    fn verified_steam_account(&self) -> OwnerFuture<'_, String>;
    fn idle(&self) -> OwnerFuture<'_, ()>;
    fn hold_admission(&self) -> Result<Vec<mygs_library::exclusive_lock::ExclusiveLock>>;
    fn steam_quiescent(&self) -> OwnerFuture<'_, bool>;
    /// The launches of this host that background Cloud work gives way to.
    fn launches(&self) -> std::sync::Arc<cloud::Launches>;
    /// Whether a local game's own files live inside `prefix` (installed into its Windows
    /// setup), so a reset would delete the game itself.
    fn installed_inside(&self, _prefix: &Path) -> Result<bool> {
        Ok(false)
    }
    /// This host's MyGS Steam state; the host's own context takes it from its options.
    fn steam_root(&self) -> Result<PathBuf> {
        mygs_store_steam::default_root()
    }
}
pub fn active() -> bool {
    native_saves::active() || cloud::active()
}

#[cfg(test)]
struct DeniedContext;
#[cfg(test)]
impl OwnerContext for DeniedContext {
    fn launches(&self) -> std::sync::Arc<cloud::Launches> {
        std::sync::Arc::default()
    }
    fn verified_steam_account(&self) -> OwnerFuture<'_, String> {
        Box::pin(async { anyhow::bail!("No fixture account") })
    }
    fn idle(&self) -> OwnerFuture<'_, ()> {
        Box::pin(async { anyhow::bail!("No fixture owner") })
    }
    fn hold_admission(&self) -> Result<Vec<mygs_library::exclusive_lock::ExclusiveLock>> {
        anyhow::bail!("No fixture admission")
    }
    fn steam_quiescent(&self) -> OwnerFuture<'_, bool> {
        Box::pin(async { Ok(false) })
    }
}
