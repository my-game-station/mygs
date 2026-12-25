use super::remote_close_tests::{call, fixture, peer, peer_as};
use super::*;

struct Screen {
    connection: quinn::Connection,
    _endpoint: quinn::Endpoint,
    credential: StreamGrant,
}

impl Screen {
    async fn send(&self, action: Action) -> Result<Reply> {
        call(&self.connection, &self.credential, action).await
    }

    async fn launch(
        &self,
        game: &str,
        take_over: bool,
        target: Option<StreamTarget>,
    ) -> Result<Reply> {
        self.send(serde_json::from_value(serde_json::json!({
            "type": "launch", "game": game, "take_over": take_over, "stream_target": target,
        }))?)
        .await
    }

    async fn resume(&self) -> Result<Reply> {
        self.send(serde_json::from_value(
            serde_json::json!({"type": "resume"}),
        )?)
        .await
    }
}

struct Session {
    host: Arc<Mutex<Host>>,
    server: quinn::Endpoint,
    identity: ServerIdentity,
    tv: Screen,
    phone: Screen,
    _directory: tempfile::TempDir,
}

impl Session {
    async fn screen(
        host: &Arc<Mutex<Host>>,
        server: &quinn::Endpoint,
        identity: &ServerIdentity,
        name: &str,
    ) -> Result<Screen> {
        let me = group_sync::fixture::member(&mut *host.lock().await, name);
        let credential = StreamGrant {
            device: me.fingerprint(),
            token: String::new(),
        };
        let (_endpoint, connection, _) =
            peer_as(host.clone(), server, identity.certificate_der(), &me).await?;
        Ok(Screen {
            connection,
            _endpoint,
            credential,
        })
    }

    async fn watched() -> Result<Self> {
        let directory = tempfile::tempdir()?;
        let (host, _) = fixture(directory.path());
        let identity = ServerIdentity::load_or_create(directory.path().join("identity"))?;
        let server = bind_server("127.0.0.1:0".parse()?, &identity)?;
        let tv = Self::screen(&host, &server, &identity, "TV").await?;
        let phone = Self::screen(&host, &server, &identity, "Phone").await?;
        {
            // Seed only the state that a successful, watched launch would leave.
            let mut h = host.lock().await;
            h.supervisor
                .start("cup".into(), tv.credential.device.clone())?;
            h.management.game_name = Some("Cuphead".into());
            h.config.name = "GamingPc".into();
            h.management.certificate = identity.certificate_der().to_vec();
            h.management.session_config = Some(h.config.clone());
        }
        assert!(tv.resume().await?.ok);
        Ok(Self {
            host,
            server,
            identity,
            tv,
            phone,
            _directory: directory,
        })
    }

    async fn waiting() -> Result<Self> {
        let session = Self::watched().await?;
        assert!(session.tv.send(Action::Disconnect).await?.ok);
        assert_eq!(session.host.lock().await.owner_connection, None);
        Ok(session)
    }

    async fn self_screen(&self) -> Result<Screen> {
        let credential = {
            let mut h = self.host.lock().await;
            let request = serde_json::from_value(serde_json::json!({"op":"self-stream"}))?;
            let grant = management_operation(&mut h, request, &self.server).await?;
            assert_eq!(grant["ok"], true);
            assert_eq!(grant["port"], self.server.local_addr()?.port());
            assert_eq!(
                grant["certificate_der"],
                mss_transport::cursor::hex(self.identity.certificate_der())
            );
            assert_eq!(grant["name"], "GamingPc");
            let credential: StreamGrant = serde_json::from_value(serde_json::json!({
                "device": grant["device"], "token": grant["token"],
            }))?;
            assert!(feature::is_uuid(&credential.device));
            credential
        };
        let (_endpoint, connection, _) = peer(
            self.host.clone(),
            &self.server,
            self.identity.certificate_der(),
        )
        .await?;
        Ok(Screen {
            connection,
            _endpoint,
            credential,
        })
    }

    async fn add_screen(&self, name: &str) -> Result<Screen> {
        Self::screen(&self.host, &self.server, &self.identity, name).await
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.server.close(0u32.into(), b"fixture complete");
    }
}

#[tokio::test]
async fn take_over_hands_a_waiting_game_to_another_device() -> Result<()> {
    let session = Session::waiting().await?;
    let launched = session.phone.launch("cup", false, None).await?;
    assert_eq!(launched.message, OWN_SESSION_RUNNING);
    assert!(session.phone.resume().await?.ok);
    let h = session.host.lock().await;
    assert_eq!(
        h.supervisor.owner(),
        Some(session.phone.credential.device.as_str())
    );
    assert_eq!(h.supervisor.game.as_deref(), Some("cup"));
    Ok(())
}

#[tokio::test]
async fn play_here_closes_the_old_screen_without_a_question() -> Result<()> {
    let session = Session::watched().await?;
    let busy = session.phone.launch("hades", true, None).await?;
    assert!(!busy.ok);
    assert_eq!(busy.message, "Cuphead is playing on TV.");
    assert_eq!(busy.error.unwrap()["code"], "host-busy");

    // The same game moves at once, with no confirmation.
    let launched = session.phone.launch("cup", false, None).await?;
    assert_eq!(launched.message, OWN_SESSION_RUNNING);
    let closed =
        tokio::time::timeout(Duration::from_secs(3), session.tv.connection.closed()).await?;
    let quinn::ConnectionError::ApplicationClosed(close) = closed else {
        panic!("expected application close, got {closed:?}");
    };
    assert_eq!(continued_on(&close.reason).as_deref(), Some("Phone"));
    Ok(())
}

#[tokio::test]
async fn resume_of_a_watched_game_moves_it_without_a_question() -> Result<()> {
    let session = Session::watched().await?;
    assert!(session.phone.resume().await?.ok);
    assert_eq!(
        session.host.lock().await.supervisor.owner(),
        Some(session.phone.credential.device.as_str())
    );
    Ok(())
}

#[tokio::test]
async fn join_has_room_for_four_screens() -> Result<()> {
    let session = Session::watched().await?;
    let mut h = session.host.lock().await;
    assert_eq!(h.supervisor.viewers().count(), 0);
    assert_eq!(
        h.supervisor.owner(),
        Some(session.tv.credential.device.as_str())
    );
    // A member: the lead and three joined screens fill the game, a fifth is refused.
    for (device, connection) in [("laptop", 9001), ("tablet", 9002), ("desk", 9003)] {
        h.supervisor.add_viewer(device, connection)?;
    }
    assert_eq!(
        viewers_worker::plan(&h, session.phone.credential.device.as_str(), true, None),
        take_over::WatchPlan::Refuse(running_view(&h).unwrap().refusal("viewers-full"))
    );
    // A device joining again takes its own place, not a fifth.
    assert_eq!(
        viewers_worker::plan(&h, "laptop", true, None),
        take_over::WatchPlan::Admit
    );
    // A device that is no member is refused even with room.
    h.supervisor.remove_viewer(9003);
    assert_eq!(
        viewers_worker::plan(&h, session.phone.credential.device.as_str(), true, None),
        take_over::WatchPlan::Admit
    );
    assert_eq!(
        viewers_worker::plan(&h, session.phone.credential.device.as_str(), false, None),
        take_over::WatchPlan::Refuse(running_view(&h).unwrap().refusal("device-not-allowed"))
    );
    drop(h);
    // Nothing to follow when the game waits for its screen.
    let session = Session::waiting().await?;
    let h = session.host.lock().await;
    assert_eq!(
        viewers_worker::plan(&h, session.phone.credential.device.as_str(), true, None),
        take_over::WatchPlan::Refuse(running_view(&h).unwrap().refusal("game-waiting"))
    );
    Ok(())
}

impl Session {
    /// The host's id for `screen`'s connection, once it has authenticated.
    async fn connection_of(&self, screen: &Screen) -> Result<usize> {
        assert!(screen.send(Action::Status).await?.ok);
        let device = screen.credential.device.as_str();
        let h = self.host.lock().await;
        Ok(*h
            .management
            .peers
            .iter()
            .find(|(_, (peer, _))| peer == device)
            .expect("connected")
            .0)
    }

    async fn until(&self, done: impl Fn(&Host) -> bool) -> Result<()> {
        tokio::time::timeout(Duration::from_secs(5), async {
            while !done(&*self.host.lock().await) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await?;
        Ok(())
    }
}

#[tokio::test]
async fn lead_eof_promotes_the_earliest_joined_screen_without_grace() -> Result<()> {
    let session = Session::watched().await?;
    let tv = session.connection_of(&session.tv).await?;
    {
        let mut h = session.host.lock().await;
        h.supervisor.add_viewer("laptop", 9001)?;
        h.supervisor
            .add_viewer(session.phone.credential.device.as_str(), 9002)?;
    }
    session.tv.connection.close(0u32.into(), b"gone");
    session
        .until(|h| h.supervisor.owner() != Some(session.tv.credential.device.as_str()))
        .await?;
    let h = session.host.lock().await;
    assert_eq!(h.supervisor.owner(), Some("laptop"));
    assert_eq!(h.owner_connection, Some(9001));
    assert_eq!(
        h.supervisor.viewers().collect::<Vec<_>>(),
        [session.phone.credential.device.as_str()]
    );
    assert!(!h.supervisor.demoted(tv));
    assert!(h.management.handed_over);
    assert!(
        !h.supervisor
            .should_close(Instant::now() + Duration::from_secs(60))
    );
    Ok(())
}

#[tokio::test]
async fn only_the_lead_closes_for_everyone_and_a_replaced_lead_closes_nothing() -> Result<()> {
    let session = Session::watched().await?;
    let phone = session.connection_of(&session.phone).await?;
    session
        .host
        .lock()
        .await
        .supervisor
        .add_viewer(session.phone.credential.device.as_str(), phone)?;
    // A joined screen leaves; it cannot close the game for the others.
    let refused = session.phone.send(Action::Close).await?;
    assert_eq!(refused.error.unwrap()["code"], "device-not-allowed");
    assert!(session.host.lock().await.supervisor.is_running());
    // The lead leaves: the phone leads. The TV's late Close on its old connection is stale.
    assert!(session.tv.send(Action::Disconnect).await?.ok);
    {
        let h = session.host.lock().await;
        assert_eq!(
            h.supervisor.owner(),
            Some(session.phone.credential.device.as_str())
        );
        assert_eq!(h.owner_connection, Some(phone));
    }
    let stale = session.tv.send(Action::Close).await?;
    assert_eq!(stale.error.unwrap()["code"], "device-not-allowed");
    assert_eq!(
        session.host.lock().await.supervisor.owner(),
        Some(session.phone.credential.device.as_str())
    );
    // The promoted lead closes for everyone.
    assert!(session.phone.send(Action::Close).await?.ok);
    assert!(!session.host.lock().await.supervisor.is_running());
    Ok(())
}

#[tokio::test]
async fn a_screen_can_close_after_reclaiming_the_lead_on_the_same_connection() -> Result<()> {
    let session = Session::watched().await?;
    let tv = session.connection_of(&session.tv).await?;
    let phone = session.connection_of(&session.phone).await?;
    session
        .host
        .lock()
        .await
        .supervisor
        .add_viewer(session.phone.credential.device.as_str(), phone)?;
    assert!(session.tv.send(Action::Disconnect).await?.ok);
    assert_eq!(session.host.lock().await.owner_connection, Some(phone));

    assert_eq!(
        session.tv.launch("cup", true, None).await?.message,
        OWN_SESSION_RUNNING
    );
    assert!(session.tv.resume().await?.ok);
    assert_eq!(session.host.lock().await.owner_connection, Some(tv));

    assert!(session.tv.send(Action::Close).await?.ok);
    assert!(!session.host.lock().await.supervisor.is_running());
    Ok(())
}

#[tokio::test]
async fn status_names_each_screen_and_tells_a_promoted_screen_it_leads() -> Result<()> {
    let session = Session::watched().await?;
    let phone = session.connection_of(&session.phone).await?;
    session
        .host
        .lock()
        .await
        .supervisor
        .add_viewer(session.phone.credential.device.as_str(), phone)?;
    let role = |reply: Reply| reply.role;
    assert_eq!(
        role(session.tv.send(Action::Status).await?),
        Some(mygs_host::ScreenRole::Lead)
    );
    assert_eq!(
        role(session.phone.send(Action::Status).await?),
        Some(mygs_host::ScreenRole::Joined)
    );
    // The lead leaves: the phone's next status says it leads; the TV is no screen now.
    assert!(session.tv.send(Action::Disconnect).await?.ok);
    assert_eq!(
        role(session.phone.send(Action::Status).await?),
        Some(mygs_host::ScreenRole::Lead)
    );
    assert_eq!(role(session.tv.send(Action::Status).await?), None);
    // An older client ignores the field: the wire is one optional word.
    let wire = serde_json::to_value(session.phone.send(Action::Status).await?)?;
    assert_eq!(wire["role"], "lead");
    Ok(())
}

#[tokio::test]
async fn a_joined_close_racing_the_lead_eof_is_settled_under_the_host_lock() -> Result<()> {
    for _ in 0..5 {
        let session = Session::watched().await?;
        let phone = session.connection_of(&session.phone).await?;
        session
            .host
            .lock()
            .await
            .supervisor
            .add_viewer(session.phone.credential.device.as_str(), phone)?;
        session.tv.connection.close(0u32.into(), b"gone");
        let reply = session.phone.send(Action::Close).await?;
        session
            .until(|h| h.supervisor.owner() != Some(session.tv.credential.device.as_str()))
            .await?;
        let h = session.host.lock().await;
        if reply.ok {
            // Promoted first: the new lead closed the game.
            assert!(!h.supervisor.is_running());
        } else {
            // Still joined when it asked: refused, and the phone leads now.
            assert_eq!(reply.error.unwrap()["code"], "device-not-allowed");
            assert_eq!(
                h.supervisor.owner(),
                Some(session.phone.credential.device.as_str())
            );
            assert!(h.supervisor.is_running());
        }
    }
    Ok(())
}

#[tokio::test]
async fn the_last_screen_leaving_starts_the_grace() -> Result<()> {
    let session = Session::watched().await?;
    session
        .host
        .lock()
        .await
        .supervisor
        .add_viewer("laptop", 9001)?;
    assert!(session.tv.send(Action::Disconnect).await?.ok);
    let mut h = session.host.lock().await;
    assert_eq!(h.supervisor.owner(), Some("laptop"));
    assert!(
        !h.supervisor
            .should_close(Instant::now() + Duration::from_secs(60))
    );
    roster::lead_left(&mut h, 9001).await;
    assert_eq!(h.owner_connection, None);
    assert_eq!(h.supervisor.owner(), Some("laptop"));
    assert!(
        h.supervisor
            .should_close(Instant::now() + Duration::from_secs(21))
    );
    Ok(())
}

#[tokio::test]
async fn a_lost_screen_keeps_the_game_past_the_grace_until_it_is_closed() -> Result<()> {
    let session = Session::watched().await?;
    // The phone's stream drops (connection lost, no Disconnect).
    session.tv.connection.close(0u32.into(), b"gone");
    session.until(|h| h.owner_connection.is_none()).await?;
    {
        let h = session.host.lock().await;
        let later = Instant::now() + Duration::from_secs(601);
        assert!(h.supervisor.should_close(later), "the grace ran out");
        assert!(!roster::grace_ends_session(&h, later));
        assert!(h.supervisor.is_running());
    }
    // Another device continues it as any waiting game, and its Close still ends it.
    assert!(session.phone.resume().await?.ok);
    assert_eq!(
        session.host.lock().await.supervisor.owner(),
        Some(session.phone.credential.device.as_str())
    );
    assert!(session.phone.send(Action::Close).await?.ok);
    assert!(!session.host.lock().await.supervisor.is_running());
    Ok(())
}

#[tokio::test]
async fn the_same_device_resumes_its_game_after_the_grace() -> Result<()> {
    let session = Session::waiting().await?;
    let later = Instant::now() + Duration::from_secs(601);
    assert!(!roster::grace_ends_session(
        &*session.host.lock().await,
        later
    ));
    assert!(session.tv.resume().await?.ok);
    assert!(session.host.lock().await.owner_connection.is_some());
    Ok(())
}

#[tokio::test]
async fn take_over_daemon_failure_leaves_the_old_screen_attached() -> Result<()> {
    let session = Session::watched().await?;
    let original_connection = {
        let mut h = session.host.lock().await;
        let dir = session._directory.path();
        h.management.runtime_context = Some(launch_resolver::RuntimeContext::new(
            &IntegrationConfig {
                api_socket: dir.join("unavailable-owner.sock"),
                management_socket: dir.join("management.sock"),
                local_game_lock: dir.join("game.lock"),
            },
            h.session_client(session.tv.credential.device.as_str())
                .unwrap()
                .clone(),
            &mss_session::Game {
                id: "cup".into(),
                name: "Cuphead".into(),
                executable: "/bin/true".into(),
                args: vec![],
                cwd: Some(dir.into()),
                env: Default::default(),
                process_visibility: Default::default(),
            },
        )?);
        h.owner_connection
    };

    let reply = session.phone.launch("cup", true, None).await?;
    assert!(!reply.ok);
    assert_ne!(reply.message, OWN_SESSION_RUNNING);
    let h = session.host.lock().await;
    assert_eq!(h.owner_connection, original_connection);
    assert_eq!(
        h.supervisor.owner(),
        Some(session.tv.credential.device.as_str())
    );
    assert_eq!(
        h.management.runtime_context.as_ref().unwrap().client.id,
        mygs_host::group::client_id(&session.tv.credential.device)
    );
    assert!(!h.management.handed_over);
    assert!(session.tv.connection.close_reason().is_none());
    Ok(())
}

#[tokio::test]
async fn take_over_close_spares_a_game_outside_the_confirmation() -> Result<()> {
    let session = Session::watched().await?;
    let mut h = session.host.lock().await;
    for (expected_game, expected_device, error) in [
        (
            "hades",
            session.tv.credential.device.as_str(),
            "a different game is running now",
        ),
        (
            "cup",
            session.phone.credential.device.as_str(),
            "a different device holds the game now",
        ),
    ] {
        let close = serde_json::from_value(serde_json::json!({
            "op": "close", "expected_game": expected_game, "expected_device": expected_device,
        }))?;
        let reply = management_operation(&mut h, close, &session.server).await?;
        assert_eq!(reply["ok"], false);
        assert_eq!(reply["error"], error);
        assert_eq!(reply["status"]["running"], "cup");
        assert_eq!(h.supervisor.game.as_deref(), Some("cup"));
        assert!(h.owner_connection.is_some());
    }
    Ok(())
}

#[tokio::test]
async fn take_over_refused_for_hdr_game_leaves_old_screen_attached() -> Result<()> {
    let session = Session::watched().await?;
    let owner_connection = {
        let mut h = session.host.lock().await;
        let config = h.management.session_config.as_mut().unwrap();
        config.video.hdr = true;
        config.video.codec = mss_media::VideoCodec::Hevc;
        h.owner_connection
    };
    let target = StreamTarget {
        quality: Some(quality::VideoOffer::from_codecs(
            &[mss_media::VideoCodec::Hevc],
            false,
        )),
        ..StreamTarget::with_live_output(None, &mss_media::VideoConfig::default())
    };
    for offer in [Some(target), None] {
        let refused = session.phone.launch("cup", true, offer).await?;
        assert!(!refused.ok);
        assert_eq!(
            refused.error.as_ref().and_then(QualityRefusal::from_wire),
            Some(QualityRefusal::StreamResumeMismatch)
        );
    }
    assert!(session.tv.connection.close_reason().is_none());
    let h = session.host.lock().await;
    assert_eq!(
        h.supervisor.owner(),
        Some(session.tv.credential.device.as_str())
    );
    assert_eq!(h.owner_connection, owner_connection);
    Ok(())
}

#[tokio::test]
async fn old_screen_disconnect_after_hand_over_keeps_new_owner() -> Result<()> {
    let session = Session::watched().await?;
    let late_tv = session.add_screen("TV").await?;
    let launched = session.phone.launch("cup", true, None).await?;
    assert_eq!(launched.message, OWN_SESSION_RUNNING);
    assert!(session.phone.resume().await?.ok);
    let phone_connection = session.host.lock().await.owner_connection;
    assert!(phone_connection.is_some());
    assert!(late_tv.send(Action::Disconnect).await?.ok);
    let h = session.host.lock().await;
    assert_eq!(h.owner_connection, phone_connection);
    assert_eq!(
        h.supervisor.owner(),
        Some(session.phone.credential.device.as_str())
    );
    assert!(
        !h.supervisor
            .should_close(Instant::now() + Duration::from_secs(60))
    );
    Ok(())
}

#[tokio::test]
async fn a_second_device_takes_the_game_from_the_first() -> Result<()> {
    for launch_first in [false, true] {
        let session = Session::waiting().await?;
        let laptop = session.add_screen("Laptop").await?;
        if launch_first {
            let claimed = session.phone.launch("cup", false, None).await?;
            assert_eq!(claimed.message, OWN_SESSION_RUNNING);
        } else {
            assert!(session.phone.resume().await?.ok);
        }
        let moved = laptop.launch("cup", false, None).await?;
        assert_eq!(moved.message, OWN_SESSION_RUNNING);
        assert!(laptop.resume().await?.ok);
        assert_eq!(
            session.host.lock().await.supervisor.owner(),
            Some(laptop.credential.device.as_str())
        );
    }
    Ok(())
}

#[tokio::test]
async fn waiting_other_game_is_refused_then_replaced() -> Result<()> {
    let session = Session::waiting().await?;
    let refused = session.phone.launch("hades", false, None).await?;
    assert!(!refused.ok);
    assert_eq!(refused.message, "Cuphead is still running.");
    assert_eq!(
        refused.error,
        Some(serde_json::json!({
            "code": "game-waiting", "category": "conflict", "game": "Cuphead", "device": "TV",
            "game_id": "cup", "device_id": mygs_host::group::client_id(&session.tv.credential.device),
        }))
    );
    assert_eq!(refused.running.as_deref(), Some("cup"));

    // The new launch reaches game resolution after closing Cuphead. The catalog
    // is empty so it stops there, before spawning any game or media processes.
    let replacement = session
        .phone
        .send(serde_json::from_value(serde_json::json!({
            "type": "launch", "game": "hades", "take_over": true,
            "take_over_from": {"game": "cup", "device": mygs_host::group::client_id(&session.tv.credential.device)},
        }))?)
        .await?;
    assert!(!replacement.ok);
    assert_eq!(
        replacement.error,
        Some(serde_json::json!({"code":"game-unknown","category":"internal"}))
    );
    assert!(replacement.running.is_none());
    Ok(())
}

#[tokio::test]
async fn handed_over_stream_fits_a_smaller_screen() -> Result<()> {
    let session = Session::waiting().await?;
    {
        let mut h = session.host.lock().await;
        let config = h.management.session_config.as_mut().unwrap();
        config.video.width = 3840;
        config.video.height = 2160;
        config.video.fps = 60;
        h.management.stream_target = Some(StreamTarget::with_live_output(None, &config.video));
        h.management.source_output_changed = true;
    }
    assert!(session.phone.resume().await?.ok);
    let mut capabilities = ClientCapabilities {
        max_width: 2400,
        max_height: 1080,
        max_fps: 120,
        target_resolution: true,
        ..Default::default()
    };
    let reply = session
        .phone
        .send(Action::Stream {
            capabilities: capabilities.clone(),
        })
        .await?;
    // Stream gets past negotiation to the media attachment, which has no process in this fixture.
    assert!(!reply.ok);
    assert_eq!(
        reply.error,
        Some(serde_json::json!({"code":"not-playing","category":"conflict"}))
    );
    let h = session.host.lock().await;
    let (video, _) = screen_video(&h, &mut capabilities, None, false)?;
    assert_eq!((video.width, video.height, video.fps), (1920, 1080, 60));
    Ok(())
}

/// A hand-over under the owner's Maximum resolution keeps main's picture: a 1080p session moved to
/// a 3440x1440 desktop stays 1920x1080 instead of fitting inside 1920x804.
#[tokio::test]
async fn a_handed_over_stream_under_a_resolution_limit_keeps_its_picture() -> Result<()> {
    let session = Session::waiting().await?;
    {
        let mut h = session.host.lock().await;
        h.config.limits = mygs_host::quality::StreamLimits::from_prefs(80, "1080p");
        let config = h.management.session_config.as_mut().unwrap();
        config.video.width = 1920;
        config.video.height = 1080;
        config.video.fps = 60;
        h.management.stream_target = Some(StreamTarget::with_live_output(None, &config.video));
    }
    assert!(session.phone.resume().await?.ok);
    let mut h = session.host.lock().await;
    h.management.handed_over = true;
    let mut capabilities = ClientCapabilities {
        max_width: 3440,
        max_height: 1440,
        max_fps: 60,
        target_resolution: true,
        ..Default::default()
    };
    device_stream_worker::apply(&h, "desktop", 0, &mut capabilities)?;
    let (video, _) = screen_video(&h, &mut capabilities, None, false)?;
    assert_eq!((video.width, video.height), (1920, 1080));
    Ok(())
}

/// Play here on the host itself: its own screen gets the fixed loopback rate and
/// no adaptive steps, within the owner's host-wide maximum.
#[tokio::test]
async fn the_self_stream_gets_the_loopback_rate_and_no_adaptive_steps() -> Result<()> {
    let session = Session::waiting().await?;
    assert!(session.phone.resume().await?.ok);
    let mut h = session.host.lock().await;
    h.config.limits = mygs_host::quality::StreamLimits::from_prefs(80, "none");
    let caps = || ClientCapabilities {
        max_width: 1920,
        max_height: 1080,
        max_fps: 60,
        ..Default::default()
    };
    let (video, adaptive) = screen_video(&h, &mut caps(), None, true)?;
    assert!(!adaptive);
    assert_eq!(
        video.bitrate_kbps,
        mygs_host::runtime::loopback_kbps(&video, Some(80_000))
    );
    let (other, _) = screen_video(&h, &mut caps(), None, false)?;
    assert!(other.bitrate_kbps < video.bitrate_kbps);
    Ok(())
}

#[tokio::test]
async fn close_unwatched_only_spares_a_watched_game() -> Result<()> {
    let session = Session::watched().await?;
    let close = || management::Request::Close {
        unwatched_only: true,
        expected_game: None,
        expected_device: None,
    };
    {
        let mut h = session.host.lock().await;
        let error = management_operation(&mut h, close(), &session.server)
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "a screen is watching the game");
        assert!(h.supervisor.is_running());
        assert!(h.owner_connection.is_some());
    }
    assert!(session.tv.send(Action::Disconnect).await?.ok);
    let mut h = session.host.lock().await;
    assert_eq!(
        management_operation(&mut h, close(), &session.server).await?["ok"],
        true
    );
    assert!(!h.supervisor.is_running());
    Ok(())
}

#[tokio::test]
async fn self_stream_credential_refused_off_loopback() -> Result<()> {
    let session = Session::watched().await?;
    let desktop = session.self_screen().await?;
    assert!(desktop.send(Action::Status).await?.ok);
    let h = session.host.lock().await;
    assert!(!group_sync::granted(
        &h,
        &desktop.credential,
        "192.0.2.1".parse()?
    ));
    assert!(group_sync::granted(
        &h,
        &desktop.credential,
        "127.0.0.1".parse()?
    ));
    Ok(())
}

/// After Continue here the resize's format event reaches the host's own screen only over
/// session events, so Status lists `session-live-v1`; nothing else live is offered or allowed.
#[tokio::test]
async fn self_stream_lists_session_events_but_changes_nothing_live() -> Result<()> {
    let session = Session::watched().await?;
    let desktop = session.self_screen().await?;
    let status = desktop.send(Action::Status).await?;
    let listed = status.server_capabilities.unwrap_or_default();
    assert!(listed.iter().any(|c| c == live_apply::CAPABILITY));
    assert!(
        listed
            .iter()
            .any(|c| c == mss_transport::CAPTURE_FALLBACK_CAPABILITY)
    );
    for withheld in [
        route_path::CAPABILITY,
        game_follow::CAPABILITY,
        connection_test::CAPABILITY,
    ] {
        assert!(!listed.iter().any(|c| c == withheld), "{withheld}");
    }
    let values = serde_json::Map::from_iter([("display.resolution".into(), "auto".into())]);
    let applied = desktop
        .send(Action::SessionSettingsApply { values })
        .await?;
    assert!(!applied.ok);
    assert_eq!(applied.message, take_over_worker::SELF_STREAM_REFUSAL);
    Ok(())
}

#[tokio::test]
async fn self_stream_cannot_launch_a_new_game() -> Result<()> {
    let session = Session::waiting().await?;
    let desktop = session.self_screen().await?;
    for (game, take_over) in [("cup", false), ("hades", true)] {
        let reply = desktop.launch(game, take_over, None).await?;
        assert!(!reply.ok);
        assert_eq!(
            reply.message,
            "This PC can only continue a game another device started."
        );
        assert_eq!(reply.running.as_deref(), Some("cup"));
    }
    assert!(
        !desktop.resume().await?.ok,
        "Resume alone cannot claim the game"
    );
    assert_eq!(
        session.host.lock().await.supervisor.owner(),
        Some(session.tv.credential.device.as_str())
    );
    Ok(())
}

#[tokio::test]
async fn self_stream_takes_over_the_running_game() -> Result<()> {
    let session = Session::watched().await?;
    let desktop = session.self_screen().await?;
    let launched = desktop.launch("cup", true, None).await?;
    assert_eq!(launched.message, OWN_SESSION_RUNNING);
    let closed =
        tokio::time::timeout(Duration::from_secs(3), session.tv.connection.closed()).await?;
    let quinn::ConnectionError::ApplicationClosed(close) = closed else {
        panic!("expected application close, got {closed:?}");
    };
    assert_eq!(continued_on(&close.reason).as_deref(), Some("GamingPc"));
    assert!(desktop.resume().await?.ok);
    assert!(!desktop.send(Action::Close).await?.ok);
    assert!(desktop.send(Action::Disconnect).await?.ok);
    let h = session.host.lock().await;
    assert_eq!(
        h.supervisor.owner(),
        Some(desktop.credential.device.as_str())
    );
    assert_eq!(h.supervisor.game.as_deref(), Some("cup"));
    assert!(h.owner_connection.is_none());
    Ok(())
}

#[tokio::test]
async fn self_stream_credential_is_dropped_when_the_game_ends() -> Result<()> {
    let session = Session::waiting().await?;
    let desktop = session.self_screen().await?;
    let mut h = session.host.lock().await;
    let loopback = "127.0.0.1".parse()?;
    assert!(group_sync::granted(&h, &desktop.credential, loopback));
    close_owned_session(&mut h, mss_transport::CloseReason::ClosedByMygs).await?;
    assert!(!group_sync::granted(&h, &desktop.credential, loopback));
    assert!(!h.connection_authorized(&desktop.credential.device));
    h.supervisor
        .start("cup".into(), session.tv.credential.device.clone())?;
    assert!(!group_sync::granted(&h, &desktop.credential, loopback));
    Ok(())
}

#[tokio::test]
async fn self_stream_is_not_listed() -> Result<()> {
    let session = Session::watched().await?;
    let desktop = session.self_screen().await?;
    let next = session.self_screen().await?;
    assert_eq!(desktop.credential.device, next.credential.device);
    assert!(desktop.credential.token == next.credential.token);
    assert_eq!(
        desktop.launch("cup", true, None).await?.message,
        OWN_SESSION_RUNNING
    );
    let h = session.host.lock().await;
    let status = management_status(&h);
    assert!(status["owner_uuid"].is_null());
    assert_eq!(status["watched"], true);
    assert_eq!(status["self_stream"], true);
    assert_eq!(status["self_stream_owner"], desktop.credential.device);
    assert_eq!(status["connections"], serde_json::json!([]));
    let listed = status["paired_devices"].as_array().unwrap();
    assert_eq!(listed.len(), h.management.clients.len());
    assert!(
        !listed
            .iter()
            .any(|c| c["id"] == desktop.credential.device.as_str())
    );
    assert!(
        !h.management
            .clients
            .contains_key(&desktop.credential.device)
    );
    Ok(())
}

/// The host's own screen opens session events while its Play here is staged, before it owns the
/// game; refusing them made the client give up before the first picture.
#[tokio::test]
async fn self_stream_subscribes_while_its_switch_is_staged() -> Result<()> {
    let session = Session::watched().await?;
    let desktop = session.self_screen().await?;
    let refused = desktop.send(Action::SessionEvents {}).await?;
    assert_eq!(refused.message, take_over_worker::SELF_STREAM_REFUSAL);
    {
        let mut h = session.host.lock().await;
        h.management.switch = Some(mygs_host::screen_switch::Pending::new(
            desktop.credential.device.as_str(),
            None,
            Instant::now(),
        ));
        assert!(take_over_worker::permits_self_stream(
            &h,
            &desktop.credential.device,
            &Action::SessionEvents {}
        ));
        assert!(!take_over_worker::permits_self_stream(
            &h,
            &desktop.credential.device,
            &Action::Disconnect
        ));
    }
    Ok(())
}

/// Staged Play here: until the new screen has a picture the game stays
/// on the old one; without a picture the new screen is closed with `switch-no-picture` and
/// the old screen never stopped.
#[tokio::test]
async fn a_staged_switch_without_a_picture_leaves_the_game_on_the_old_screen() -> Result<()> {
    let session = Session::watched().await?;
    let phone = session.connection_of(&session.phone).await?;
    let tv = session.connection_of(&session.tv).await?;
    {
        let mut h = session.host.lock().await;
        let mut pending = mygs_host::screen_switch::Pending::new(
            session.phone.credential.device.as_str(),
            None,
            Instant::now(),
        );
        pending.staged = Some(phone);
        h.management.switch = Some(pending);
    }
    // The phone's Resume belongs to the switch: nothing moves yet.
    assert!(session.phone.resume().await?.ok);
    {
        let mut h = session.host.lock().await;
        assert_eq!(
            h.supervisor.owner(),
            Some(session.tv.credential.device.as_str())
        );
        assert_eq!(h.owner_connection, Some(tv));
        let pending = h.management.switch.take().expect("still waiting");
        super::switch_worker::abandon(
            &mut h,
            pending,
            mygs_store_contract::codes::SWITCH_NO_PICTURE,
        );
        assert_eq!(
            h.supervisor.owner(),
            Some(session.tv.credential.device.as_str())
        );
        assert_eq!(h.owner_connection, Some(tv));
    }
    let closed =
        tokio::time::timeout(Duration::from_secs(3), session.phone.connection.closed()).await?;
    let quinn::ConnectionError::ApplicationClosed(close) = closed else {
        panic!("expected application close, got {closed:?}");
    };
    assert_eq!(
        close.error_code.into_inner(),
        u64::from(CloseReason::StreamFailed.code())
    );
    assert_eq!(&close.reason[..], b"switch-no-picture");
    assert!(session.tv.connection.close_reason().is_none());
    Ok(())
}

/// Play here on a stream the new device cannot be staged on hands over at once, with the
/// offer its Launch made: an HDR game moves to a device that plays HDR.
#[tokio::test]
async fn an_unstaged_switch_hands_an_hdr_game_over_with_the_launch_offer() -> Result<()> {
    let session = Session::watched().await?;
    let offer = quality::VideoOffer {
        hdr_hevc: true,
        ..quality::VideoOffer::from_codecs(&[mss_media::VideoCodec::Hevc], true)
    };
    {
        let mut h = session.host.lock().await;
        let config = h.management.session_config.as_mut().unwrap();
        config.video.hdr = true;
        config.video.codec = mss_media::VideoCodec::Hevc;
        h.management.switch = Some(mygs_host::screen_switch::Pending::new(
            session.phone.credential.device.as_str(),
            Some(offer),
            Instant::now(),
        ));
    }
    // No running stream to stage on: the Stream takes the immediate hand-over.
    let _ = session
        .phone
        .send(Action::Stream {
            capabilities: ClientCapabilities::default(),
        })
        .await?;
    let h = session.host.lock().await;
    assert_eq!(
        h.supervisor.owner(),
        Some(session.phone.credential.device.as_str())
    );
    assert!(h.management.switch.is_none());
    Ok(())
}

/// A cut-over that fails tells the new screen why: it left, or its stream ended.
#[tokio::test]
async fn a_failed_cut_over_names_its_cause() -> Result<()> {
    let session = Session::watched().await?;
    let phone = session.connection_of(&session.phone).await?;
    let mut h = session.host.lock().await;
    let mut pending = mygs_host::screen_switch::Pending::new(
        session.phone.credential.device.as_str(),
        None,
        Instant::now(),
    );
    pending.staged = Some(usize::MAX);
    let cause = |result: Result<bool, (&'static str, anyhow::Error)>| result.unwrap_err().0;
    assert_eq!(
        cause(super::switch_worker::cut_over(&mut h, &pending, None).await),
        mygs_store_contract::codes::CANCELLED
    );
    pending.staged = Some(phone);
    assert_eq!(
        cause(super::switch_worker::cut_over(&mut h, &pending, None).await),
        mygs_store_contract::codes::SWITCH_NO_PICTURE
    );
    assert_eq!(
        h.supervisor.owner(),
        Some(session.tv.credential.device.as_str())
    );
    Ok(())
}
