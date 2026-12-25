//! Publish first-picture status and rebuild a failed GPU capture through system memory.
use super::{Host, codec_change::Screen};
use anyhow::{Context, Result};
use std::sync::Arc;
use tokio::sync::Mutex;

/// The screen's capture status, sent once per change on its session event stream.
pub(super) fn publish_status(h: &mut Host) {
    let Some(connection) = h.owner_connection else {
        return;
    };
    let subscribed = h.management.events_for(connection).is_some();
    let Some(running) = h.running.as_mut().filter(|r| r.attachment_on(connection)) else {
        return;
    };
    if !subscribed {
        return;
    }
    let Some(event) = running.capture_status_due() else {
        return;
    };
    let events = h.management.live_events.as_ref().expect("subscribed");
    if let Err(error) = events.publish_value(event) {
        // The writer is busy with another event: say it again on the next tick.
        mygs_library::log::line("video", &format!("capture status not sent yet: {error:#}"));
        if let Some(running) = h.running.as_mut() {
            running.forget_capture_status();
        }
    }
}

/// Rebuild only in response to a GPU failure reported by the capture worker.
pub(super) fn gpu_fallback(host: &Arc<Mutex<Host>>, h: &mut Host) -> bool {
    let Some(connection) = h.owner_connection else {
        return false;
    };
    // The rebuild publishes the new format on the session event stream.
    let subscribed = h.management.events_for(connection).is_some();
    let Some(running) = h.running.as_mut().filter(|r| r.attachment_on(connection)) else {
        return false;
    };
    let Ok(slot) = h.management.live_apply_slot.clone().try_lock_owned() else {
        return false;
    };
    let Some((mut video, reason)) = running.take_gpu_fallback(subscribed) else {
        return false;
    };
    if let Some(config) = &mut h.management.session_config {
        config.video.encoder = mss_media::Encoder::Auto;
    }
    let screen = Screen::new(connection, running);
    let host = host.clone();
    tokio::spawn(async move {
        let _slot = slot;
        let probe = video.clone();
        let result: Result<()> = async {
            video.encoder = tokio::task::spawn_blocking(move || {
                let cache = mygs_host::quality::current_encoder_cache();
                let candidates =
                    mss_capture::encoder_candidates(&probe.encoder, false, cache.as_ref());
                memory_encoder(&probe, candidates, cache.as_ref(), mss_capture::probe_mode)
            })
            .await??;
            if subscribed {
                super::codec_change::rebuild(&host, &screen, video, Some(reason)).await
            } else {
                let mut h = host.lock().await;
                screen
                    .running(&mut h)?
                    .retry_capture_in_place(video.clone(), reason)
                    .context("restart capture on the existing stream")?;
                h.management.video = Some(video);
                Ok(())
            }
        }
        .await;
        if let Err(error) = result {
            let reason = format!("Streamscope memory fallback failed: {error:#}");
            super::codec_change::fail(&host, &screen, reason).await;
        }
    });
    true
}

/// The memory copy's encoder by the one rule: a probe that only timed out still
/// rebuilds, unprobed; only a certain failure of every candidate ends the session.
fn memory_encoder(
    video: &mss_media::VideoConfig,
    candidates: Vec<mss_media::Encoder>,
    cache: Option<&mss_media::encoder_cache::EncoderCache>,
    probe: impl FnMut(&mss_media::VideoConfig, bool) -> Result<()>,
) -> Result<mss_media::Encoder> {
    let candidates = candidates
        .into_iter()
        .map(|encoder| mss_media::VideoConfig {
            encoder,
            ..video.clone()
        });
    match mss_capture::choose_encoder(candidates, false, cache, probe) {
        mss_capture::EncoderChoice::Chosen { video, .. } => Ok(video.encoder),
        mss_capture::EncoderChoice::CertainFailure(error) => Err(error.into()),
    }
}

#[cfg(test)]
#[test]
fn a_memory_rebuild_whose_probe_times_out_proceeds() {
    use mss_media::Encoder;
    let video = mss_media::VideoConfig {
        width: 1239,
        ..Default::default()
    };
    let candidates = || vec![Encoder::Nvenc, Encoder::Software];
    // NVENC failed for certain, software only timed out: the rebuild goes on with software.
    let chosen = memory_encoder(&video, candidates(), None, |v, gpu_only| {
        assert!(!gpu_only);
        match v.encoder {
            Encoder::Nvenc => anyhow::bail!("no session"),
            _ => Err(mss_media::TimedOut("encoder probe timed out").into()),
        }
    });
    assert_eq!(chosen.unwrap(), Encoder::Software);
    // Every candidate failing for certain ends the session.
    assert!(memory_encoder(&video, candidates(), None, |_, _| anyhow::bail!("no")).is_err());
}
