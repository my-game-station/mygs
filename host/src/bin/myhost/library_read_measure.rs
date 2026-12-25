//! Measurement, not a check: how long a paired device's library read takes while a launch
//! or a close holds the host, on a made-up library of 2,000 games. Run alone:
//! `-- --ignored --nocapture library_read_measure`.
use super::*;
use tokio::io::AsyncWriteExt;

const GAMES: usize = 2000;
// Made-up hold times: a launch's admission and start, a close's teardown up to the reap limit.
const HOLDS: [(&str, u64); 3] = [("idle", 0), ("launch", 3000), ("close", 8000)];
const READS: u64 = 4;

fn library() -> Vec<u8> {
    let games: Vec<_> = (0..GAMES)
        .map(|i| serde_json::json!({"id": format!("game-{i}"), "title": format!("Made-up game {i}"), "installed": i % 3 == 0, "size": i * 1_048_576}))
        .collect();
    serde_json::to_vec(&games).unwrap()
}

#[tokio::test]
#[ignore = "measurement"]
async fn library_read_while_the_host_is_held() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let directory = tempfile::tempdir()?;
    std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700))?;
    let socket = directory.path().join("api.sock");
    let owner = tokio::net::UnixListener::bind(&socket)?;
    std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600))?;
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
        config,
        ..Host::fixture(directory.path())
    };
    let member = group_sync::fixture::member(&mut fixture, "fixture");
    let host = Arc::new(Mutex::new(fixture));
    // The app's side: every forwarded read gets the made-up library.
    let body = library();
    tokio::spawn(async move {
        while let Ok((mut ipc, _)) = owner.accept().await {
            let body = body.clone();
            tokio::spawn(async move {
                let _: serde_json::Value = feature::read_header(&mut ipc).await?;
                let header = format!(
                    "{{\"status\":200,\"content_type\":\"application/json\",\"length\":{}}}\n",
                    body.len()
                );
                ipc.write_all(header.as_bytes()).await?;
                ipc.write_all(&body).await?;
                ipc.shutdown().await?;
                Ok::<_, anyhow::Error>(())
            });
        }
    });
    // Read before any hold, as the accept loop holds them: a new connection takes no lock.
    let (group, view) = {
        let h = host.lock().await;
        (
            h.management.group.clone(),
            h.management.feature_view.clone(),
        )
    };
    let connect = || {
        let (host, group, view, server, identity, member) = (
            host.clone(),
            group.clone(),
            view.clone(),
            server.clone(),
            identity.certificate_der().to_vec(),
            &member,
        );
        async move {
            let serving = tokio::spawn({
                let server = server.clone();
                async move {
                    serve_connection_since(
                        host,
                        group,
                        view,
                        server.accept().await.unwrap().await?,
                        Instant::now(),
                        std::net::Ipv4Addr::UNSPECIFIED.into(),
                    )
                    .await
                }
            });
            let (endpoint, connection) =
                connect_as(server.local_addr()?, &identity, member).await?;
            Ok::<_, anyhow::Error>((endpoint, connection, serving))
        }
    };
    let read = |connection: quinn::Connection, request_id: u64| async move {
        let started = Instant::now();
        let (mut send, mut recv) = connection.open_bi().await?;
        let request = feature::FeatureRequest {
            request_id,
            method: "GET".into(),
            path: "/mygs/v1/library".into(),
            body: None,
            if_none_match: None,
        };
        write_json(
            &mut send,
            &Request {
                version: 1,
                credential: StreamGrant::default(),
                action: Action::Feature { request },
            },
        )
        .await?;
        send.shutdown().await?;
        let response = feature::read_response(&mut recv).await?;
        anyhow::ensure!(response.header.status == 200 && response.body.len() > GAMES * 50);
        Ok::<_, anyhow::Error>(started.elapsed())
    };
    let (_endpoint, admitted, _serving) = connect().await?;
    let status: Reply = request(
        &admitted,
        &Request {
            version: 1,
            credential: StreamGrant::default(),
            action: Action::Status,
        },
    )
    .await?;
    assert!(status.ok);
    read(admitted.clone(), 1).await?;
    let mut id = 10;
    for (label, hold) in HOLDS {
        let held = host.clone().lock_owned().await;
        let start = tokio::time::Instant::now();
        let release = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(hold)).await;
            drop(held);
        });
        // A device that connects now: its first request is the read.
        let (_fresh_endpoint, fresh, _fresh_serving) = connect().await?;
        let fresh_read = tokio::spawn(read(fresh, 2));
        // Reads spread over the hold, each on its own stream as the app sends them.
        let reads: Vec<_> = (0..READS)
            .map(|i| {
                id += 1;
                let (connection, at) = (
                    admitted.clone(),
                    start + Duration::from_millis(hold * i / READS),
                );
                tokio::spawn(async move {
                    tokio::time::sleep_until(at).await;
                    read(connection, id).await
                })
            })
            .collect();
        let mut times = Vec::new();
        for read in reads {
            times.push(read.await??.as_millis());
        }
        let fresh_ms = fresh_read.await??.as_millis();
        release.await?;
        println!(
            "MEASURE {label} hold={hold}ms admitted_reads_ms={times:?} new_connection_read_ms={fresh_ms}"
        );
    }
    server.close(0u32.into(), b"measurement complete");
    Ok(())
}
