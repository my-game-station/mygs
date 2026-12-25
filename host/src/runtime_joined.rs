//! Attached devices' controllers on a game: one path for a streamed game (`RunningGame`) and
//! a game played on this host's own screen (`LocalPads`). Seats, the raw
//! lane's input and feedback stream, and the controller sink that follows the raw holder.
use super::*;
use std::collections::BTreeMap;

pub(super) type Joined = BTreeMap<String, AttachedPads>;

/// Under the host lock: seats reserved for an attachment's arrivals before anything is
/// built; refused arrivals come back with why. A raw arrival's feedback stream opens off
/// the lock on this attachment's connection.
pub(super) fn plan(
    controller: &mut Controllers,
    joined: &Joined,
    instance: &str,
    (device, epoch): (&str, u64),
    arrivals: Vec<ControllerArrival>,
    raw: Option<u8>,
) -> (LateArrivals, Vec<(u8, anyhow::Error)>) {
    let (pending, refused) = controller.plan_for(&attached(device, epoch), instance, arrivals, raw);
    let lane = joined
        .get(device)
        .filter(|pads| {
            pending.has_raw() && pads.lane.epoch == epoch && pads.native_feedback.is_none()
        })
        .map(|pads| (pads.peer.clone(), epoch));
    (LateArrivals { pending, lane }, refused)
}

/// Seats what was built for an attachment; a device whose reservation is gone is dropped.
/// A raw lane's stream is kept only if that attachment now holds the game's raw lane.
pub(super) fn seat(
    controller: &mut Controllers,
    joined: &mut Joined,
    drains: &mut Vec<JoinHandle<()>>,
    instance: &str,
    built: BuiltArrivals,
) -> Result<Vec<(u8, EmulatorKind)>> {
    let seated = controller.seat(instance, built.devices);
    if let Some((feedback, epoch)) = built.lane {
        let pads = match controller.raw_holder() {
            Some(Holder::Attached {
                device,
                epoch: held,
            }) if held == epoch => joined
                .get_mut(&device)
                .filter(|pads| pads.lane.epoch == epoch && pads.native_feedback.is_none()),
            _ => None,
        };
        match pads {
            Some(pads) => pads.native_feedback = Some(feedback),
            None => drains.push(retire_native_feedback(feedback)),
        }
    }
    seated
}

/// The attachment ended (Leave, loss, revocation): its seats are free, devices neutral.
pub(super) fn leave(
    controller: &mut Controllers,
    joined: &mut Joined,
    drains: &mut Vec<JoinHandle<()>>,
    device: &str,
    epoch: u64,
) {
    if joined
        .get(device)
        .is_some_and(|pads| pads.lane.epoch == epoch)
        && let Some(feedback) = joined.remove(device).and_then(|pads| pads.native_feedback)
    {
        drains.push(retire_native_feedback(feedback));
    }
    let _ = controller.leave(&attached(device, epoch));
}

/// An attached device's raw input, into its own relay only.
pub(super) fn native_input(
    controller: &mut Controllers,
    joined: &Joined,
    device: &str,
    frame: &MediaFrame,
    arrived: Instant,
) -> Result<()> {
    let epoch = joined.get(device).context("not attached")?.lane.epoch;
    controller.native_input_for(&attached(device, epoch), frame, epoch, Some(arrived))
}

/// After any change of seats: former raw holders lose their feedback stream (drained off
/// the lock) and the controller PCM goes to the raw holder, only for a standard DualSense.
/// Returns how the controller sink is read now (`pad_audio`).
pub(super) fn route_output(
    controller: &Controllers,
    joined: &mut Joined,
    drains: &mut Vec<JoinHandle<()>>,
    route: &output::PcmRoute,
    screen: Option<(&quinn::Connection, u64)>,
    direct: Option<&(Holder, DirectOutput)>,
    playing: bool,
) -> Option<PadAudio> {
    let holder = controller.raw_holder();
    drains.retain(|drain| !drain.is_finished());
    output::retire_former(holder.as_ref(), joined, drains);
    let audio = holder.as_ref().filter(|_| controller.raw_audio());
    route.set(audio.and_then(|holder| output::pcm_target(holder, screen, joined, direct)));
    pad_audio(
        audio.is_some(),
        false,
        controller.haptics().is_some() && playing,
    )
}

/// Where the controller sink is: on the game's private audio server (a streamed game), or
/// one opened on the user's own server while it is read (a locally played game).
#[derive(Clone)]
pub(super) enum PadSink {
    Private {
        server: String,
        name: String,
    },
    User,
    /// Tests: nothing is opened or read.
    #[cfg(test)]
    Absent,
}

/// The one reader of the controller sink for `mode`, on its own task: the raw holder's PCM
/// (`Stream`) or a virtual DualSense's haptics as rumble (`Rumble`).
pub(super) fn start_pad_audio(
    mode: Option<PadAudio>,
    haptics: Option<Arc<myinput::virtual_dualsense::HapticLevel>>,
    sink: PadSink,
    route: output::PcmRoute,
) -> Option<(PadAudio, JoinHandle<()>)> {
    let mode = mode?;
    let level = match mode {
        PadAudio::Rumble => Some(haptics?),
        PadAudio::Stream => None,
    };
    let task = tokio::spawn(async move {
        let (server, name, _user) = match sink {
            PadSink::Private { server, name } => (server, name, None),
            PadSink::User => {
                match tokio::task::spawn_blocking(mss_media::UserPadSink::open).await {
                    Ok(Ok(sink)) => (sink.server().to_owned(), sink.name().to_owned(), Some(sink)),
                    Ok(Err(error)) => {
                        mygs_library::log::line(
                            "host",
                            &format!("MyGS controller sink unavailable: {error:#}"),
                        );
                        return;
                    }
                    Err(_) => return,
                }
            }
            #[cfg(test)]
            PadSink::Absent => return,
        };
        let what = if level.is_some() { "haptics" } else { "audio" };
        let mut capture =
            match mss_capture::controller_audio::ControllerAudioCapture::start(&server, &name) {
                Ok(capture) => capture,
                Err(error) => {
                    mygs_library::log::line(
                        "host",
                        &format!("MyGS controller {what} unavailable: {error:#}"),
                    );
                    return;
                }
            };
        let mut id = 0u64;
        while let Some(pcm) = capture.recv().await {
            match &level {
                Some(level) => level.set_from_pcm(&pcm),
                None => route.deliver(id, &pcm),
            }
            id = id.wrapping_add(1);
        }
    });
    Some((mode, task))
}
