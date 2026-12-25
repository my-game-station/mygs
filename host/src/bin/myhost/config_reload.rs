//! `reload`: the host's saved settings. The file is written before the host is locked: controller
//! input takes that lock for every event, so a slow disk would stop the player's input.
use super::{CloseReason, Host, HostConfig, close_unpaired_session, group_sync, management_status};
use anyhow::{Result, ensure};
use mss_session::SessionState;
use mygs_host::private_file::reload_config;
use std::time::Duration;
use tokio::sync::Mutex;

/// Writes `config` (`None`: reads the file again) and applies it. The answer waits for the write.
pub(crate) async fn reload(
    host: &Mutex<Host>,
    config: Option<Box<HostConfig>>,
) -> Result<serde_json::Value> {
    // One at a time, so they apply in the order they were written.
    static ONE: Mutex<()> = Mutex::const_new(());
    let _one = ONE.lock().await;
    let profile = {
        let h = host.lock().await;
        ensure!(!h.management.stopping, "host is stopping");
        h.profile.clone()
    };
    let mut replacement =
        tokio::task::spawn_blocking(move || reload_config(&profile, config.map(|c| *c))).await??;
    let h = &mut *host.lock().await;
    ensure!(!h.management.stopping, "host is stopping");
    // Endpoint routing stays active until restart; next-launch settings are
    // preserved separately and never replace a running capture's settings.
    h.management.generation += 1;
    std::mem::swap(&mut h.config, &mut replacement);
    // Applies to the next process the stream starts.
    mss_media::priority::set_mode(h.config.stream_priority);
    if let Some(station) = &h.management.station {
        station.set_name(&h.config.name);
    }
    group_sync::refresh_clients(h);
    for (device, peer) in h.management.peers.values() {
        if !h.connection_authorized(device) {
            peer.close(
                CloseReason::DeviceRevoked.code().into(),
                CloseReason::DeviceRevoked.text(),
            );
        }
    }
    close_unpaired_session(h).await?;
    if !h.supervisor.is_running() {
        h.supervisor = SessionState::new(Duration::from_secs(h.config.disconnect_grace_secs));
    }
    Ok(management_status(h))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[tokio::test]
    async fn the_host_is_free_while_its_settings_are_written() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let config = HostConfig::default();
        mygs_host::private_file::initialize_profile(directory.path(), config.clone())?;
        // The write waits for this lock, as it would for a slow disk.
        let writing = std::fs::File::open(directory.path().join(".pairing.lockfile"))?;
        writing.lock()?;
        let host = Arc::new(Mutex::new(Host {
            config: config.clone(),
            ..Host::fixture(directory.path())
        }));
        let generation = host.lock().await.management.generation;
        let saved = HostConfig {
            disconnect_grace_secs: 100,
            ..config
        };
        let reload = tokio::spawn({
            let host = host.clone();
            async move { reload(&host, Some(Box::new(saved))).await }
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        let h = tokio::time::timeout(Duration::from_millis(400), host.lock()).await?;
        assert!(!reload.is_finished());
        assert_eq!(h.management.generation, generation);
        drop(h);
        writing.unlock()?;
        reload.await??;
        assert_eq!(host.lock().await.config.disconnect_grace_secs, 100);
        Ok(())
    }
}
