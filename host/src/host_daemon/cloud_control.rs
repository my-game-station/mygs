//! The ("steam", CloudUpload) and ("epic-cloud", CloudUpload) workers, the minute check that
//! turns failed post-game uploads into jobs, and the one-time conflict-copy cleanup (M5) at host start. The
//! logic is in `operations::cloud_upload` and `operations::cloud_cleanup`.
use super::{Shared, blocking};
use crate::operations::{cloud_cleanup, cloud_upload};
use mygs_downloads::JobKind;
use std::{sync::Arc, time::Duration};

fn playing(shared: &Shared) -> bool {
    let state = shared.run_state();
    state.game.is_some() || state.pc_busy
}

/// Called on blocking threads only.
fn title(shared: &Shared, game_id: &str) -> Option<String> {
    shared
        .library
        .0
        .blocking_lock()
        .games()
        .into_iter()
        .find(|g| g.id == game_id)
        .map(|g| g.name)
}

/// Epic uploads after play that failed.
fn submit_failed_epic(shared: &Arc<Shared>) {
    let result = shared.stores.epic_service().and_then(|service| {
        let mut pending = service.pending_uploads()?;
        // Legendary uploads nothing for a game that is gone: its saves wait for the uninstall's
        // question or the next install.
        for app in pending.extract_if(.., |app| service.gone(app)) {
            service.forget_pending_upload(&app)?;
        }
        cloud_upload::submit_missing_epic(shared.stores.registry(), &pending, &|id| {
            title(shared, id)
        })
    });
    match result {
        Ok(0) => {}
        Ok(n) => mygs_library::log::line(
            "cloud",
            &format!("MyGS cloud: {n} Epic upload job(s) queued"),
        ),
        Err(error) => mygs_library::log::line(
            "cloud",
            &format!("MyGS cloud: pending Epic uploads unreadable: {error:#}"),
        ),
    }
}

fn submit_failed(shared: &Arc<Shared>) {
    let root = shared.stores.root().join("steam");
    let result = mygs_store_steam::standalone::cloud::SaveJournal::new(root.join("cloud-journal"))
        .failed_uploads()
        .and_then(|failed| {
            cloud_upload::submit_missing(shared.stores.registry(), &failed, &|id| title(shared, id))
        });
    match result {
        Ok(0) => {}
        Ok(n) => mygs_library::log::line("cloud", &format!("MyGS cloud: {n} upload job(s) queued")),
        Err(error) => mygs_library::log::line(
            "cloud",
            &format!("MyGS cloud: pending uploads unreadable: {error:#}"),
        ),
    }
}

pub fn start(shared: &Arc<Shared>) {
    let weak = Arc::downgrade(shared);
    let busy = weak.clone();
    let upload: cloud_upload::Upload = Arc::new(move |id: String, stop| {
        let weak = weak.clone();
        Box::pin(async move {
            let shared = weak
                .upgrade()
                .ok_or_else(|| anyhow::anyhow!("The host is stopping"))?;
            let context = super::operations::HeadlessContext(shared);
            crate::operations::cloud::retry_by_id(&context, &id, stop).await
        })
    });
    shared.stores.registry().register_worker(
        cloud_upload::STORE,
        JobKind::CloudUpload,
        Arc::new(cloud_upload::CloudUploadWorker {
            upload,
            playing: Arc::new(move || busy.upgrade().is_some_and(|shared| playing(&shared))),
        }),
    );
    let weak = Arc::downgrade(shared);
    let busy = weak.clone();
    let upload: cloud_upload::EpicUpload = Arc::new(move |app: String, stop| {
        let weak = weak.clone();
        Box::pin(async move {
            let shared = weak
                .upgrade()
                .ok_or_else(|| anyhow::anyhow!("The host is stopping"))?;
            let service = shared.stores.epic_service()?;
            let context = super::operations::HeadlessContext(shared);
            crate::operations::cloud::retry_upload(&context, stop, |ended| async move {
                crate::epic_cloud::retry(&service.ended_by(ended), &app).await
            })
            .await
        })
    });
    shared.stores.registry().register_worker(
        cloud_upload::EPIC_CLOUD_STORE,
        JobKind::CloudUpload,
        Arc::new(cloud_upload::EpicUploadWorker {
            upload,
            playing: Arc::new(move || busy.upgrade().is_some_and(|shared| playing(&shared))),
        }),
    );
    let data_mygs = mygs_library::layout::data(&shared.options.library.data_home);
    let weak = Arc::downgrade(shared);
    tokio::spawn(async move {
        blocking(move || {
            for root in cloud_cleanup::roots(&data_mygs) {
                match cloud_cleanup::run_once(&root, std::time::SystemTime::now()) {
                    Ok(Some(report)) => mygs_library::log::line(
                        "cloud",
                        &format!(
                            "MyGS cloud: conflict copies kept={} moved aside={}",
                            report.kept, report.removed
                        ),
                    ),
                    Ok(None) => {}
                    Err(error) => mygs_library::log::line(
                        "cloud",
                        &format!("MyGS cloud: conflict cleanup skipped: {error:#}"),
                    ),
                }
            }
        })
        .await;
        let mut tick = tokio::time::interval(Duration::from_secs(60));
        loop {
            tick.tick().await;
            let Some(shared) = weak.upgrade() else { break };
            // A session still playing keeps its own pending marker; only ended ones count.
            if !playing(&shared) {
                blocking(move || {
                    submit_failed(&shared);
                    submit_failed_epic(&shared);
                })
                .await;
            }
        }
    });
}
