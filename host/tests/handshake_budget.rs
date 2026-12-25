//! Loopback-only TLS admission regression. No games, devices, or application input.
#[path = "support/pinned_host.rs"]
mod pinned_host;
use anyhow::{Context, Result, ensure};
use mss_transport::{ServerIdentity, connect_as, request};
use mygs_host::{Action, HostConfig, Reply, Request, StreamGrant};
use pinned_host::*;
use std::{
    collections::HashSet,
    os::unix::fs::PermissionsExt,
    process::Stdio,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

#[tokio::test]
async fn abandoned_initials_release_host_slots_within_absolute_handshake_budget() -> Result<()> {
    let directory = tempfile::tempdir()?;
    std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700))?;
    let socket = std::net::UdpSocket::bind("127.0.0.1:0")?;
    let address = socket.local_addr()?;
    drop(socket);
    let identity = ServerIdentity::load_or_create(directory.path().join("identity"))?;
    let credential = StreamGrant {
        device: "loopback-fixture".into(),
        token: "ab".repeat(32),
    };
    let config = HostConfig {
        bind: address,
        encoder_probe: false,
        ..Default::default()
    };
    config.save(&directory.path().join("host.json"))?;
    let mut host = mygs_host_async()
        .arg("worker")
        .arg(directory.path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let result=async {
        let mut endpoints=vec![];
        // Seed independent endpoints through the public pinned connection API.
        // Reuse their installed client configs for the abandoned handshakes below.
        for index in 0..32 {
            let mut connected=None;
            for _ in 0..20 {
                match connect_as(address,identity.certificate_der(),&identity).await {
                    Ok(peer)=>{connected=Some(peer);break;},
                    Err(error)=>{ensure!(host.try_wait()?.is_none(),"fixture host exited: {error}");tokio::time::sleep(Duration::from_millis(20)).await;}
                }
            }
            let (endpoint,connection)=connected.with_context(||format!("seed endpoint{index}"))?;
            let reply:Reply=request(&connection,&Request{version:1,credential:credential.clone(),action:Action::List}).await?;
            ensure!(reply.ok && reply.games.is_empty(),"empty fixture host setup failed");
            connection.close(0u32.into(),b"seed complete");endpoints.push(endpoint);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        let capture=tokio::net::UdpSocket::bind("127.0.0.1:0").await?;
        let proxy=capture.local_addr()?;
        let forwarded=Arc::new(AtomicUsize::new(0));let observed=forwarded.clone();
        let (stop,mut stopped)=tokio::sync::oneshot::channel();
        let relay=tokio::spawn(async move {
            let mut clients=HashSet::new();let mut bytes=vec![0;65536];
            loop {tokio::select!{
                _=&mut stopped=>break,
                received=capture.recv_from(&mut bytes)=>{
                    let (count,peer)=received?;
                    // Drop every server reply and all client retransmissions. Only
                    // one real Initial per independent local endpoint reaches host.
                    if peer!=address && clients.insert(peer) {
                        ensure!(count>=1200 && bytes[0]&0xb0==0x80,"fixture expected a QUIC Initial");
                        capture.send_to(&bytes[..count],address).await?;
                        observed.fetch_add(1,Ordering::SeqCst);
                    }
                }
            }}
            Ok::<(),anyhow::Error>(())
        });
        let mut abandoned=vec![];
        for endpoint in &endpoints {abandoned.push(endpoint.connect(proxy,mss_transport::SERVER_NAME)?);}
        tokio::time::timeout(Duration::from_secs(2),async {
            while forwarded.load(Ordering::SeqCst)<32 {tokio::time::sleep(Duration::from_millis(5)).await;}
        }).await.context("not all Initials reached host")?;
        let began=Instant::now();
        tokio::time::sleep(Duration::from_millis(5500)).await;
        let probe=tokio::time::timeout(Duration::from_secs(2),async {
            let (endpoint,connection)=connect_as(address,identity.certificate_der(),&identity).await?;
            let reply:Reply=request(&connection,&Request{version:1,credential:credential.clone(),action:Action::List}).await?;
            ensure!(reply.ok && reply.games.is_empty(),"fresh client List rejected");
            connection.close(0u32.into(),b"probe complete");endpoint.close(0u32.into(),b"probe complete");
            Ok::<(),anyhow::Error>(())
        }).await.context("fresh legitimate client timed out after abandoned Initials").and_then(|r|r);
        eprintln!("handshake budget: forwarded={} abandoned Initials, held_ms={}, fresh_pinned_List={}",forwarded.load(Ordering::SeqCst),began.elapsed().as_millis(),match &probe{Ok(())=>"accepted".into(),Err(error)=>format!("rejected: {error:#}")});
        let _=stop.send(());let relayed=relay.await?;
        drop(abandoned);for endpoint in endpoints {endpoint.close(0u32.into(),b"fixture complete");}
        relayed?;probe?;Ok::<(),anyhow::Error>(())
    }.await;
    // This worker has an empty catalog and owns no processes other than itself.
    let _ = host.start_kill();
    let _ = host.wait().await;
    result
}
