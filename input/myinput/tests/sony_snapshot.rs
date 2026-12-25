//! Sony kernel source -> canonical snapshot -> pinned QUIC -> generic host SDL.
use anyhow::{Context, Result, ensure};
use mss_transport::*;
use myinput::*;
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, Instant},
};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
fn offer() -> DualSenseHidOffer {
    let time = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u64;
    let id = time.to_le_bytes();
    virtual_dualsense::synthetic_offer(
        format!("{time:016x}").repeat(4),
        [2, id[0], id[1], id[2], id[3], id[4]],
    )
}
async fn wait_host_node(host: &mut LinuxInjector) -> Result<PathBuf> {
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            for node in host.event_nodes()? {
                if PhysicalInput::open(&node).is_ok() {
                    return Ok::<_, anyhow::Error>(node);
                }
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await?
}
async fn read_sdl(
    binary: &Path,
    node: &Path,
    state: InputState,
    peers: (&quinn::Connection, &quinn::Connection),
    host: &mut LinuxInjector,
    tracker: &mut InputTracker,
    sequence: u64,
) -> Result<serde_json::Value> {
    let (client, server) = peers;
    host.release()?;
    let mut child = tokio::process::Command::new(binary)
        .arg(node)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let mut output = tokio::io::BufReader::new(child.stdout.take().context("SDL stdout missing")?);
    let mut ready = String::new();
    tokio::time::timeout(Duration::from_secs(3), output.read_line(&mut ready)).await??;
    ensure!(ready == "ready\n", "owned SDL device not ready");
    let bytes = serde_json::to_vec(&InputEnvelope {
        session_id: "sony-normalization".into(),
        sequence,
        state,
    })?;
    for packet in fragment_epoch(MediaKind::Input, 7, sequence, &bytes, 1200)? {
        client.send_datagram(packet)?;
    }
    let packet = tokio::time::timeout(Duration::from_secs(2), server.read_datagram()).await??;
    let frame = Reassembler::default()
        .push(&packet, Instant::now())?
        .context("input frame incomplete")?;
    host.apply_gamepad(&tracker.accept(decode_input_packet(&frame.payload)?, Instant::now())?)?;
    child
        .stdin
        .take()
        .context("SDL input missing")?
        .write_all(b"\n")
        .await?;
    child.stdout = Some(output.into_inner());
    let output = tokio::time::timeout(Duration::from_secs(3), child.wait_with_output()).await??;
    ensure!(output.status.success(), "SDL fixture failed");
    Ok(serde_json::from_slice(&output.stdout)?)
}
#[tokio::test]
#[ignore = "owned Sony UHID + generic uinput + SDL3 only; no physical devices/window/audio"]
async fn sony_square_and_triangle_keep_logical_x_y_through_generic_stream() -> Result<()> {
    ensure!(
        Path::new("/sys/module/hid_playstation").exists(),
        "requires preloaded driver"
    );
    let directory = std::env::temp_dir().join(format!(
        "mygs-sony-normalize-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
    ));
    std::fs::create_dir(&directory)?;
    let binary = directory.join("sdl-recorder");
    let flags = std::process::Command::new("pkg-config")
        .args(["--cflags", "--libs", "sdl3"])
        .output()?;
    let mut compile = std::process::Command::new("cc");
    compile
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sdl-gamepad-recorder.c"))
        .arg("-o")
        .arg(&binary)
        .args(String::from_utf8(flags.stdout)?.split_whitespace());
    ensure!(compile.status()?.success(), "SDL fixture compile failed");
    let mut source = uhid::UhidDualSense::create(offer())?;
    let source_node = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let _ = source.poll_outputs()?;
            for node in source.readiness()?.event_nodes {
                if let Ok(device) = evdev::Device::open(&node)
                    && device
                        .supported_keys()
                        .is_some_and(|keys| keys.contains(evdev::KeyCode::BTN_SOUTH))
                {
                    return Ok::<_, anyhow::Error>(node);
                }
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await??;
    let physical = PhysicalInput::open(&source_node)?;
    let kernel = evdev::Device::open(&source_node)?;
    let mut host = LinuxInjector::new()?;
    let host_node = wait_host_node(&mut host).await?;
    let identity = ServerIdentity::load_or_create(directory.join("identity"))?;
    let endpoint = bind_server("127.0.0.1:0".parse()?, &identity)?;
    let accept = async {
        endpoint
            .accept()
            .await
            .context("QUIC peer missing")?
            .await
            .map_err(anyhow::Error::from)
    };
    let (client, server) = tokio::join!(
        mss_transport::connect(endpoint.local_addr()?, identity.certificate_der()),
        accept
    );
    let (client_endpoint, client) = client?;
    let server = server?;
    let mut tracker = InputTracker::new("sony-normalization".into());
    for (sequence, raw_button, expected_west, expected_north) in [(0, 0x10, 1, 0), (1, 0x80, 0, 1)]
    {
        let mut report = rawhid::neutral_input_report();
        report[8] = 8 | raw_button;
        source.send_input(&report)?;
        let keys = kernel.get_key_state()?;
        eprintln!(
            "Sony source: rawSquare={} rawTriangle={}",
            keys.contains(evdev::KeyCode::BTN_WEST),
            keys.contains(evdev::KeyCode::BTN_NORTH)
        );
        let result = read_sdl(
            &binary,
            &host_node,
            physical.snapshot()?,
            (&client, &server),
            &mut host,
            &mut tracker,
            sequence,
        )
        .await?;
        eprintln!("Generic SDL output: {result}");
        ensure!(
            result["west"] == expected_west && result["north"] == expected_north,
            "Sony source logical X/Y were swapped through generic streaming"
        );
    }
    client.close(0u32.into(), b"done");
    server.close(0u32.into(), b"done");
    client_endpoint.close(0u32.into(), b"done");
    endpoint.close(0u32.into(), b"done");
    client_endpoint.wait_idle().await;
    endpoint.wait_idle().await;
    source.neutralize()?;
    host.release()?;
    drop(source);
    drop(host);
    std::fs::remove_dir_all(directory)?;
    Ok(())
}
