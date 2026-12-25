//! The raw lane of the host's own relay: the hidraw reader and `myinputv-guard` of the one
//! DualSense that joined by its press (`pads_raw_join`), its raw input to the game, the
//! game's raw output back, and the controller speaker and haptics PCM. The node and the
//! guard open and close on tasks, never on the relay's 1 ms tick, one at a time: an open
//! waits for the last close, and a newer ask for the open in flight. Closed on Leave,
//! unplug, refusal and stop; if the relay thread dies, dropping this ends the guard by EOF.
//! The USB speaker is SDL audio, which must open and close on the SDL thread: that blocks
//! the tick once per raw join and once per close. Its volume change runs elsewhere.
use super::bt_audio::{AudioStats, ControllerAudioOutput, controller_audio_bus, open_speaker};
use super::native_client::NativeClient;
use super::pads::Pads;
use super::{RelayEvent, RelayTransport};
use anyhow::Result;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::mpsc::Receiver;
use tokio::task::JoinHandle;

pub struct HostRaw {
    native: Option<NativeClient>,
    /// The newest node `Pads` asked for, not yet being opened.
    asked: Option<PathBuf>,
    opening: Option<JoinHandle<Result<NativeClient>>>,
    closing: Option<JoinHandle<()>>,
    speaker: Option<ControllerAudioOutput>,
    speaker_bus: Option<myinput::rawhid::DualSenseBus>,
    stats: Arc<AudioStats>,
    /// The game's raw output reports and controller PCM while this relay holds the lane.
    output: Receiver<Vec<u8>>,
    pcm: Receiver<Vec<u8>>,
}
impl HostRaw {
    pub fn new(output: Receiver<Vec<u8>>, pcm: Receiver<Vec<u8>>) -> Self {
        Self {
            native: None,
            asked: None,
            opening: None,
            closing: None,
            speaker: None,
            speaker_bus: None,
            stats: Arc::default(),
            output,
            pcm,
        }
    }
    /// One relay turn, inside a Tokio runtime. `ask`: `PadsUpdate::raw_join`.
    pub async fn tick(
        &mut self,
        pads: &mut Pads,
        ask: Option<PathBuf>,
        relay: &mut impl RelayTransport,
    ) -> Result<()> {
        self.asked = ask.or(self.asked.take());
        if self.closing.as_ref().is_some_and(JoinHandle::is_finished) {
            self.closing = None;
        }
        if self.opening.as_ref().is_some_and(JoinHandle::is_finished)
            && let Some(opening) = self.opening.take()
        {
            let opened = opening.await.map_err(anyhow::Error::from);
            self.opened(pads, opened.and_then(std::convert::identity));
        }
        // One guard at a time: two never hold one pad, and an answer is never for another ask.
        if self.closing.is_none()
            && self.opening.is_none()
            && self.native.is_none()
            && let Some(node) = self.asked.take()
        {
            self.opening = Some(tokio::spawn(async move { NativeClient::open(&node).await }));
        }
        let Some(native) = &mut self.native else {
            // Nothing queued for a former lane reaches the next one.
            while self.output.try_recv().is_ok() {}
            while self.pcm.try_recv().is_ok() {}
            return Ok(());
        };
        let input = native.latest_input()?.map(<[u8]>::to_vec);
        if pads.raw_held() && !native.connected() {
            log("host DualSense left the raw lane");
            pads.raw_fallback();
        }
        if !pads.raw_held() {
            self.close();
            return Ok(());
        }
        let ready = pads.raw_ready();
        if let Some(input) = input.filter(|_| ready) {
            relay.send(RelayEvent::RawInput(input))?;
        }
        while let Ok(report) = self.output.try_recv() {
            if ready {
                native.feedback(&report)?;
            }
        }
        let bus = controller_audio_bus(native.audio_bus(), ready);
        if bus != self.speaker_bus {
            self.speaker_bus = bus;
            close_speaker(self.speaker.take());
            self.speaker = open_speaker(bus, native, &self.stats);
        }
        while let Ok(pcm) = self.pcm.try_recv() {
            if let Some(speaker) = &self.speaker
                && let Err(error) = speaker.push(&pcm)
            {
                log(&format!("host DualSense audio stopped: {error:#}"));
                close_speaker(self.speaker.take());
            }
        }
        Ok(())
    }
    /// An open finished. With a newer ask waiting it was for a pad that has left since:
    /// it is closed, and never taken as the answer for the pad that asked next.
    fn opened(&mut self, pads: &mut Pads, opened: Result<NativeClient>) {
        let stale = self.asked.is_some();
        let mut native = match opened {
            Ok(native) => native,
            Err(error) if stale => return log(&format!("host DualSense open: {error:#}")),
            Err(error) => {
                log(&format!("host DualSense plays typed: {error:#}"));
                pads.raw_joined(None);
                return;
            }
        };
        let joined = !stale
            && native.begin_attachment().is_ok()
            && pads.raw_joined(Some((native.offer(), native.path())));
        self.native = Some(native);
        if !joined {
            self.close();
        }
    }
    /// Motors off, trigger effects freed, the guard stopped: off the tick. The next open
    /// waits for it.
    fn close(&mut self) {
        close_speaker(self.speaker.take());
        self.speaker_bus = None;
        if let Some(mut native) = self.native.take() {
            self.closing = Some(tokio::spawn(async move {
                let _ = native.feedback(&native.neutral_output());
                if let Err(error) = native.stop().await {
                    log(&format!("host DualSense guard: {error:#}"));
                }
            }));
        }
    }
    /// The relay stops: an open in flight is abandoned (its guard sees EOF, neutralizes and
    /// exits), one that had finished is closed like a held lane, and the pad is left neutral.
    pub async fn stop(&mut self) {
        if let Some(opening) = self.opening.take() {
            opening.abort();
            if let Ok(Ok(native)) = opening.await {
                self.native = Some(native);
            }
        }
        self.close();
        if let Some(closing) = self.closing.take() {
            let _ = closing.await;
        }
        // The Bluetooth audio workers of this game, joined; their counters go to the log.
        self.stats.finish().await;
    }
}
/// Closes a speaker on this (the SDL) thread; the wait for its volume to come back runs
/// on a blocking thread, which the runtime lets finish when the relay stops.
fn close_speaker(speaker: Option<ControllerAudioOutput>) {
    if let Some(ControllerAudioOutput::Usb(speaker)) = speaker {
        let volume = speaker.close();
        tokio::task::spawn_blocking(move || drop(volume));
    }
}
fn log(message: &str) {
    mygs_library::log::line("host", message);
}

#[cfg(test)]
#[path = "host_raw_tests.rs"]
mod tests;
