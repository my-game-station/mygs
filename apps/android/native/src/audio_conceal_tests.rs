//! On-time audio concealment in the ordered receive path.
use super::*;
use mss_audio::{FRAME_SAMPLES, MAX_CONSECUTIVE_PLC, OpusEncoder};

const MS: Duration = Duration::from_millis(1);

fn client() -> Client {
    Client {
        stopped: AtomicBool::new(false),
        commands: tokio::sync::mpsc::channel(1).0,
        input: Mutex::new(None),
        input_wake: tokio::sync::Notify::new(),
        events: Default::default(),
        microphone: Default::default(),
        close: Default::default(),
    }
}

fn media() -> ReceiverMedia {
    let options = ReceiverOptions {
        late_window: VIDEO_WINDOW,
        early_loss: true,
        request_recovery: true,
        ref_invalidation: false,
        delivery_reports: false,
        drop_events: false,
    };
    ReceiverMedia::new(
        8,
        true,
        Default::default(),
        mss_audio::AudioCodec::Opus,
        0,
        options,
    )
    .unwrap()
}

/// Opus packets 0.. of a steady tone, 5 ms apart in source time.
fn packets(count: u64) -> Vec<Option<mss_transport::MediaFrame>> {
    let mut encoder = OpusEncoder::new().unwrap();
    (0..count)
        .map(|id| mss_transport::MediaFrame {
            kind: MediaKind::Audio,
            epoch: 8,
            frame_id: id,
            pts_ns: Some(1_000_000_000 + 5_000_000 * id),
            payload: encoder.encode_samples(&vec![2000; FRAME_SAMPLES]).unwrap(),
        })
        .map(Some)
        .collect()
}

/// Audio events (tags 2 and 3) waiting for the player, with their timestamps.
fn played(client: &Client) -> Vec<u64> {
    std::iter::from_fn(|| client.events.lock().unwrap().pop())
        .filter(|event| event[0] == 3)
        .map(|event| u64::from_be_bytes(event[1..9].try_into().unwrap()))
        .collect()
}

fn push(
    media: &mut ReceiverMedia,
    client: &Client,
    frame: mss_transport::MediaFrame,
    now: Instant,
) {
    let audio = media.push_audio(frame, now);
    media.deliver_ordered_audio(client, now, audio);
}

/// A media tick: what the stream loop's 5 ms tick does for audio.
fn tick(media: &mut ReceiverMedia, client: &Client, dry_at: Option<Instant>, now: Instant) {
    let audio = media.drain_audio(now);
    media.deliver_ordered_audio(client, now, audio);
    media.conceal_audio(client, dry_at, now);
}

#[test]
fn a_15_ms_gap_is_concealed_before_the_next_packet_and_the_late_one_is_dropped() {
    let (client, mut media, mut frames) = (client(), media(), packets(5));
    let start = Instant::now();
    push(&mut media, &client, frames[0].take().unwrap(), start);
    assert_eq!(played(&client), [1_000_000_000]);
    // The output holds 8 ms; packets 1 and 2 are late, 3 comes 15 ms after 0.
    let dry_at = Some(start + 8 * MS);
    tick(&mut media, &client, dry_at, start + 5 * MS);
    assert!(played(&client).is_empty(), "not overdue yet");
    tick(&mut media, &client, dry_at, start + 10 * MS);
    assert_eq!(played(&client), [1_005_000_000]);
    tick(&mut media, &client, dry_at, start + 15 * MS);
    assert_eq!(played(&client), [1_010_000_000]);
    // Packets 1 and 2 arrive late: their time is played already, nothing doubles.
    push(
        &mut media,
        &client,
        frames[1].take().unwrap(),
        start + 16 * MS,
    );
    push(
        &mut media,
        &client,
        frames[2].take().unwrap(),
        start + 16 * MS,
    );
    assert!(played(&client).is_empty());
    // The next one plays, with no extra concealment in front of it.
    push(
        &mut media,
        &client,
        frames[3].take().unwrap(),
        start + 17 * MS,
    );
    assert_eq!(played(&client), [1_015_000_000]);
    assert_eq!(media.concealed_on_time, 2);
}

#[test]
fn packets_held_behind_a_concealed_one_follow_it_at_once() {
    let (client, mut media, mut frames) = (client(), media(), packets(4));
    let start = Instant::now();
    push(&mut media, &client, frames[0].take().unwrap(), start);
    // Packet 1 is missing; 2 is held for its group's parity.
    push(
        &mut media,
        &client,
        frames[2].take().unwrap(),
        start + 6 * MS,
    );
    assert_eq!(played(&client), [1_000_000_000]);
    tick(&mut media, &client, Some(start + 9 * MS), start + 10 * MS);
    assert_eq!(played(&client), [1_005_000_000, 1_010_000_000]);
}

#[test]
fn nothing_is_concealed_while_packets_arrive_on_time_or_the_output_holds_enough() {
    let (client, mut media, frames) = (client(), media(), packets(20));
    let start = Instant::now();
    for (index, frame) in frames.into_iter().flatten().enumerate() {
        let at = start + 5 * MS * index as u32;
        push(&mut media, &client, frame, at);
        // The output is nearly dry, but the next packet is not overdue.
        tick(&mut media, &client, Some(at), at + 4 * MS);
    }
    assert_eq!(played(&client).len(), 20);
    // Overdue, but the output still holds 30 ms, or does not report what it holds.
    let later = start + 200 * MS;
    tick(&mut media, &client, Some(later + 30 * MS), later);
    tick(&mut media, &client, None, later + 5 * MS);
    assert!(played(&client).is_empty());
    assert_eq!(media.concealed_on_time, 0);
}

#[test]
fn nothing_is_concealed_before_the_first_packet() {
    let (client, mut media) = (client(), media());
    let start = Instant::now();
    media.audio_released = Some(start);
    tick(&mut media, &client, Some(start), start + 50 * MS);
    assert!(played(&client).is_empty());
}

#[test]
fn concealment_on_time_stops_at_the_limit() {
    let (client, mut media, mut frames) = (client(), media(), packets(1));
    let start = Instant::now();
    push(&mut media, &client, frames[0].take().unwrap(), start);
    played(&client);
    for step in 2..40 {
        tick(&mut media, &client, Some(start), start + 5 * MS * step);
    }
    assert_eq!(played(&client).len(), MAX_CONSECUTIVE_PLC);
    assert_eq!(media.concealed_on_time, MAX_CONSECUTIVE_PLC as u64);
}

#[test]
fn packets_20_ms_late_neither_double_the_audio_nor_leave_a_hole() {
    let (client, mut media, frames) = (client(), media(), packets(40));
    let start = Instant::now();
    let mut times = Vec::new();
    // Every packet is due 5 ms after the last; packets 10 to 19 all come 20 ms late.
    for (index, frame) in frames.into_iter().flatten().enumerate() {
        let due = start + 5 * MS * index as u32;
        let arrives = if (10..20).contains(&index) {
            due + 20 * MS
        } else {
            due
        };
        times.push((arrives, frame));
    }
    times.sort_by_key(|(at, _)| *at);
    let mut pending = times.into_iter().peekable();
    // The output plays what it got: it runs dry 10 ms after the last packet it took.
    let mut dry_at = start;
    let mut now = start;
    let mut all = Vec::new();
    // Until the last packet: a source that stops altogether gets the bounded tail the limit test shows.
    while now <= start + 199 * MS {
        while pending.peek().is_some_and(|(at, _)| *at <= now) {
            let (at, frame) = pending.next().unwrap();
            push(&mut media, &client, frame, at);
        }
        tick(&mut media, &client, Some(dry_at), now);
        for pts in played(&client) {
            dry_at = dry_at.max(now) + 5 * MS;
            all.push(pts);
        }
        now += MS;
    }
    let expected: Vec<u64> = (0..40).map(|id| 1_000_000_000 + 5_000_000 * id).collect();
    assert_eq!(all, expected, "each 5 ms of the stream plays exactly once");
    assert!(media.concealed_on_time > 0);
}

#[test]
fn new_audio_after_a_host_capture_stall_plays_on_the_ids_concealed_for_it() {
    let (client, mut media, mut frames) = (client(), media(), packets(6));
    let start = Instant::now();
    push(&mut media, &client, frames[0].take().unwrap(), start);
    played(&client);
    // Capture stalls: ids 1 to 3 are concealed, so the concealed audio ends at 1.020 s.
    for step in 2..5 {
        tick(&mut media, &client, Some(start), start + 5 * MS * step);
    }
    assert_eq!(played(&client).len(), 3);
    // Capture resumes 60 ms on: the host goes on from id 1, with timestamps past the concealed end.
    let mut fresh = Vec::new();
    for (index, slot) in frames.iter_mut().enumerate().skip(1) {
        let mut frame = slot.take().unwrap();
        frame.pts_ns = Some(1_060_000_000 + 5_000_000 * (index as u64 - 1));
        fresh.push(frame.pts_ns.unwrap());
        push(&mut media, &client, frame, start + 30 * MS);
    }
    assert_eq!(
        played(&client),
        fresh,
        "every fresh packet plays once, in order"
    );
}

#[test]
fn nothing_is_concealed_once_the_ordered_queue_takes_no_more_packets() {
    let (client, mut media, mut frames) = (client(), media(), packets(1));
    let start = Instant::now();
    push(&mut media, &client, frames[0].take().unwrap(), start);
    played(&client);
    // The last id the queue can hold ends it: no id is left to give up for a concealed packet.
    let mut last = packets(1).remove(0).unwrap();
    last.frame_id = u64::MAX;
    push(&mut media, &client, last, start + 30 * MS);
    tick(&mut media, &client, Some(start), start + 60 * MS);
    played(&client);
    for step in 13..40 {
        tick(&mut media, &client, Some(start), start + 5 * MS * step);
    }
    assert!(
        played(&client).is_empty(),
        "the decoder is not advanced past the queue"
    );
    assert_eq!(media.concealed_on_time, 0);
}
