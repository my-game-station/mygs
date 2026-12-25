//! MyGS's own `setup` job of a store extension that declares shared environments: queued when
//! the extension is installed and when a start is refused because its launcher is missing.
use super::Shared;
use crate::host_library::{PageOf, Refusal, Viewer};
use mygs_downloads::JobRecord;
use mygs_store_contract::codes;
use std::sync::Arc;

/// Queues the setup of extension `ext` as the owner's automatic job. An active setup is not
/// queued twice: `submit_job` refuses it.
pub(super) async fn start_setup(shared: &Arc<Shared>, ext: &str) -> Result<JobRecord, Refusal> {
    let profile = shared.options.profile.clone();
    let owner = super::blocking(move || super::local::local_identity(&profile))
        .await
        .map_err(|e| super::extension_jobs::unavailable(anyhow::anyhow!(e)))?;
    let viewer = Viewer {
        client: &owner,
        paired: false,
    };
    let of = PageOf::Extension(ext);
    super::extension_jobs::submit_job(
        shared,
        of,
        viewer,
        "setup",
        None,
        None,
        super::extension_jobs::Cause::Automatic,
    )
    .await
    .map(|(job, _)| job)
}

/// After a start of `game` was refused with `code`: a missing launcher (`client-required`) of
/// an extension with shared environments queues its setup. Anything else does nothing.
pub(super) async fn after_refusal(shared: &Arc<Shared>, game: &str, code: &str) {
    if code == codes::CLIENT_REQUIRED {
        let launcher = shared
            .library
            .0
            .lock()
            .await
            .launcher_ext(game)
            .map(str::to_owned);
        let of = launcher
            .as_deref()
            .map_or(PageOf::Game(game), PageOf::Extension);
        queue(shared, of).await;
    }
}

/// After `ext` was installed: its setup, when it declares environments. Spawned, since the
/// install still holds the install lock that queuing a job takes.
pub(super) fn after_install(shared: &Arc<Shared>, ext: &str) {
    let (shared, ext) = (shared.clone(), ext.to_owned());
    tokio::spawn(async move { queue(&shared, PageOf::Extension(&ext)).await });
}

/// The setup of the extension of `of`, when its manifest declares environments. A refusal
/// (an active setup among them) is logged.
async fn queue(shared: &Arc<Shared>, of: PageOf<'_>) {
    let Ok(target) = shared.library.target(of).await else {
        return;
    };
    if target.supervisor.manifest().environments.is_empty() {
        return;
    }
    if let Err(refused) = start_setup(shared, &target.ext).await {
        mygs_library::log::line(
            "extension",
            &format!("{}: setup not queued: {}", target.ext, refused.code),
        );
    }
}
