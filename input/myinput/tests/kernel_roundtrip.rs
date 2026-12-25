//! Real Linux kernel fixture: only two explicitly owned virtual gamepads are touched.
use anyhow::{Context, Result, ensure};
use evdev::{
    AbsInfo, AbsoluteAxisCode as Abs, AttributeSet, Device, EventSummary, FFEffectCode,
    FFEffectData, FFEffectKind, FFReplay, FFTrigger, InputEvent, KeyCode, UInputCode,
    UinputAbsSetup, uinput::VirtualDevice,
};
use mss_transport::*;
use myinput::*;
use std::{
    collections::HashMap,
    os::fd::AsRawFd,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

// FF effect erasure waits for a uinput acknowledgement. Even on assertion failure,
// never block this async task before its virtual devices can be destroyed.
struct OffThreadDrop<T: Send + 'static>(Option<T>);
impl<T: Send + 'static> std::ops::Deref for OffThreadDrop<T> {
    type Target = T;
    fn deref(&self) -> &T {
        self.0.as_ref().unwrap()
    }
}
impl<T: Send + 'static> std::ops::DerefMut for OffThreadDrop<T> {
    fn deref_mut(&mut self) -> &mut T {
        self.0.as_mut().unwrap()
    }
}
impl<T: Send + 'static> Drop for OffThreadDrop<T> {
    fn drop(&mut self) {
        if let Some(value) = self.0.take() {
            let _ = std::thread::spawn(move || drop(value));
        }
    }
}
fn client_pad() -> Result<VirtualDevice> {
    let keys: AttributeSet<KeyCode> = [
        KeyCode::BTN_SOUTH,
        KeyCode::BTN_EAST,
        KeyCode::BTN_NORTH,
        KeyCode::BTN_WEST,
        KeyCode::BTN_TL,
        KeyCode::BTN_TR,
        KeyCode::BTN_SELECT,
        KeyCode::BTN_START,
        KeyCode::BTN_THUMBL,
        KeyCode::BTN_THUMBR,
    ]
    .into_iter()
    .collect();
    let ff: AttributeSet<FFEffectCode> = [FFEffectCode::FF_RUMBLE].into_iter().collect();
    let mut builder = VirtualDevice::builder()?
        .name("MyGS owned virtual client fixture")
        .with_keys(&keys)?
        .with_ff(&ff)?
        .with_ff_effects_max(4);
    for (code, min, max) in [
        (Abs::ABS_X, -32768, 32767),
        (Abs::ABS_Y, -32768, 32767),
        (Abs::ABS_Z, 0, 1023),
        (Abs::ABS_RX, -32768, 32767),
        (Abs::ABS_RY, -32768, 32767),
        (Abs::ABS_RZ, 0, 1023),
    ] {
        builder = builder.with_absolute_axis(&UinputAbsSetup::new(
            code,
            AbsInfo::new(0, min, max, 0, 0, 0),
        ))?;
    }
    let pad = builder.build()?;
    use nix::fcntl::{FcntlArg, OFlag, fcntl};
    let flags = fcntl(pad.as_raw_fd(), FcntlArg::F_GETFL)?;
    fcntl(
        pad.as_raw_fd(),
        FcntlArg::F_SETFL(OFlag::from_bits_truncate(flags) | OFlag::O_NONBLOCK),
    )?;
    Ok(pad)
}
fn event_nodes(pad: &mut VirtualDevice) -> Result<Vec<PathBuf>> {
    let mut nodes = vec![];
    for entry in std::fs::read_dir(pad.get_syspath()?)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name
            .strip_prefix("event")
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        {
            nodes.push(Path::new("/dev/input").join(name));
        }
    }
    Ok(nodes)
}
async fn wait_node(mut nodes: impl FnMut() -> Result<Vec<PathBuf>>) -> Result<PathBuf> {
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            for path in nodes()? {
                if Device::open(&path).is_ok() {
                    return Ok::<_, anyhow::Error>(path);
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .context("owned event node/ACL did not become available")?
}
#[derive(Default)]
struct ClientEffects {
    effects: HashMap<u16, FFEffectData>,
    played: Vec<(u16, FFEffectData)>,
    stopped: usize,
}
impl ClientEffects {
    fn pump(&mut self, pad: &mut VirtualDevice) -> Result<()> {
        let events: Vec<_> = match pad.fetch_events() {
            Ok(events) => events.collect(),
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => return Ok(()),
            Err(error) => return Err(error.into()),
        };
        for event in events {
            match event.destructure() {
                EventSummary::UInput(event, UInputCode::UI_FF_UPLOAD, _) => {
                    let mut upload = pad.process_ff_upload(event)?;
                    if upload.effect_id() < 0 {
                        upload.set_effect_id(0);
                    }
                    self.effects
                        .insert(upload.effect_id() as u16, upload.effect());
                }
                EventSummary::UInput(event, UInputCode::UI_FF_ERASE, _) => {
                    let erase = pad.process_ff_erase(event)?;
                    self.effects.remove(&(erase.effect_id() as u16));
                }
                EventSummary::ForceFeedback(_, code, value) => {
                    if value <= 0 {
                        self.stopped += 1;
                    } else if let Some(effect) = self.effects.get(&code.0) {
                        self.played.push((code.0, *effect));
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }
}
async fn receive(connection: &quinn::Connection) -> Result<MediaFrame> {
    tokio::time::timeout(Duration::from_secs(3), async {
        let mut reassembly = Reassembler::default();
        loop {
            let packet = connection.read_datagram().await?;
            if let Some(frame) = reassembly.push(&packet, Instant::now())? {
                return Ok::<_, anyhow::Error>(frame);
            }
        }
    })
    .await
    .context("roundtrip datagram timed out")?
}
fn send(connection: &quinn::Connection, kind: MediaKind, id: u64, payload: &[u8]) -> Result<()> {
    for packet in fragment_epoch(
        kind,
        7,
        id,
        payload,
        connection
            .max_datagram_size()
            .context("datagrams unavailable")?
            .min(1200),
    )? {
        connection.send_datagram(packet)?;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "creates only owned virtual gamepads; requires /dev/uinput and event-node ACLs"]
async fn kernel_controller_input_feedback_and_disconnect_roundtrip() -> Result<()> {
    probe_uinput()?;
    let directory = std::env::temp_dir().join(format!(
        "mygs-controller-kernel-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
    ));
    let identity = ServerIdentity::load_or_create(&directory)?;
    let endpoint = bind_server("127.0.0.1:0".parse()?, &identity)?;
    let accepting = async {
        endpoint
            .accept()
            .await
            .context("missing QUIC peer")?
            .await
            .map_err(anyhow::Error::from)
    };
    let (client, server) = tokio::join!(
        mss_transport::connect(endpoint.local_addr()?, identity.certificate_der()),
        accepting
    );
    let (client_endpoint, client) = client?;
    let server = server?;
    // Declared before the pads, so a failing test drops the pads first and their releases stay held too.
    let mut held;
    let mut injector = LinuxInjector::new()?;
    let host_node = wait_node(|| injector.event_nodes()).await?;
    let host_game = Device::open(&host_node)?;
    let mut local_pad = client_pad()?;
    let local_node = wait_node(|| event_nodes(&mut local_pad)).await?;
    // Ours alone until the end: a desktop takes a pad's buttons as keys (KWin does).
    held = [Device::open(&host_node)?, Device::open(&local_node)?];
    for pad in &mut held {
        pad.grab()?;
    }
    let local_input = PhysicalInput::open(&local_node)?;
    local_pad.emit(&[
        InputEvent::new(1, 304, 1),
        InputEvent::new(3, 0, 16384),
        InputEvent::new(3, 1, -8192),
        InputEvent::new(3, 2, 512),
    ])?;
    let snapshot = local_input.snapshot()?;
    ensure!(
        snapshot.controller.buttons & 1 == 1,
        "source button was not read"
    );
    ensure!(
        (snapshot.controller.left_stick[0] - 0.5).abs() < 0.001,
        "source axis was not normalized"
    );
    let mut tracker = InputTracker::new("fixture-session".into());
    send(
        &client,
        MediaKind::Input,
        0,
        &serde_json::to_vec(&InputEnvelope {
            session_id: "fixture-session".into(),
            sequence: 0,
            state: snapshot,
        })?,
    )?;
    let packet = receive(&server).await?;
    ensure!(packet.kind == MediaKind::Input, "wrong input frame");
    let state = tracker.accept(decode_input_packet(&packet.payload)?, Instant::now())?;
    injector.apply_gamepad(&state)?;
    ensure!(
        host_game.get_key_state()?.contains(KeyCode::BTN_SOUTH),
        "network button did not reach host kernel device"
    );
    let abs: HashMap<_, _> = host_game
        .get_absinfo()?
        .map(|(code, info)| (code.0, info.value()))
        .collect();
    ensure!(
        (abs[&0] - 16384).abs() < 3,
        "network stick did not reach host kernel"
    );
    ensure!(
        (abs[&2] - 128).abs() < 2,
        "normalized trigger calibration was not preserved"
    );
    tokio::time::sleep(Duration::from_millis(260)).await;
    injector.apply_gamepad(
        &tracker
            .expire(Instant::now(), Duration::from_millis(250))
            .context("input lease did not expire")?,
    )?;
    ensure!(
        !host_game.get_key_state()?.contains(KeyCode::BTN_SOUTH),
        "lease did not release kernel button"
    );

    let uploading = tokio::task::spawn_blocking(move || -> Result<evdev::FFEffect> {
        let mut game = host_game;
        let mut effect = game.upload_ff_effect(FFEffectData {
            direction: 0,
            trigger: FFTrigger {
                button: 0,
                interval: 0,
            },
            replay: FFReplay {
                length: 180,
                delay: 0,
            },
            kind: FFEffectKind::Rumble {
                strong_magnitude: 40000,
                weak_magnitude: 15000,
            },
        })?;
        effect.play(1)?;
        Ok(effect)
    });
    let feedback = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            for feedback in injector.poll_feedback()? {
                if matches!(
                    feedback,
                    Feedback::Rumble {
                        strong: 40000,
                        weak: 15000,
                        duration_ms: 500 // the lease, renewed until the effect ends
                    }
                ) {
                    return Ok::<_, anyhow::Error>(feedback);
                }
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await
    .context("game FF upload/play handshake did not complete")??;
    let mut game_effect = OffThreadDrop(Some(uploading.await??));
    send(
        &server,
        MediaKind::Feedback,
        0,
        &serde_json::to_vec(&feedback)?,
    )?;
    let received = receive(&client).await?;
    ensure!(
        received.epoch == 7 && received.kind == MediaKind::Feedback,
        "wrong reverse generation"
    );
    let effect: Feedback = serde_json::from_slice(&received.payload)?;
    effect.validate()?;
    let applying = tokio::task::spawn_blocking(move || -> Result<PhysicalRumble> {
        let mut output = PhysicalRumble::open(local_node)?;
        output.apply(&effect)?;
        Ok(output)
    });
    let mut effects = ClientEffects::default();
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            effects.pump(&mut local_pad)?;
            if applying.is_finished() && !effects.played.is_empty() {
                return Ok::<_, anyhow::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await
    .context("client physical FF handshake did not complete")??;
    let mut output = OffThreadDrop(Some(applying.await??));
    let played = effects
        .played
        .last()
        .context("client motor play missing")?
        .1;
    ensure!(
        matches!(
            played.kind,
            FFEffectKind::Rumble {
                strong_magnitude: 40000,
                weak_magnitude: 15000
            }
        ) && played.replay.length == 500,
        "reverse motor levels/duration changed"
    );

    game_effect.stop()?;
    let stopped = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            for feedback in injector.poll_feedback()? {
                if matches!(
                    feedback,
                    Feedback::Rumble {
                        strong: 0,
                        weak: 0,
                        duration_ms: 0
                    }
                ) {
                    return Ok::<_, anyhow::Error>(feedback);
                }
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await
    .context("game stop feedback missing")??;
    send(
        &server,
        MediaKind::Feedback,
        1,
        &serde_json::to_vec(&stopped)?,
    )?;
    let stopped: Feedback = serde_json::from_slice(&receive(&client).await?.payload)?;
    output.apply(&stopped)?;
    effects.pump(&mut local_pad)?;
    ensure!(
        effects.stopped > 0,
        "network stop did not reach client virtual motors"
    );

    let stop_count_before_disconnect = effects.stopped;
    let mut pressed = InputState::default();
    pressed.controller.buttons = 1;
    pressed.controller.left_stick = [-0.5, 0.25];
    send(
        &client,
        MediaKind::Input,
        1,
        &serde_json::to_vec(&InputEnvelope {
            session_id: "fixture-session".into(),
            sequence: 1,
            state: pressed,
        })?,
    )?;
    let pressed = receive(&server).await?;
    injector
        .apply_gamepad(&tracker.accept(decode_input_packet(&pressed.payload)?, Instant::now())?)?;
    let host_observer = Device::open(&host_node)?;
    ensure!(
        host_observer.get_key_state()?.contains(KeyCode::BTN_SOUTH),
        "second input state was not active before disconnect"
    );
    client.close(0u32.into(), b"fixture disconnect");
    tokio::time::timeout(Duration::from_secs(1), server.closed()).await?;
    injector.apply_gamepad(&tracker.disconnect())?;
    ensure!(
        !host_observer.get_key_state()?.contains(KeyCode::BTN_SOUTH),
        "disconnect did not release host kernel button"
    );
    ensure!(
        host_observer
            .get_absinfo()?
            .filter(|(code, _)| matches!(code.0, 0 | 1))
            .all(|(_, info)| info.value() == 0),
        "disconnect did not neutralize host kernel sticks"
    );
    output.stop()?;
    let output = output.0.take();
    let game_effect = game_effect.0.take();
    let dropping = tokio::task::spawn_blocking(move || {
        drop(output);
        drop(game_effect);
    });
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            effects.pump(&mut local_pad)?;
            let _ = injector.poll_feedback()?;
            if dropping.is_finished() {
                return Ok::<_, anyhow::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await
    .context("FF effects did not erase during disconnect")??;
    dropping.await?;
    ensure!(
        effects.effects.is_empty(),
        "client FF effect leaked after disconnect"
    );
    ensure!(
        effects.stopped > stop_count_before_disconnect,
        "disconnect did not force a client motor stop"
    );
    server.close(0u32.into(), b"fixture complete");
    client_endpoint.close(0u32.into(), b"fixture complete");
    endpoint.close(0u32.into(), b"fixture complete");
    client_endpoint.wait_idle().await;
    endpoint.wait_idle().await;
    drop(local_input);
    drop(local_pad);
    drop(injector);
    drop(held);
    std::fs::remove_dir_all(directory)?;
    Ok(())
}
