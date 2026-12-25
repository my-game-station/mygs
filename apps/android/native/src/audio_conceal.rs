//! On-time audio concealment: a late packet is concealed before the output runs dry.
use super::*;

/// How far ahead of the next audio packet's due time, and of the output running dry, a
/// concealed packet goes out: the 5 ms media tick, so the next tick is not too late.
const CONCEAL_MARGIN: Duration = Duration::from_millis(5);
/// On-time concealment: the next packet is overdue (one packet plus the margin after the last
/// one released, one packet after the last concealed one) and the output runs dry within one
/// packet plus the margin. Nothing before the first packet or while the output does not report.
fn conceal_due(
    now: Instant,
    packet: Duration,
    released: Option<Instant>,
    concealed: Option<Instant>,
    dry_at: Option<Instant>,
) -> bool {
    let (Some(released), Some(dry_at)) = (released, dry_at) else {
        return false;
    };
    let due = concealed.map_or(released + packet + CONCEAL_MARGIN, |at| at + packet);
    now >= due && dry_at < now + packet + CONCEAL_MARGIN
}

impl ReceiverMedia {
    pub(super) fn deliver_ordered_audio(
        &mut self,
        client: &Client,
        now: Instant,
        audio: Vec<Delivery>,
    ) {
        if !audio.is_empty() {
            self.audio_released = Some(now);
            self.audio_concealed = None;
        }
        for delivery in audio {
            deliver_audio(client, &mut self.audio_decoder, delivery.frame);
        }
    }

    /// Plays one concealed packet now when the next one is late and the output, which reports
    /// when it runs dry, would otherwise run dry; that packet is then dropped if it arrives.
    pub(super) fn conceal_audio(&mut self, client: &Client, dry_at: Option<Instant>, now: Instant) {
        let packet = self.audio_decoder.packet_duration();
        if !conceal_due(
            now,
            packet,
            self.audio_released,
            self.audio_concealed,
            dry_at,
        ) {
            return;
        }
        // Only an id the queue gives up: once concealed, the decoder refuses it as old, so a
        // packet the queue still delivers would be lost.
        if !self.audio_decoder.can_conceal() || !self.audio_order.skip_next(now) {
            return;
        }
        match self.audio_decoder.conceal_next() {
            Ok(Some(chunk)) => {
                self.audio_concealed = Some(now);
                self.concealed_on_time += 1;
                send_audio(client, &chunk);
                // Packets held behind the concealed one follow at once.
                let audio = self.drain_audio(now);
                self.deliver_ordered_audio(client, now, audio);
            }
            Ok(None) => {}
            Err(e) => drop_frame(client, e),
        }
    }
}
