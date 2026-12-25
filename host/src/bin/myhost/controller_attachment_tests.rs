//! An attached controllers connection, through the real dispatcher and QUIC on loopback.
//! The game is only session state; no process, capture, emulator or controller is involved.
use super::*;

async fn ask(connection: &quinn::Connection, action: Action) -> Result<serde_json::Value> {
    let request = Request {
        version: 1,
        credential: StreamGrant::default(),
        action,
    };
    mss_transport::request(connection, &request).await
}

#[tokio::test]
async fn an_attached_connection_cannot_close_or_use_features() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let directory = tempfile::tempdir()?;
    std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700))?;
    let socket = directory.path().join("api.sock");
    let owner_ipc = tokio::net::UnixListener::bind(&socket)?;
    let identity = ServerIdentity::load_or_create(directory.path().join("identity"))?;
    let server = bind_server("127.0.0.1:0".parse()?, &identity)?;
    let config = HostConfig {
        integration: Some(IntegrationConfig {
            api_socket: socket,
            management_socket: directory.path().join("management.sock"),
            local_game_lock: directory.path().join("game.lock"),
        }),
        ..Default::default()
    };
    let mut fixture = Host {
        management: ManagementState {
            fixture_session: Some("s1".into()),
            ..Default::default()
        },
        config,
        ..Host::fixture(directory.path())
    };
    let member = group_sync::fixture::member(&mut fixture, "fixture");
    let device = member.fingerprint();
    // The same device owns the game: being that device must not let the attachment close it.
    fixture.supervisor.start("fixture".into(), device.clone())?;
    let host = Arc::new(Mutex::new(fixture));
    let (server_host, server_endpoint) = (host.clone(), server.clone());
    let serving = tokio::spawn(async move {
        let mut served = tokio::task::JoinSet::new();
        for _ in 0..2 {
            let connection = server_endpoint.accept().await.unwrap().await?;
            served.spawn(serve_connection(server_host.clone(), connection));
        }
        while served.join_next().await.is_some() {}
        Ok::<_, anyhow::Error>(())
    });
    let (owner_endpoint, owner) =
        connect_as(server.local_addr()?, identity.certificate_der(), &member).await?;
    let (pads_endpoint, pads) =
        connect_as(server.local_addr()?, identity.certificate_der(), &member).await?;
    let status = ask(&owner, Action::Status).await?;
    assert!(
        status["server_capabilities"]
            .as_array()
            .unwrap()
            .contains(&controller_attachments::CAPABILITY.into())
    );

    // A stale instance is refused and the connection keeps its plain role.
    let stale = ask(
        &pads,
        Action::AttachControllers {
            session_id: "s0".into(),
            arrivals: vec![],
        },
    )
    .await?;
    assert_eq!(
        stale,
        serde_json::json!({"ok":false,"reason":"stale_session"})
    );
    let attach = || Action::AttachControllers {
        session_id: "s1".into(),
        arrivals: vec![],
    };
    let attached = ask(&pads, attach()).await?;
    assert_eq!(attached, serde_json::json!({"ok":true,"epoch":1}));

    let role = serde_json::json!({"ok":false,"reason":"role"});
    let swap = || Action::SwapControllers {
        session_id: "s1".into(),
        players: [1, 2],
        roster: 0,
    };
    let refused = [
        Action::Close,
        Action::Status,
        Action::Resume {
            controller_identity: None,
        },
        Action::Stream {
            capabilities: Default::default(),
        },
        super::remote_close_tests::launch("fixture"),
        Action::Feature {
            request: feature::FeatureRequest {
                request_id: 7,
                method: "POST".into(),
                path: format!("/mygs/v1/games/{}/actions/fetch", "a".repeat(64)),
                body: None,
                if_none_match: None,
            },
        },
        // A GET is admitted without the host mutex, never past the role.
        Action::Feature {
            request: feature::FeatureRequest {
                request_id: 8,
                method: "GET".into(),
                path: "/mygs/v1/library".into(),
                body: None,
                if_none_match: None,
            },
        },
        swap(),
    ];
    for action in refused {
        assert_eq!(ask(&pads, action).await?, role);
    }
    // The launching device's plain connection is asked, but no game of MyGS runs here.
    let refused = ask(&owner, swap()).await?;
    assert_eq!(
        (&refused["ok"], &refused["message"]),
        (&false.into(), &"not_owner".into())
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(50), owner_ipc.accept())
            .await
            .is_err(),
        "a feature request reached the owner"
    );
    {
        let mut h = host.lock().await;
        assert!(h.supervisor.is_running(), "the game still runs");
        assert!(h.management.close_fences.is_empty(), "no close fence");
        assert!(h.connection_authorized(&device), "still a member");
        assert_eq!(
            h.management
                .controller_attachments
                .live(&device, "s1")
                .map(|a| a.epoch),
            Some(1)
        );
        // Datagrams: the attached connection reaches pads only, the plain one nothing.
        let pads_id = h
            .management
            .controller_attachments
            .live(&device, "s1")
            .unwrap()
            .connection;
        let lane = attachments::lane(&h, pads_id).expect("an attached lane");
        assert!(matches!(&lane, attachments::Lane::Pads(pads) if *pads == device));
        assert!(lane.allows(MediaKind::Input) && lane.allows(MediaKind::HidInput));
        assert!(!lane.allows(MediaKind::Control), "no keyframe or metrics");
        let owner_id = *h.management.peers.keys().find(|&&c| c != pads_id).unwrap();
        assert!(attachments::lane(&h, owner_id).is_none(), "not the screen");
        // The management view names the game instance the attachment joined and who joined.
        assert_eq!(
            management_status(&h)["controller_roster"],
            serde_json::json!({"instance":"s1","game":"fixture","screen":null,"local":false,"players":[],
                "attached":[mygs_host::group::client_id(&device)],"revision":null,"slots":null})
        );
        // The device that started the stream is the screen (the host's desktop names it).
        h.owner_connection = Some(owner_id);
        assert_eq!(
            attachments::roster(&h)["screen"],
            serde_json::json!(mygs_host::group::client_id(&device))
        );
        h.owner_connection = None;
    }
    // A reliable departure is the attached connection's; a plain one has none to send.
    let depart = || Action::DepartControllers {
        departures: vec![(0, 1)],
    };
    assert_eq!(ask(&pads, depart()).await?, serde_json::json!({"ok":true}));
    assert_eq!(ask(&owner, depart()).await?, role);
    // A retry after a lost reply is the same attachment.
    assert_eq!(ask(&pads, attach()).await?, attached);
    // The owner's own connection cannot join as controllers while the pads hold them.
    assert_eq!(
        ask(&owner, attach()).await?,
        serde_json::json!({"ok":false,"reason":"busy"})
    );
    assert_eq!(
        ask(&pads, Action::Disconnect).await?,
        serde_json::json!({"ok":true})
    );
    assert!(
        host.lock()
            .await
            .management
            .controller_attachments
            .live(&device, "s1")
            .is_none()
    );
    {
        let h = host.lock().await;
        let all: Vec<_> = h.management.peers.keys().copied().collect();
        assert!(
            all.iter().all(|&c| attachments::lane(&h, c).is_none()),
            "input stops on Leave"
        );
    }
    assert_eq!(
        management_status(&*host.lock().await)["controller_roster"]["attached"],
        serde_json::json!([])
    );
    // Leaving keeps the role: the connection still cannot close.
    assert_eq!(ask(&pads, Action::Close).await?, role);

    let closed: Reply = mss_transport::request(
        &owner,
        &Request {
            version: 1,
            credential: StreamGrant::default(),
            action: Action::Close,
        },
    )
    .await?;
    assert!(closed.ok, "{}", closed.message);
    assert!(!host.lock().await.supervisor.is_running());
    host.lock().await.management.fixture_session = None;
    assert!(management_status(&*host.lock().await)["controller_roster"].is_null());

    owner.close(0u32.into(), b"fixture complete");
    pads.close(0u32.into(), b"fixture complete");
    let _ = serving.await?;
    owner_endpoint.close(0u32.into(), b"fixture complete");
    pads_endpoint.close(0u32.into(), b"fixture complete");
    server.close(0u32.into(), b"fixture complete");
    Ok(())
}

/// A game played on the host's own screen (`myhost local-launch`): the daemon names it,
/// the roster lists it for Join, and its end takes the seats away.
#[tokio::test]
async fn a_local_game_is_joinable_while_the_daemon_reports_it() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let mut host = Host::fixture(directory.path());
    assert_eq!(attachments::roster(&host), serde_json::Value::Null);
    assert_eq!(pace::load(&host), pace::Load::Idle);
    let local = || Some(("game-a".to_owned(), "local-1".to_owned()));
    attachments::local_game(&mut host, local(), Default::default(), None, false);
    // The sleeping worker loop is woken at once.
    let began = host.management.began.clone();
    tokio::time::timeout(Duration::ZERO, began.notified()).await?;
    assert_eq!(pace::load(&host), pace::Load::NoPads);
    assert_eq!(attachments::running_session(&host), Some("local-1"));
    let roster = attachments::roster(&host);
    assert_eq!(roster["instance"], "local-1");
    assert_eq!(roster["game"], "game-a");
    assert_eq!(roster["local"], true);
    assert_eq!(roster["screen"], serde_json::Value::Null);
    // The same report again keeps the seats; another game's replaces them.
    attachments::local_game(&mut host, local(), Default::default(), None, false);
    assert_eq!(attachments::running_session(&host), Some("local-1"));
    attachments::local_game(
        &mut host,
        Some(("game-b".into(), "local-2".into())),
        Default::default(),
        None,
        false,
    );
    assert_eq!(attachments::roster(&host)["instance"], "local-2");
    attachments::local_game(&mut host, None, Default::default(), None, false);
    assert_eq!(pace::load(&host), pace::Load::Idle);
    assert_eq!(attachments::running_session(&host), None);
    assert_eq!(attachments::roster(&host), serde_json::Value::Null);
    Ok(())
}

/// Local takeover asked for where the worker cannot hold a view (no guardian beside the test
/// binary): the game still gets its seats, no socket goes back, and it plays native.
#[tokio::test]
async fn a_takeover_the_worker_cannot_hold_plays_native() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let mut host = Host::fixture(directory.path());
    let local = Some(("game-a".to_owned(), "local-1".to_owned()));
    let view = attachments::local_game(&mut host, local, Default::default(), None, true);
    assert_eq!(view, None);
    let pads = host.management.local_pads.as_ref().unwrap();
    assert!(pads.view_socket().is_none());
    assert_eq!(attachments::running_session(&host), Some("local-1"));
    Ok(())
}
