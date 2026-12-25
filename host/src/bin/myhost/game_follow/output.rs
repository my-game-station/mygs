//! Serialize Streamscope output changes with capture replacement and delivery.
//! The caller supplies the attachment that requested the change.
use super::{Attachment, Host, Screen};
use crate::live_apply::{ModeUpdate, video_mode};
use anyhow::{Context, Result, anyhow, ensure};
use mss_capture::OutputMode;
use mss_media::{NestedDisplay, OutputModeAckError, OutputModeRefusal, PendingOutputMode};
use std::{
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::Mutex;

impl Screen {
    fn rollback(self, output: (u32, u32), previous_game: Option<(u32, u32)>) -> Self {
        // FPS alone leaves the game's RandR mode untouched in both directions.
        // The last recorded size can predate a game's own resolution change.
        Self {
            output,
            game: self.game.and(previous_game),
        }
    }
}

/// A delayed reversion belongs only to the exact hand-over still on screen.
/// An overlay pick or Follow can have changed the stream during the wait.
fn check_revert(
    mode: OutputMode,
    applied: Screen,
    current: OutputMode,
    game: Option<(u32, u32)>,
) -> Result<()> {
    ensure!(
        mode == current && applied.game == game,
        "hand-over mode changed"
    );
    Ok(())
}

/// Moves the stream to `mode`; with `screen`, Gamescope's output and the game's screen move
/// to that mode in the same step.
pub(super) async fn apply_mode(
    host: &Arc<Mutex<Host>>,
    attachment: &Attachment,
    mode: OutputMode,
    screen: Option<Screen>,
    reverting: Option<Screen>,
) -> Result<()> {
    ensure!(
        (320..=7680).contains(&mode.width)
            && (200..=4320).contains(&mode.height)
            && (10..=240).contains(&mode.fps),
        "mode out of range"
    );

    let (_slot, video, gpu_only, display, acknowledged, compositor_pid, previous) = {
        let mut h = host.lock().await;
        let slot = h
            .management
            .live_apply_slot
            .clone()
            .try_lock_owned()
            .map_err(|_| anyhow!("another live change is running"))?;
        let game = attachment.running(&mut h)?;
        if let Some(applied) = reverting {
            check_revert(
                mode,
                applied,
                game.screen_modes().context("no screen")?.1,
                game.game_screen_size,
            )?;
        }
        let source = game
            .codec_source()
            .context("the receiver does not follow format changes")?;
        let display = game.compositor.nested_display.clone();
        let acknowledged = screen.is_some() && game.compositor.output_mode_ack;
        if screen.is_some() {
            ensure!(
                matches!(
                    game.compositor.source,
                    mss_media::VideoSource::OwnedPipeWire { .. }
                ),
                "no Gamescope display found"
            );
        }
        // The output to restore when an acknowledged change cannot rebuild the stream.
        let previous = screen.map(|requested| {
            (
                requested.rollback(
                    (source.video.width, source.video.height),
                    game.game_screen_size,
                ),
                source.video.fps,
            )
        });
        (
            slot,
            video_mode(source.video, mode),
            source.gpu_only,
            display,
            acknowledged,
            game.compositor.process.id(),
            previous,
        )
    };
    let output = match (screen, display) {
        (Some(screen), Some(display)) => Some((screen, display)),
        (Some(screen), None) if !acknowledged => Some((
            screen,
            tokio::task::spawn_blocking(move || nested_display(compositor_pid?))
                .await?
                .context("no Gamescope display found")?,
        )),
        (Some(_), None) => anyhow::bail!("no Gamescope display found"),
        (None, _) => None,
    };
    let probed = video.clone();
    tokio::task::spawn_blocking(move || mss_capture::probe_video_mode(&probed, gpu_only).map(drop))
        .await?
        .context("the encoder refuses this mode")?;

    let mut restore = None;
    let (held_output, legacy_output) = match output {
        Some(output) if acknowledged => (Some(output), None),
        output => (None, output),
    };
    let rebuilt = async {
        let (mut pending, held) = {
            let mut h = host.lock().await;
            let running = attachment.running(&mut h)?;
            if held_output.is_some() {
                let (pending, held) = running.begin_held_live_media(&video)?;
                (pending, Some(held))
            } else {
                (running.begin_live_media(&video)?, None)
            }
        };
        if let (Some((screen, display)), Some(held)) = (held_output, held) {
            // The old capture leaves the node before its size changes, and the new one links
            // only after Streamscope holds the new size: a consumer that cannot take the
            // node's format fails the link and ends Streamscope's stream for the session.
            held.retired.await.context("the old capture did not stop")?;
            // From here a failure puts the output back for the screen's next attach.
            restore = Some(display.clone());
            acknowledged_output(host, attachment, &display, screen, mode.fps).await?;
            let _ = held.resume.send(());
        }
        if let Some((screen, display)) = legacy_output {
            // The replacement above stops the old capture first. A capture that ends on its
            // own (17 ms after a growing output, 400 ms after a shrinking one) is taken by an
            // Android receiver for the host stopping the stream. The new capture needs far
            // longer to start than Gamescope needs to remake its output.
            set_output_mode(host, attachment, &display, screen, mode.fps, None).await?;
        }
        let format = pending.ready().await;
        let (written, prior_mode) = {
            let mut h = host.lock().await;
            let format = format?;
            attachment.running(&mut h)?;
            let update = ModeUpdate::new(&h.management, mode)?;
            let written = h
                .management
                .events_for(attachment.connection)
                .context("session event stream ended")?
                .publish(format)?;
            attachment.running(&mut h)?.accept_live_media(format);
            (written, update.commit(&mut h.management))
        };
        let delivery = pending.release_after_format(written);
        deliver(
            host,
            prior_mode,
            restore.is_some(),
            |h| attachment.running(h).is_ok(),
            delivery,
        )
        .await
    }
    .await;
    if let Err(error) = &rebuilt {
        if let (Some(display), Some((screen, fps))) = (restore, previous) {
            // Gamescope keeps the output the stream had, the one the session still records.
            if let Err(error) = acknowledged_output(host, attachment, &display, screen, fps).await {
                mygs_library::log::line("video", &format!("output restore failed: {error:#}"));
            }
        }
        let mut h = host.lock().await;
        if let Ok(game) = attachment.running(&mut h) {
            game.fail_codec_change(format!("live size change failed: {error:#}"));
        }
    } else if reverting.is_some() {
        // Only a successful reversion should suppress future full-screen raises.
        let mut h = host.lock().await;
        attachment.running(&mut h)?.keep_game_screen = true;
    }
    rebuilt
}

/// The new capture's delivery after `commit`. On the held path Gamescope is put back on a
/// failure, so management goes back to `prior` with it while the same screen is attached.
async fn deliver(
    host: &Mutex<Host>,
    prior: ModeUpdate,
    held: bool,
    current: impl FnOnce(&mut Host) -> bool,
    delivery: impl Future<Output = Result<()>>,
) -> Result<()> {
    if held {
        prior.finish(host, current, delivery).await
    } else {
        delivery.await
    }
}

/// Gamescope's output moves to `screen` at `fps`, and the compositor acknowledges it.
async fn acknowledged_output(
    host: &Arc<Mutex<Host>>,
    attachment: &Attachment,
    display: &NestedDisplay,
    screen: Screen,
    fps: u32,
) -> Result<()> {
    let (seq, ack) = {
        let mut h = host.lock().await;
        let game = attachment.running(&mut h)?;
        let events = game
            .compositor
            .ready_events
            .as_ref()
            .context("no compositor event pipe")?;
        let seq = next_output_sequence()?;
        (seq, events.expect_output_mode(seq))
    };
    set_output_mode(host, attachment, display, screen, fps, Some((seq, ack))).await
}

fn next_output_sequence() -> Result<u32> {
    static NEXT: AtomicU32 = AtomicU32::new(1);
    NEXT.try_update(Ordering::Relaxed, Ordering::Relaxed, |seq| {
        seq.checked_add(1)
    })
    .map_err(|_| anyhow!("output mode sequence exhausted"))
}

fn output_mode_value(screen: Screen, fps: u32, game: (u32, u32), seq: Option<u32>) -> String {
    let mut value = format!(
        "{}, {}, {fps}, {}, {}",
        screen.output.0, screen.output.1, game.0, game.1
    );
    if let Some(seq) = seq {
        // Current live resolution and refresh requests keep the launch-time HDR mode.
        value.push_str(&format!(", 0, {seq}"));
    }
    value
}

#[derive(Debug)]
enum OutputChangeFailure {
    Event(OutputModeAckError),
    Refused(OutputModeRefusal),
    UnexpectedMode,
}

impl std::fmt::Display for OutputChangeFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Event(OutputModeAckError::Timeout) => "output-mode-timeout",
            Self::Event(OutputModeAckError::Disconnected) => "output-mode-event-pipe-closed",
            Self::Refused(OutputModeRefusal::Hdr) => "output-mode-refused-hdr",
            Self::Refused(OutputModeRefusal::InvalidMode) => "output-mode-refused-mode",
            Self::Refused(OutputModeRefusal::PipeWire) => "output-mode-refused-pipewire",
            Self::Refused(OutputModeRefusal::Unknown) => "output-mode-refused",
            Self::UnexpectedMode => "output-mode-mismatch",
        })
    }
}

impl std::error::Error for OutputChangeFailure {}

async fn set_output_mode(
    host: &Arc<Mutex<Host>>,
    attachment: &Attachment,
    display: &NestedDisplay,
    screen: Screen,
    fps: u32,
    request: Option<(u32, PendingOutputMode)>,
) -> Result<()> {
    const TIMEOUT: Duration = Duration::from_secs(2);
    let with_display = |program| mygs_host::gamescope_env::display_command(program, display);
    // Preserve the actual Xwayland game size, including changes made via RandR.
    let selected = match screen.game {
        Some(game) => Some(game),
        None => tokio::time::timeout(TIMEOUT, with_display("xrandr").arg("--current").output())
            .await
            .ok()
            .and_then(std::result::Result::ok)
            .filter(|output| output.status.success())
            .and_then(|output| current_screen(&String::from_utf8_lossy(&output.stdout))),
    };
    // The query can outlive the screen that requested it.
    let game = {
        let mut h = host.lock().await;
        selected
            .or(attachment.running(&mut h)?.game_screen_size)
            .context("game screen unavailable")?
    };
    let value = output_mode_value(screen, fps, game, request.as_ref().map(|(seq, _)| *seq));
    let mut command = with_display("xprop");
    command
        .args(["-root", "-f", "MYGS_OUTPUT_MODE", "32c", "-set"])
        .args(["MYGS_OUTPUT_MODE", &value]);
    ensure!(
        tokio::time::timeout(TIMEOUT, command.status())
            .await
            .context("xprop timed out")??
            .success(),
        "xprop failed"
    );
    // Streamscope's 1 s deadline starts about when the property is set.
    let asked = Instant::now();
    if let Some((seq, ack)) = request {
        let ack = ack.wait(TIMEOUT).await;
        // The compositor answers only once PipeWire holds the new size (1 s at most).
        mygs_library::log::line(
            "video",
            &format!(
                "output mode seq {seq} answered after {} ms: {}",
                asked.elapsed().as_millis(),
                match &ack {
                    Ok(ack) if ack.result.is_ok() => "applied".to_string(),
                    Ok(ack) => format!("{:?}", ack.result),
                    Err(error) => format!("{error:?}"),
                }
            ),
        );
        let ack = ack.map_err(OutputChangeFailure::Event)?;
        ack.result.map_err(OutputChangeFailure::Refused)?;
        if (ack.width, ack.height, ack.refresh) != (screen.output.0 & !1, screen.output.1 & !1, fps)
        {
            return Err(OutputChangeFailure::UnexpectedMode.into());
        }
    }
    // The compositor belongs to the running game across screen handovers.
    if let Some(running) = host
        .lock()
        .await
        .running
        .as_mut()
        .filter(|running| running.instance_id == attachment.instance)
        && running.game_screen_size != Some(game)
    {
        // An FPS change can read a game-selected RandR size without resizing the game screen.
        running.last_game_screen_change = screen
            .game
            .and(running.game_screen_size)
            .map(|previous| (previous, Instant::now()));
        running.game_screen_size = Some(game);
    }
    Ok(())
}

/// The screen size in `xrandr --current`: `Screen 0: minimum ..., current 3840 x 2160, ...`.
fn current_screen(text: &str) -> Option<(u32, u32)> {
    let mut numbers = text
        .split("current ")
        .nth(1)?
        .split(',')
        .next()?
        .split(" x ")
        .map(|value| value.trim().parse::<u32>().ok());
    let (width, height) = (numbers.next()??, numbers.next()??);
    (width > 0 && height > 0).then_some((width, height))
}

/// The display of the one Gamescope session, read from a process running inside it.
fn nested_display(compositor_pid: u32) -> Option<NestedDisplay> {
    for entry in std::fs::read_dir("/proc").ok()?.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<i32>().ok())
        else {
            continue;
        };
        if unsafe { libc::getpgid(pid) } != compositor_pid as i32 {
            continue;
        }
        let Ok(environ) = std::fs::read(entry.path().join("environ")) else {
            continue;
        };
        let get = |name: &str| {
            environ
                .split(|byte| *byte == 0)
                .find_map(|var| std::str::from_utf8(var).ok()?.strip_prefix(name))
                .map(str::to_owned)
        };
        if get("GAMESCOPE_WAYLAND_DISPLAY=").is_some()
            && let Some(display) = get("DISPLAY=")
        {
            return Some(NestedDisplay {
                name: display,
                authority: get("XAUTHORITY=").map(Into::into),
            });
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::OutputMode;
    #[test]
    fn delayed_revert_cannot_overwrite_an_intervening_live_change() {
        let mode = OutputMode {
            width: 1920,
            height: 1080,
            fps: 60,
        };
        let applied = super::Screen {
            output: (1920, 1080),
            game: Some((3840, 2160)),
        };
        assert!(super::check_revert(mode, applied, mode, applied.game).is_ok());
        for newer in [
            OutputMode {
                width: 1280,
                height: 720,
                ..mode
            },
            OutputMode { fps: 120, ..mode },
        ] {
            assert!(super::check_revert(mode, applied, newer, applied.game).is_err());
        }
        assert!(super::check_revert(mode, applied, mode, Some((2560, 1440))).is_err());
    }

    #[test]
    fn acknowledged_output_mode_adds_a_fresh_sequence_to_the_legacy_write() {
        use super::{Screen, next_output_sequence, output_mode_value};
        let screen = Screen {
            output: (1920, 1080),
            game: Some((2560, 1440)),
        };
        let game = screen.game.unwrap();
        let legacy = output_mode_value(screen, 120, game, None);
        assert_eq!(legacy, "1920, 1080, 120, 2560, 1440");
        let first = next_output_sequence().unwrap();
        let second = next_output_sequence().unwrap();
        assert!(second > first);
        assert_eq!(
            output_mode_value(screen, 120, game, Some(first)),
            format!("{legacy}, 0, {first}")
        );
    }

    #[test]
    fn the_game_screen_is_read_from_xrandr() {
        let text = "Screen 0: minimum 320 x 200, current 3840 x 2160, maximum 16384 x 16384\n";
        assert_eq!(super::current_screen(text), Some((3840, 2160)));
        assert_eq!(super::current_screen("no screen"), None);
        assert_eq!(super::current_screen("current 0 x 0,"), None);
    }

    /// e3620f4ac: a held change whose delivery fails after `commit` puts management
    /// (session config, stream target, shown video) back; the legacy path and a screen that
    /// is no longer attached keep what was committed.
    #[tokio::test]
    async fn a_failed_held_delivery_puts_management_back() {
        use super::{Host, ModeUpdate, deliver};
        let original = mss_media::VideoConfig {
            width: 1920,
            height: 1080,
            fps: 60,
            ..Default::default()
        };
        let mode = OutputMode {
            width: 1280,
            height: 720,
            fps: 30,
        };
        let host = tokio::sync::Mutex::new(Host {
            management: crate::ManagementState {
                session_config: Some(mygs_host::HostConfig {
                    video: original.clone(),
                    ..Default::default()
                }),
                video: Some(original.clone()),
                ..Default::default()
            },
            supervisor: mss_session::SessionState::new(std::time::Duration::ZERO),
            ..Host::fixture("")
        });
        for (held, attached, rolled_back) in [
            (true, true, true),
            (false, true, false),
            (true, false, false),
        ] {
            let prior = {
                let mut h = host.lock().await;
                let prior = ModeUpdate::new(&h.management, mode).unwrap();
                prior.commit(&mut h.management)
            };
            assert!(
                deliver(&host, prior, held, |_| attached, async {
                    Err(anyhow::anyhow!("format writer gone"))
                })
                .await
                .is_err()
            );
            let mut h = host.lock().await;
            let video = h.management.video.as_ref().unwrap().width;
            let session = h.management.session_config.as_ref().unwrap().video.width;
            let expected = if rolled_back {
                original.width
            } else {
                mode.width
            };
            assert_eq!((video, session), (expected, expected), "held {held}");
            assert_eq!(h.management.stream_target.is_none(), rolled_back);
            assert_eq!(!h.management.source_output_changed, rolled_back);
            // Back to the original for the next case.
            h.management.video = Some(original.clone());
            h.management.session_config.as_mut().unwrap().video = original.clone();
            h.management.stream_target = None;
            h.management.source_output_changed = false;
        }
    }

    #[test]
    fn fps_rollback_preserves_the_games_own_randr_mode() {
        let output = (1920, 1080);
        let last_known = Some((3840, 2160));
        let fps = super::Screen { output, game: None };
        assert_eq!(fps.rollback(output, last_known), fps);
        let resize = super::Screen {
            output,
            game: Some(output),
        };
        assert_eq!(resize.rollback(output, last_known).game, last_known);
    }
}
