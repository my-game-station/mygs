use super::Host;
use anyhow::Result;
use mss_transport::{connection_test, quinn};
use mygs_host::{device_stream, host_daemon::settings_control::media_port};
use std::{
    net::IpAddr,
    path::Path,
    sync::{Arc, Mutex},
};

#[derive(Default)]
pub(super) struct Tests(Arc<Mutex<Option<String>>>);

struct Permit(Arc<Mutex<Option<String>>>);

impl Drop for Permit {
    fn drop(&mut self) {
        *self.0.lock().unwrap() = None;
    }
}

impl Tests {
    pub(super) fn any_running(&self) -> bool {
        self.0.lock().unwrap().is_some()
    }

    fn start(&self, device: &str) -> Option<Permit> {
        let mut active = self.0.lock().unwrap();
        if active.is_some() {
            return None;
        }
        *active = Some(device.into());
        Some(Permit(self.0.clone()))
    }
}

pub(super) async fn test(
    host: tokio::sync::MutexGuard<'_, Host>,
    device: &str,
    listener_ip: IpAddr,
    peer: &quinn::Connection,
    send: &mut quinn::SendStream,
    recv: &mut quinn::RecvStream,
) -> Result<()> {
    // The burst shares the network with any attached screen, not only this device's.
    // A detached game counts too: its owner must always be able to resume.
    let playing = host.owner_connection.is_some() || host.running.is_some();
    let permit = if playing {
        None
    } else {
        host.management.connection_tests.start(device)
    };
    let quic_port = host.config.bind.port();
    let profile = host
        .config
        .integration
        .is_some()
        .then(|| host.profile.parent().map(Path::to_path_buf))
        .flatten();
    drop(host);
    let Some(_permit) = permit else {
        return connection_test::refuse(
            send,
            if playing {
                connection_test::Refusal::StreamLive
            } else {
                connection_test::Refusal::ConnectionTestBusy
            },
        )
        .await;
    };
    // The address the device dialed, as media binds: a multi-address host's replies would
    // otherwise leave from another source, which the device drops.
    let local_ip = peer.local_ip().unwrap_or(listener_ip).to_canonical();
    // The port streams use, so a firewall that passes them passes the test.
    let port =
        tokio::task::spawn_blocking(move || media_port(profile.as_deref(), quic_port)).await?;
    let local = mss_transport::media_local(local_ip, peer.remote_address(), port);
    connection_test::serve(local, peer.remote_address().ip(), send, recv).await
}

pub(super) async fn settings(
    host: tokio::sync::MutexGuard<'_, Host>,
    device: &str,
    values: Option<device_stream::Values>,
) -> Result<serde_json::Value> {
    let profile = host.profile.clone();
    let id = host
        .session_client(device)
        .map_or(device, |client| &client.id)
        .to_owned();
    drop(host);
    Ok(tokio::task::spawn_blocking(move || device_stream::edit(&profile, &id, values)).await?)
}

pub(super) struct AttachmentSettings {
    overrides: device_stream::Overrides,
    session_bitrate: Option<Option<u32>>,
}

impl AttachmentSettings {
    pub(super) fn started(
        self,
        video: &mss_media::VideoConfig,
        adaptive: bool,
    ) -> Option<Option<u32>> {
        self.overrides
            .log(video, adaptive, self.session_bitrate.is_some());
        self.session_bitrate
    }
}

pub(super) fn apply(
    host: &Host,
    device: &str,
    connection: usize,
    capabilities: &mut mygs_host::ClientCapabilities,
) -> Result<AttachmentSettings> {
    let management = &host.management;
    let overrides = if management.handed_over {
        let id = host
            .session_client(device)
            .map_or(device, |client| &client.id);
        let new_owner = device_stream::Overrides::load(&host.profile, id)?;
        // Moving a running game preserves its committed picture.
        device_stream::Overrides {
            bitrate: new_owner.bitrate,
            ..Default::default()
        }
    } else {
        management.device_stream.clone()
    };
    let explicit = capabilities.session_bitrate == Some(true)
        && host.owner_connection == Some(connection)
        && management.video.is_some();
    let session_bitrate = if explicit {
        Some(capabilities.bitrate_kbps)
    } else {
        management.session_bitrate
    };
    overrides.attach(capabilities)?;
    if let Some(value) = session_bitrate {
        capabilities.bitrate_kbps = value;
        capabilities.adaptive_bitrate = value.is_none();
    }
    // A hand-over keeps the running picture (screen_video clears this next); fit the limit per side.
    if management.handed_over {
        capabilities.target_resolution = false;
    }
    // The owner's host-wide ceiling sits over the device's own choice.
    host.config.limits.caps(capabilities);
    Ok(AttachmentSettings {
        overrides,
        session_bitrate,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ClientCapabilities, HostConfig, group_sync, remote_close_tests, screen_video};
    use mss_transport::{ServerIdentity, bind_server, request};
    use mygs_host::group::client_id;
    use mygs_host::private_file;
    use serde_json::{Value, json};

    #[tokio::test]
    async fn device_stream_operations_use_the_authenticated_record() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let profile = dir.path().join("native");
        private_file::initialize_profile(&profile, HostConfig::default())?;
        let (host, _) = remote_close_tests::fixture(&profile);
        let (key_a, key_b) = {
            let mut h = host.lock().await;
            h.config = HostConfig::load(&profile.join("host.json"))?;
            (
                group_sync::fixture::member(&mut h, "Device A"),
                group_sync::fixture::member(&mut h, "Device B"),
            )
        };
        let grant = |key: &ServerIdentity| crate::StreamGrant {
            device: key.fingerprint(),
            token: String::new(),
        };
        let (a, b) = (grant(&key_a), grant(&key_b));
        let identity = ServerIdentity::generate()?;
        let server = bind_server("127.0.0.1:0".parse()?, &identity)?;
        let cert = identity.certificate_der();
        let (_ep_a, peer_a, task_a) =
            remote_close_tests::peer_as(host.clone(), &server, cert, &key_a).await?;
        let (_ep_b, peer_b, task_b) =
            remote_close_tests::peer_as(host.clone(), &server, cert, &key_b).await?;

        let envelope = |credential: &crate::StreamGrant, action: Value| json!({"version":1,"credential":credential,"action":action});
        let reply: Value = request(&peer_a, &envelope(&a, json!({"type":"status"}))).await?;
        assert!(connection_test::supported(
            &reply,
            connection_test::CAPABILITY
        ));
        let changed: Value = request(
            &peer_a,
            &envelope(
                &a,
                json!({"type":"device_stream_set","values":{
                    "streaming.bitrate":17,"display.fps":30
                }}),
            ),
        )
        .await?;
        assert_eq!(changed["values"]["streaming.bitrate"], 17);
        let own: Value =
            request(&peer_a, &envelope(&a, json!({"type":"device_stream_get"}))).await?;
        let other: Value =
            request(&peer_b, &envelope(&b, json!({"type":"device_stream_get"}))).await?;
        assert_eq!(own["values"]["display.fps"], 30);
        assert_eq!(other["values"], json!({}));

        {
            let permit = host
                .lock()
                .await
                .management
                .connection_tests
                .start(&a.device)
                .unwrap();
            let error = connection_test::run(&peer_b, &serde_json::to_value(&b)?)
                .await
                .unwrap_err();
            assert!(matches!(
                error.downcast_ref(),
                Some(connection_test::Refusal::ConnectionTestBusy)
            ));
            drop(permit);
        }
        {
            let mut worker = host.lock().await;
            let config = worker.config.clone();
            for (device, bitrate, fps) in [
                (&a.device, 17_000, 30),
                (&b.device, config.video.bitrate_kbps, config.video.fps),
            ] {
                // Reload the durable record and exercise the same launch/attach
                // negotiation as the worker, without spawning a game or encoder.
                let overrides = device_stream::Overrides::load(&profile, &client_id(device))?;
                worker.management.session_config = Some(overrides.launch(&mut None, &config)?);
                worker.management.device_stream = overrides;
                let mut caps = ClientCapabilities::default();
                apply(&worker, device, 1, &mut caps)?;
                let (video, _) = screen_video(&worker, &mut caps, None, false)?;
                assert_eq!((video.bitrate_kbps, video.fps), (bitrate, fps));
            }
            worker.supervisor.start("game".into(), a.device.clone())?;
            worker.owner_connection = Some(peer_a.stable_id());
        }
        let error = connection_test::run(&peer_a, &serde_json::to_value(&a)?)
            .await
            .unwrap_err();
        assert!(matches!(
            error.downcast_ref(),
            Some(connection_test::Refusal::StreamLive)
        ));
        // Another device's burst would disturb A's live stream too.
        let error = connection_test::run(&peer_b, &serde_json::to_value(&b)?)
            .await
            .unwrap_err();
        assert!(matches!(
            error.downcast_ref(),
            Some(connection_test::Refusal::StreamLive)
        ));

        let attempt = request::<_, Value>(
            &peer_b,
            &envelope(
                &b,
                json!({
                    "type":"device_stream_set","id":a.device,"values":{"streaming.bitrate":1}
                }),
            ),
        )
        .await;
        assert!(attempt.is_err());
        assert_eq!(
            device_stream::Overrides::load(&profile, &client_id(&a.device))?.bitrate,
            Some(17)
        );
        peer_a.close(0u32.into(), b"test finished");
        peer_b.close(0u32.into(), b"test finished");
        let _ = task_a.await?;
        let _ = task_b.await?;
        Ok(())
    }

    /// The offered port is the one a stream would bind, so one firewall rule passes both.
    #[tokio::test]
    async fn the_connection_test_offers_the_media_port() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let (host, credential) = remote_close_tests::fixture(dir.path());
        let identity = ServerIdentity::generate()?;
        let server = bind_server("127.0.0.1:0".parse()?, &identity)?;
        let (_endpoint, peer, task) =
            remote_close_tests::peer(host.clone(), &server, identity.certificate_der()).await?;
        let free = || -> Result<u16> {
            Ok(std::net::UdpSocket::bind("127.0.0.1:0")?
                .local_addr()?
                .port())
        };
        let (derived, stored) = (free()?, free()?);
        let ask = json!({"version":1,"credential":credential,"action":{"type":"connection_test"}});
        {
            let mut h = host.lock().await;
            h.config.bind.set_port(derived - 1);
        }
        let offer: Value = request(&peer, &ask).await?;
        assert_eq!(offer["port"], derived, "the QUIC port plus one: {offer}");
        peer.close(0u32.into(), b"test finished");
        task.abort();

        std::fs::write(
            dir.path().join(mygs_host::host_daemon::prefs::FILE),
            format!("[host]\nmedia_port={stored}\n"),
        )?;
        assert_eq!(media_port(Some(dir.path()), derived), stored);
        assert_eq!(media_port(Some(&dir.path().join("none")), 48189), 48190);
        assert_eq!(media_port(None, 0), 0);
        Ok(())
    }

    #[tokio::test]
    async fn device_stream_allows_only_the_attached_screen_to_change_session_bitrate() -> Result<()>
    {
        let dir = tempfile::tempdir()?;
        let (worker, credential) = remote_close_tests::fixture(dir.path());
        let mut worker = worker.lock().await;
        let device = &credential.device;
        worker.management.device_stream.bitrate = Some(17);
        worker.owner_connection = Some(1);
        let requested = ClientCapabilities {
            bitrate_kbps: Some(25_000),
            session_bitrate: Some(true),
            ..Default::default()
        };
        let mut initial = requested.clone();
        apply(&worker, device, 1, &mut initial)?;
        assert_eq!(initial.bitrate_kbps, Some(17_000));
        worker.management.video = Some(worker.config.video.clone());
        let mut other = requested.clone();
        apply(&worker, device, 2, &mut other)?;
        assert_eq!(other.bitrate_kbps, Some(17_000));
        let mut live = requested;
        let setting = apply(&worker, device, 1, &mut live)?;
        assert_eq!(live.bitrate_kbps, Some(25_000));
        worker.management.session_bitrate = setting.session_bitrate;
        let mut reconnect = ClientCapabilities::default();
        apply(&worker, device, 2, &mut reconnect)?;
        assert_eq!(reconnect.bitrate_kbps, Some(25_000));
        assert_eq!(worker.management.device_stream.bitrate, Some(17));
        Ok(())
    }

    #[test]
    fn device_stream_edits_survive_reopening_the_profile() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let profile = dir.path().join("native");
        private_file::initialize_profile(&profile, HostConfig::default())?;
        let (_host, peer) = remote_close_tests::fixture(&profile);
        let id = &client_id(&peer.device);
        let values =
            serde_json::from_value(json!({"display.resolution":"2560x1440","display.hdr":false}))?;
        assert_eq!(device_stream::edit(&profile, id, Some(values))["ok"], true);
        let saved = device_stream::Overrides::load(&profile, id)?;
        assert_eq!(saved.resolution, Some((2560, 1440)));
        assert_eq!(saved.hdr, Some(false));
        let reset = serde_json::from_value(json!({"display.hdr":null}))?;
        assert_eq!(
            device_stream::edit(&profile, id, Some(reset))["values"],
            json!({"display.resolution":"2560x1440"})
        );
        Ok(())
    }
}
