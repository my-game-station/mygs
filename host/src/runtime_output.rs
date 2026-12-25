//! Where the session's raw-lane output goes. The raw HID reports and the PCM of the private
//! controller sink (created at launch) follow the one raw holder: the screen, an attached
//! device, or a host-held source. They never follow the screen media sender's lifetime.
use super::{AttachedPads, NativeFeedback, retire_native_feedback};
use crate::controller_seats::Holder;
use anyhow::Result;
use mss_transport::{MediaKind, fragment_epoch, quinn};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};
use tokio::{sync::mpsc, task::JoinHandle};

/// Depth of each direct handoff queue: about 320 ms of 10 ms PCM blocks.
pub const DIRECT_QUEUE: usize = 32;

/// A host-held raw source (the host's own relay) takes its raw output reports and 4-channel
/// controller PCM here. Both queues are bounded and never waited on: a full one drops
/// (raw output is renewed every 50 ms; late PCM is worse than missing PCM).
#[derive(Clone)]
pub struct DirectOutput {
    raw: mpsc::Sender<Vec<u8>>,
    pcm: mpsc::Sender<Vec<u8>>,
}
/// The relay's ends of a `DirectOutput`.
pub struct DirectReceivers {
    pub raw: mpsc::Receiver<Vec<u8>>,
    pub pcm: mpsc::Receiver<Vec<u8>>,
}
impl DirectOutput {
    pub fn bounded() -> (Self, DirectReceivers) {
        let (raw, raw_rx) = mpsc::channel(DIRECT_QUEUE);
        let (pcm, pcm_rx) = mpsc::channel(DIRECT_QUEUE);
        (
            Self { raw, pcm },
            DirectReceivers {
                raw: raw_rx,
                pcm: pcm_rx,
            },
        )
    }
    /// `Ok(false)`: the queue was full and the report dropped. An error: the relay is gone.
    pub(super) fn send_raw(&self, report: &[u8]) -> Result<bool> {
        match self.raw.try_send(report.to_vec()) {
            Ok(()) => Ok(true),
            Err(mpsc::error::TrySendError::Full(_)) => Ok(false),
            Err(mpsc::error::TrySendError::Closed(_)) => {
                anyhow::bail!("the host relay's raw output ended")
            }
        }
    }
}

/// One holder's controller PCM destination.
#[derive(Clone)]
pub(super) enum PcmTarget {
    /// `ControllerAudio` datagrams on the holder's authenticated connection, with its epoch.
    Quic(quinn::Connection, u64),
    Direct(mpsc::Sender<Vec<u8>>),
}

/// The one capture of the controller sink reads this to know where each block goes; a
/// change of holder swaps it under the lock, so a former holder gets no further block.
#[derive(Clone, Default)]
pub(super) struct PcmRoute(Arc<Mutex<Option<PcmTarget>>>);
impl PcmRoute {
    pub(super) fn set(&self, target: Option<PcmTarget>) {
        if let Ok(mut current) = self.0.lock() {
            *current = target;
        }
    }
    /// One capture block to the current holder. Never waits: a full queue or a lost
    /// connection drops the block, and the capture goes on for the next holder.
    pub(super) fn deliver(&self, id: u64, pcm: &[u8]) {
        let target = self.0.lock().ok().and_then(|target| target.clone());
        match target {
            Some(PcmTarget::Quic(peer, epoch)) => {
                let Some(mtu) = peer.max_datagram_size() else {
                    return;
                };
                let Ok(parts) =
                    fragment_epoch(MediaKind::ControllerAudio, epoch, id, pcm, mtu.min(1200))
                else {
                    return;
                };
                for part in parts {
                    if peer.send_datagram(part).is_err() {
                        return;
                    }
                }
            }
            Some(PcmTarget::Direct(pcm_tx)) => {
                let _ = pcm_tx.try_send(pcm.to_vec());
            }
            None => {}
        }
    }
}

/// The raw holder's PCM destination: a host-held source's handoff, the screen's connection
/// with its media epoch, or the attached device's connection with that attachment's epoch.
/// An attachment that ended (another epoch) gets nothing.
pub(super) fn pcm_target(
    holder: &Holder,
    screen: Option<(&quinn::Connection, u64)>,
    attached: &BTreeMap<String, AttachedPads>,
    direct: Option<&(Holder, DirectOutput)>,
) -> Option<PcmTarget> {
    if let Some((_, output)) = direct.filter(|(h, _)| h == holder) {
        return Some(PcmTarget::Direct(output.pcm.clone()));
    }
    match holder {
        Holder::Screen => screen.map(|(peer, epoch)| PcmTarget::Quic(peer.clone(), epoch)),
        // Only through its `DirectOutput`, above.
        Holder::Host => None,
        Holder::Attached { device, epoch } => attached
            .get(device)
            .filter(|pads| pads.lane.epoch == *epoch)
            .map(|pads| PcmTarget::Quic(pads.peer.clone(), *epoch)),
    }
}

/// The raw holder's connection and feedback stream: the screen's, or the attached device's
/// of that epoch.
pub(super) fn raw_writer<'a>(
    holder: &Holder,
    screen: (
        Option<&'a quinn::Connection>,
        &'a mut Option<NativeFeedback>,
    ),
    attached: &'a mut BTreeMap<String, AttachedPads>,
) -> Option<(&'a quinn::Connection, &'a mut Option<NativeFeedback>)> {
    match holder {
        Holder::Screen => screen.0.map(|peer| (peer, screen.1)),
        Holder::Host => None,
        Holder::Attached { device, epoch } => attached
            .get_mut(device)
            .filter(|pads| pads.lane.epoch == *epoch)
            .map(|pads| (&pads.peer, &mut pads.native_feedback)),
    }
}

/// One raw report on a holder's stream. No stream yet (a raw slot just arrived): dropped,
/// the host renews every 50 ms. A lost writer is closed now and drained off the lock; the
/// game and every other pad go on.
pub(super) fn write_raw(
    peer: &quinn::Connection,
    writer: &mut Option<NativeFeedback>,
    report: &[u8],
    cleanups: &mut Vec<JoinHandle<()>>,
) {
    let sent = match writer.as_ref() {
        Some(native) if peer.close_reason().is_none() => native.sender.try_send(report),
        _ => Ok(false),
    };
    if let Err(error) = sent {
        mygs_library::log::line(
            "host",
            &format!("MyGS raw controller feedback stream lost: {error:#}"),
        );
        if let Some(lost) = writer.take() {
            cleanups.push(retire_native_feedback(lost));
        }
    }
}

/// The raw lane moved or ended: every attached device that no longer holds it loses its
/// feedback stream now (closed under the lock, drained off it), before another opens.
pub(super) fn retire_former(
    holder: Option<&Holder>,
    attached: &mut BTreeMap<String, AttachedPads>,
    cleanups: &mut Vec<JoinHandle<()>>,
) {
    for (device, pads) in attached {
        let holds = holder.is_some_and(|h| {
            matches!(h, Holder::Attached { device: d, epoch } if d == device && *epoch == pads.lane.epoch)
        });
        if !holds && let Some(former) = pads.native_feedback.take() {
            cleanups.push(retire_native_feedback(former));
        }
    }
}

#[cfg(test)]
#[path = "runtime_output_tests.rs"]
pub(super) mod tests;
