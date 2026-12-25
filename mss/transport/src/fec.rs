//! Optional fixed or variable-width XOR FEC. Originals are delivered immediately; recovery never adds
//! reliable transport or head-of-line waiting. One decoder belongs to one stream epoch.
//! Video negotiated with `fec-rs-v1` uses the Reed-Solomon blocks of `fec_rs` instead; the
//! decoder reads every format, so a receiver builds the same one for any host. Audio
//! negotiated with `audio-fec-rs-v1` uses Reed-Solomon 4 + 2 blocks on the same groups.
use crate::fec_rs::{self, RsDecoder, RsEncoder};
use crate::media::age_ns;
use crate::{MAX_FRAME, MAX_PTS_NS, MediaFrame, MediaKind, ReassemblyEvent, ReassemblyObserver};
use anyhow::{Result, ensure};
use rustc_hash::FxHashMap;
use std::{
    collections::{BTreeSet, HashMap},
    time::{Duration, Instant},
};
/// The largest protected original at the standard 1200-byte datagram, and for audio always.
pub const FEC_MAX_SHARD: usize = 1128;
/// The largest protected video original: AU shards grow with the session's datagram size,
/// up to [`crate::LARGE_PACKET`], so a receiver takes these from any host. A sender only
/// makes them for a receiver that asked for larger datagrams.
pub const FEC_LARGE_MAX_SHARD: usize = FEC_MAX_SHARD + crate::LARGE_PACKET - crate::STANDARD_PACKET;

/// The largest original of `kind` that parity covers. Audio keeps today's limit, so both
/// ends agree on which audio frames are protected whatever the datagram size.
pub(crate) fn max_shard(kind: MediaKind) -> usize {
    match kind {
        MediaKind::Video => FEC_LARGE_MAX_SHARD,
        _ => FEC_MAX_SHARD,
    }
}
pub const FEC_TTL: Duration = Duration::from_millis(200);
pub const FEC_MAX_GROUPS: usize = 256;
pub const FEC_MAX_BYTES: usize = 8 * 1024 * 1024;
const WIDTH: usize = 4;
const MAX_WIDTH: usize = 8;
// The adaptive capability reserves the high bit of a video shard ID as a
// marker and its bottom two bits as the width code. Decode before replay checks.
const ADAPTIVE_ID: u64 = 1 << 63;
const ADAPTIVE_WIDTHS: [usize; 3] = [2, 4, 8];
// Width code 3 marks a Reed-Solomon original, see `fec_rs`.
const RS_CODE: u64 = 3;

/// The plain shard ID of a video original as sent, without the FEC marker bits.
pub fn fec_source_id(wire: u64) -> u64 {
    match (wire & ADAPTIVE_ID != 0, wire & 3) {
        (false, _) => wire,
        (true, RS_CODE) => fec_rs::unmark(wire).0,
        (true, _) => (wire & !ADAPTIVE_ID) >> 2,
    }
}
fn protected(kind: MediaKind) -> bool {
    matches!(kind, MediaKind::Video | MediaKind::Audio)
}
fn parity_id(kind: MediaKind, start: u64) -> Result<u64> {
    start
        .checked_mul(8)
        .and_then(|v| v.checked_add(kind as u64))
        .ok_or_else(|| anyhow::anyhow!("FEC sequence overflow"))
}
struct Source {
    data: Vec<u8>,
    pts_ns: Option<u64>,
}
struct Encoding {
    epoch: u64,
    start: u64,
    frames: Vec<Source>,
}
#[derive(Default)]
pub struct FecEncoder {
    groups: HashMap<MediaKind, Encoding>,
    adaptive_width: Option<usize>,
    rs: Option<RsEncoder>,
    audio_rs: Option<RsEncoder>,
}
impl FecEncoder {
    /// Reed-Solomon video parity, one parity shard per `width` originals of a block.
    /// Only for a receiver that asked for it; other kinds keep the fixed XOR groups.
    pub fn reed_solomon(width: usize) -> Self {
        Self {
            rs: Some(RsEncoder::new(width)),
            ..Self::default()
        }
    }

    /// Audio as Reed-Solomon 4 + 2 blocks instead of 4 + 1 XOR groups, for a receiver
    /// that asked with `audio-fec-rs-v1`.
    pub fn with_audio_reed_solomon(mut self) -> Self {
        self.audio_rs = Some(RsEncoder::audio());
        self
    }

    pub fn adaptive(width: usize) -> Self {
        assert!(ADAPTIVE_WIDTHS.contains(&width));
        Self {
            adaptive_width: Some(width),
            ..Self::default()
        }
    }

    pub fn push(&mut self, mut frame: MediaFrame) -> Result<Vec<MediaFrame>> {
        if !protected(frame.kind) {
            return Ok(vec![frame]);
        }
        ensure!(
            !frame.payload.is_empty() && frame.payload.len() <= MAX_FRAME,
            "invalid FEC source length"
        );
        ensure!(
            frame.pts_ns.is_none_or(|pts| pts <= MAX_PTS_NS),
            "invalid FEC source PTS"
        );
        if let Some(rs) = &mut self.rs
            && frame.kind == MediaKind::Video
        {
            return rs.push(frame);
        }
        if let Some(rs) = &mut self.audio_rs
            && frame.kind == MediaKind::Audio
        {
            if frame.payload.len() > FEC_MAX_SHARD {
                let mut output = rs.flush()?;
                output.insert(0, frame);
                return Ok(output);
            }
            return rs.push(frame);
        }
        if frame.payload.len() > max_shard(frame.kind) {
            self.groups.remove(&frame.kind);
            return Ok(vec![frame]);
        }
        let id = frame.frame_id;
        let width = self.adaptive_width.unwrap_or(WIDTH);
        if let Some(width) = self.adaptive_width {
            ensure!(
                frame.kind == MediaKind::Video && id < ADAPTIVE_ID / 4,
                "invalid adaptive FEC shard"
            );
            let code = ADAPTIVE_WIDTHS
                .iter()
                .position(|&candidate| candidate == width)
                .unwrap();
            frame.frame_id = ADAPTIVE_ID | (id << 2) | code as u64;
        }
        if id.is_multiple_of(width as u64) {
            self.groups.insert(
                frame.kind,
                Encoding {
                    epoch: frame.epoch,
                    start: id,
                    frames: Vec::with_capacity(width),
                },
            );
        }
        let Some(group) = self.groups.get_mut(&frame.kind) else {
            return Ok(vec![frame]);
        };
        if group.epoch != frame.epoch
            || group.start.checked_add(group.frames.len() as u64) != Some(id)
        {
            self.groups.remove(&frame.kind);
            return Ok(vec![frame]);
        }
        group.frames.push(Source {
            data: frame.payload.clone(),
            pts_ns: frame.pts_ns,
        });
        if group.frames.len() != width {
            return Ok(vec![frame]);
        }
        let group = self.groups.remove(&frame.kind).unwrap();
        let parity = make_parity(frame.kind, group, self.adaptive_width)?;
        Ok(vec![frame, parity])
    }
    /// Originals already left immediately. Emit parity for each incomplete tail;
    /// callers align the next frame to a fresh group boundary.
    pub fn flush(&mut self) -> Result<Vec<MediaFrame>> {
        let mut parity = self
            .groups
            .drain()
            .map(|(kind, group)| make_parity(kind, group, self.adaptive_width))
            .collect::<Result<Vec<_>>>()?;
        for rs in [&mut self.rs, &mut self.audio_rs].into_iter().flatten() {
            parity.extend(rs.flush()?);
        }
        Ok(parity)
    }
}
fn make_parity(
    kind: MediaKind,
    group: Encoding,
    adaptive_width: Option<usize>,
) -> Result<MediaFrame> {
    let count = group.frames.len();
    let width = adaptive_width.unwrap_or(WIDTH);
    ensure!((1..=width).contains(&count), "invalid FEC tail");
    let max = group.frames.iter().map(|f| f.data.len()).max().unwrap();
    let timed = group.frames[0].pts_ns.is_some();
    ensure!(
        group.frames.iter().all(|f| f.pts_ns.is_some() == timed),
        "mixed timed/untimed FEC group"
    );
    let header = 16 + width * if timed { 12 } else { 4 };
    let mut bytes = Vec::with_capacity(header + max);
    bytes.extend(b"AFEC");
    bytes.extend([
        if timed { 2 } else { 1 },
        kind as u8,
        count as u8,
        adaptive_width.unwrap_or(0) as u8,
    ]);
    bytes.extend(group.start.to_be_bytes());
    for i in 0..width {
        bytes.extend((group.frames.get(i).map_or(0, |f| f.data.len()) as u32).to_be_bytes());
    }
    if timed {
        for i in 0..width {
            bytes.extend(
                group
                    .frames
                    .get(i)
                    .and_then(|f| f.pts_ns)
                    .unwrap_or(0)
                    .to_be_bytes(),
            );
        }
    }
    let mut xor = vec![0u8; max];
    for frame in &group.frames {
        for (i, value) in frame.data.iter().enumerate() {
            xor[i] ^= value
        }
    }
    bytes.extend(xor);
    Ok(MediaFrame {
        kind: MediaKind::Parity,
        epoch: group.epoch,
        pts_ns: group.frames.last().unwrap().pts_ns,
        frame_id: parity_id(kind, group.start)?,
        payload: bytes,
    })
}

struct Parity {
    count: usize,
    lengths: [usize; MAX_WIDTH],
    timestamps: [Option<u64>; MAX_WIDTH],
    // Keep the wire allocation and borrow the XOR bytes after the header.
    header_len: usize,
    payload: Vec<u8>,
}
impl Parity {
    fn xor(&self) -> &[u8] {
        &self.payload[self.header_len..]
    }
}
struct CachedSource {
    offset: usize,
    len: usize,
    pts_ns: Option<u64>,
}
struct Group {
    created: Instant,
    frames: [Option<CachedSource>; MAX_WIDTH],
    data: Vec<u8>,
    parity: Option<Parity>,
}
impl Group {
    fn bytes(&self) -> usize {
        self.data.len() + self.parity.as_ref().map_or(0, |p| p.xor().len())
    }
}
type GroupKey = (MediaKind, u64, usize);
/// The ids seen in the last 1,024, for FEC originals and for access units.
#[derive(Default)]
pub(crate) struct Replay {
    pub(crate) highest: Option<u64>,
    seen: BTreeSet<u64>,
}
impl Replay {
    pub(crate) fn contains(&self, id: u64) -> bool {
        self.highest
            .is_some_and(|high| id < high.saturating_sub(1024))
            || self.seen.contains(&id)
    }
    pub(crate) fn insert(&mut self, id: u64) {
        let high = self.highest.map_or(id, |old| old.max(id));
        self.highest = Some(high);
        // Pop only the expired front; a full retain scanned ~1024 ids per packet (22% of the TV's receive thread).
        let floor = high.saturating_sub(1024);
        while self.seen.first().is_some_and(|value| *value < floor) {
            self.seen.pop_first();
        }
        self.seen.insert(id);
    }
}
#[derive(Default)]
pub struct FecDecoder {
    epoch: Option<u64>,
    observer: Option<ReassemblyObserver>,
    groups: FxHashMap<GroupKey, Group>,
    seen: [Replay; 2],
    oldest: Option<Instant>,
    bytes: usize,
    spare: Vec<u8>,
    recovered: u64,
    parity_seen: bool,
    rs: RsDecoder,
    audio_rs: RsDecoder,
    repaired: Vec<MediaFrame>,
}
impl FecDecoder {
    pub fn observe(&mut self, observer: ReassemblyObserver) {
        self.observer = Some(observer);
    }
    fn report_group(&self, key: GroupKey, group: &Group, reason: &'static str, now: Instant) {
        if key.0 == MediaKind::Video
            && let Some(observer) = &self.observer
        {
            observer(ReassemblyEvent {
                stage: "fec_cache",
                reason,
                epoch: self.epoch.unwrap_or(0),
                frame_id: key.1,
                pts_ns: group.frames.iter().flatten().find_map(|f| f.pts_ns),
                received: group.frames.iter().flatten().count(),
                expected: group.parity.as_ref().map_or(key.2, |p| p.count),
                age_ns: age_ns(now, group.created),
            });
        }
    }

    /// The group start when parity that has not arrived yet could still repair the missing
    /// original `id`: its group is cached without parity and the stream carries parity.
    /// None once nothing can repair it.
    pub fn awaiting_parity(&self, kind: MediaKind, id: u64) -> Option<u64> {
        if !self.parity_seen {
            // A stream without FEC never sends the parity a group would wait for.
            return None;
        }
        ADAPTIVE_WIDTHS.iter().find_map(|&width| {
            let start = id / width as u64 * width as u64;
            let group = self.groups.get(&(kind, start, width))?;
            (group.parity.is_none() && group.frames[(id - start) as usize].is_none())
                .then_some(start)
        })
    }

    /// True while Reed-Solomon parity that has not arrived yet could still rebuild the
    /// missing video original `id`; several losses in one block can all be rebuilt.
    pub fn rs_can_repair(&self, id: u64) -> bool {
        self.rs.can_repair(id)
    }

    /// Shards a Reed-Solomon block rebuilt during the last `push_pair`, in shard order.
    /// One arrival can rebuild many, so they do not fit the pair.
    pub fn take_repaired(&mut self) -> Vec<MediaFrame> {
        std::mem::take(&mut self.repaired)
    }

    /// Open groups and blocks. Each scheme keeps its own FEC_MAX_GROUPS and FEC_MAX_BYTES bound.
    pub fn pending_groups(&self) -> usize {
        self.groups.len() + self.rs.pending() + self.audio_rs.pending()
    }
    pub fn buffered_bytes(&self) -> usize {
        self.bytes + self.rs.bytes() + self.audio_rs.bytes()
    }
    pub fn recovered_frames(&self) -> u64 {
        self.recovered
    }
    pub fn expire(&mut self, now: Instant) {
        self.rs
            .expire(now, self.epoch.unwrap_or(0), self.observer.as_ref());
        // Cache diagnostics describe video only, as with the XOR groups.
        self.audio_rs.expire(now, 0, None);
        if self
            .oldest
            .is_none_or(|at| now.saturating_duration_since(at) < FEC_TTL)
        {
            return;
        }
        self.oldest = None;
        // Take the map so diagnostic reporting and recycling can use the decoder.
        let mut groups = std::mem::take(&mut self.groups);
        groups.retain(|&key, group| {
            if now.saturating_duration_since(group.created) < FEC_TTL {
                self.note_creation(group.created);
                true
            } else {
                let reason = if group.parity.is_some() {
                    "parity_insufficient"
                } else {
                    "no_parity"
                };
                self.report_group(key, group, reason, now);
                self.release(group);
                false
            }
        });
        self.groups = groups;
    }

    fn note_creation(&mut self, at: Instant) {
        self.oldest = Some(self.oldest.map_or(at, |oldest| oldest.min(at)));
    }

    fn release(&mut self, group: &mut Group) {
        self.bytes -= group.bytes();
        if group.data.capacity() > self.spare.capacity() {
            self.spare = std::mem::take(&mut group.data);
            self.spare.clear();
        }
    }

    fn remove(&mut self, key: GroupKey) -> Option<Group> {
        let group = self.groups.remove(&key);
        if self.groups.is_empty() {
            self.oldest = None;
        }
        group
    }
    fn epoch(&mut self, epoch: u64) -> Result<()> {
        ensure!(
            self.epoch.is_none_or(|active| active == epoch),
            "FEC epoch mismatch; reset decoder on attach"
        );
        self.epoch = Some(epoch);
        Ok(())
    }
    fn seen(&self, kind: MediaKind, id: u64) -> bool {
        self.seen[usize::from(kind == MediaKind::Audio)].contains(id)
    }
    fn remember(&mut self, kind: MediaKind, id: u64) {
        self.seen[usize::from(kind == MediaKind::Audio)].insert(id)
    }
    fn group(&mut self, key: GroupKey, now: Instant) -> &mut Group {
        if !self.groups.contains_key(&key) {
            while self.groups.len() >= FEC_MAX_GROUPS
                || self.bytes + FEC_LARGE_MAX_SHARD * (MAX_WIDTH + 1) > FEC_MAX_BYTES
            {
                // Only this cache's own bytes: evicting groups cannot lower the Reed-Solomon caches.
                let Some((&oldest, _)) = self.groups.iter().min_by_key(|(_, g)| g.created) else {
                    break;
                };
                if let Some(mut group) = self.remove(oldest) {
                    self.report_group(oldest, &group, "budget_eviction", now);
                    self.release(&mut group);
                }
            }
            self.note_creation(now);
            self.groups.insert(
                key,
                Group {
                    created: now,
                    frames: std::array::from_fn(|_| None),
                    data: std::mem::take(&mut self.spare),
                    parity: None,
                },
            );
        }
        self.groups.get_mut(&key).unwrap()
    }

    pub fn push(&mut self, frame: MediaFrame, now: Instant) -> Result<Vec<MediaFrame>> {
        let mut frames: Vec<_> = self.push_pair(frame, now)?.into_iter().flatten().collect();
        frames.append(&mut self.repaired);
        Ok(frames)
    }

    fn accept_repaired(&mut self, frames: Vec<MediaFrame>) {
        for frame in frames {
            if !self.seen(frame.kind, frame.frame_id) {
                self.remember(frame.kind, frame.frame_id);
                self.recovered = self.recovered.saturating_add(1);
                self.repaired.push(frame);
            }
        }
    }

    fn report_duplicate(&self, frame: &MediaFrame) {
        if frame.kind == MediaKind::Video
            && let Some(observer) = &self.observer
        {
            observer(ReassemblyEvent {
                stage: "fec",
                reason: if self.seen[usize::from(frame.kind == MediaKind::Audio)]
                    .seen
                    .contains(&frame.frame_id)
                {
                    "duplicate_original"
                } else {
                    "outside_replay_window"
                },
                epoch: frame.epoch,
                frame_id: frame.frame_id,
                pts_ns: frame.pts_ns,
                received: 1,
                expected: 1,
                age_ns: 0,
            });
        }
    }

    /// Return the original and any repaired shard without a per-datagram output allocation.
    pub fn push_pair(
        &mut self,
        mut frame: MediaFrame,
        now: Instant,
    ) -> Result<[Option<MediaFrame>; 2]> {
        self.expire(now);
        if !protected(frame.kind) && frame.kind != MediaKind::Parity {
            return Ok([Some(frame), None]);
        }
        ensure!(
            !frame.payload.is_empty() && frame.payload.len() <= MAX_FRAME,
            "invalid FEC frame length"
        );
        ensure!(
            frame.pts_ns.is_none_or(|pts| pts <= MAX_PTS_NS),
            "invalid FEC source PTS"
        );
        if frame.kind == MediaKind::Parity && fec_rs::is_parity(&frame.payload) {
            self.epoch(frame.epoch)?;
            self.parity_seen = true;
            let rebuilt = match fec_rs::parity_kind(&frame.payload)? {
                MediaKind::Audio => self.audio_rs.parity(frame, now, None)?,
                _ => self.rs.parity(frame, now, self.observer.as_ref())?,
            };
            self.accept_repaired(rebuilt);
            return Ok([None, None]);
        }
        if protected(frame.kind)
            && frame.frame_id & ADAPTIVE_ID != 0
            && frame.frame_id & 3 == RS_CODE
        {
            let (id, index) = fec_rs::unmark(frame.frame_id);
            frame.frame_id = id;
            self.epoch(frame.epoch)?;
            if self.seen(frame.kind, id) {
                self.report_duplicate(&frame);
                return Ok([None, None]);
            }
            let rebuilt = if frame.kind == MediaKind::Audio {
                self.audio_rs.original(&frame, index, now, None)?
            } else {
                self.rs
                    .original(&frame, index, now, self.observer.as_ref())?
            };
            self.remember(frame.kind, id);
            self.accept_repaired(rebuilt);
            return Ok([Some(frame), None]);
        }
        let (kind, start, width, parity) = if frame.kind == MediaKind::Parity {
            let p = &frame.payload;
            ensure!(
                p.len() >= 16 && &p[..4] == b"AFEC" && matches!(p[4], 1 | 2),
                "invalid FEC parity header"
            );
            let kind = MediaKind::try_from(p[5])?;
            let count = p[6] as usize;
            let width = match p[7] as usize {
                0 if protected(kind) => WIDTH,
                width if kind == MediaKind::Video && ADAPTIVE_WIDTHS.contains(&width) => width,
                _ => anyhow::bail!("invalid FEC protected kind or width"),
            };
            let timed = p[4] == 2;
            let timestamp_offset = 16 + 4 * width;
            let header_len = timestamp_offset + if timed { 8 * width } else { 0 };
            ensure!(
                (1..=width).contains(&count) && p.len() >= header_len,
                "invalid FEC shard count or truncated header"
            );
            let start = u64::from_be_bytes(p[8..16].try_into().unwrap());
            ensure!(
                start.is_multiple_of(width as u64)
                    && start.checked_add(width as u64 - 1).is_some()
                    && parity_id(kind, start)? == frame.frame_id,
                "invalid FEC group identity"
            );
            let mut timestamps = [None; MAX_WIDTH];
            if timed {
                for (index, bytes) in p[timestamp_offset..header_len]
                    .as_chunks::<8>()
                    .0
                    .iter()
                    .enumerate()
                {
                    let pts = u64::from_be_bytes(*bytes);
                    if index < count {
                        ensure!(pts <= MAX_PTS_NS, "invalid parity PTS");
                        timestamps[index] = Some(pts);
                    } else {
                        ensure!(pts == 0, "nonzero unused parity timestamps");
                    }
                }
            }
            ensure!(
                frame.pts_ns == timestamps[count - 1],
                "invalid parity PTS metadata"
            );
            let mut lengths = [0; MAX_WIDTH];
            for (index, bytes) in p[16..timestamp_offset]
                .as_chunks::<4>()
                .0
                .iter()
                .enumerate()
            {
                let size = u32::from_be_bytes(*bytes) as usize;
                ensure!(
                    if index < count {
                        (1..=max_shard(kind)).contains(&size)
                    } else {
                        size == 0
                    },
                    "invalid FEC shard lengths"
                );
                lengths[index] = size;
            }
            let max = *lengths.iter().max().unwrap();
            ensure!(p.len() == header_len + max, "invalid parity payload size");
            (
                kind,
                start,
                width,
                Some(Parity {
                    count,
                    lengths,
                    timestamps,
                    header_len,
                    payload: std::mem::take(&mut frame.payload),
                }),
            )
        } else {
            let width = if frame.kind == MediaKind::Video && frame.frame_id & ADAPTIVE_ID != 0 {
                let code = (frame.frame_id & 3) as usize;
                frame.frame_id = (frame.frame_id & !ADAPTIVE_ID) >> 2;
                *ADAPTIVE_WIDTHS
                    .get(code)
                    .ok_or_else(|| anyhow::anyhow!("invalid FEC shard width"))?
            } else {
                WIDTH
            };
            (
                frame.kind,
                frame.frame_id / width as u64 * width as u64,
                width,
                None,
            )
        };
        self.epoch(frame.epoch)?;
        let key = (kind, start, width);
        let mut output = [None, None];
        if let Some(parity) = parity {
            self.parity_seen = true;
            if (0..parity.count).all(|i| self.seen(kind, start + i as u64)) {
                if let Some(mut group) = self.remove(key) {
                    self.release(&mut group);
                }
                return Ok(output);
            }
            let group = self.group(key, now);
            for (i, part) in group.frames.iter().enumerate() {
                ensure!(
                    part.as_ref().is_none_or(
                        |p| p.len == parity.lengths[i] && p.pts_ns == parity.timestamps[i]
                    ),
                    "FEC length conflicts with original"
                )
            }
            if let Some(old) = &group.parity {
                ensure!(
                    old.count == parity.count
                        && old.lengths == parity.lengths
                        && old.timestamps == parity.timestamps
                        && old.xor() == parity.xor(),
                    "conflicting duplicate parity"
                );
                return Ok(output);
            }
            let len = parity.xor().len();
            group.parity = Some(parity);
            self.bytes += len;
        } else {
            if self.seen(kind, frame.frame_id) {
                self.report_duplicate(&frame);
                return Ok(output);
            }
            if frame.payload.len() <= max_shard(kind) {
                let index = (frame.frame_id - start) as usize;
                let group = self.group(key, now);
                ensure!(
                    group.parity.as_ref().is_none_or(|p| index < p.count
                        && p.lengths[index] == frame.payload.len()
                        && p.timestamps[index] == frame.pts_ns),
                    "original length conflicts with parity"
                );
                let len = frame.payload.len();
                let offset = group.data.len();
                if offset == 0 {
                    group.data.reserve(width * max_shard(kind));
                }
                group.data.extend_from_slice(&frame.payload);
                group.frames[index] = Some(CachedSource {
                    offset,
                    len,
                    pts_ns: frame.pts_ns,
                });
                self.bytes += len;
            }
            self.remember(kind, frame.frame_id);
            output[0] = Some(frame);
        }

        let mut recovered = None;
        let mut complete = false;
        if let Some(group) = self.groups.get(&key) {
            let count = group.parity.as_ref().map_or(width, |p| p.count);
            let mut missing = group.frames[..count]
                .iter()
                .enumerate()
                .filter_map(|(i, p)| p.is_none().then_some(i));
            match (missing.next(), missing.next(), &group.parity) {
                (None, _, _) => complete = true,
                (Some(index), None, Some(_)) => {
                    let mut group = self.remove(key).unwrap();
                    let mut parity = group.parity.take().unwrap();
                    self.bytes -= parity.xor().len();
                    for part in group.frames.iter().flatten() {
                        for (to, from) in parity.payload[parity.header_len..]
                            .iter_mut()
                            .zip(&group.data[part.offset..][..part.len])
                        {
                            *to ^= from;
                        }
                    }
                    let end = parity.header_len + parity.lengths[index];
                    parity.payload.copy_within(parity.header_len..end, 0);
                    parity.payload.truncate(parity.lengths[index]);
                    recovered = Some(MediaFrame {
                        kind,
                        epoch: self.epoch.unwrap(),
                        pts_ns: parity.timestamps[index],
                        frame_id: start + index as u64,
                        payload: parity.payload,
                    });
                    self.release(&mut group);
                }
                _ => {}
            }
        }
        if complete && let Some(mut group) = self.remove(key) {
            self.release(&mut group);
        }
        if let Some(frame) = recovered
            && !self.seen(kind, frame.frame_id)
        {
            self.remember(kind, frame.frame_id);
            self.recovered = self.recovered.saturating_add(1);
            output[1] = Some(frame);
        }
        Ok(output)
    }
}

#[cfg(test)]
mod adaptive_tests {
    use super::*;

    #[test]
    fn variable_width_repairs_one_loss_but_cannot_repair_two() -> Result<()> {
        for width in [2, 4, 8] {
            for losses in [1, 2] {
                let mut encoder = FecEncoder::adaptive(width);
                let mut decoder = FecDecoder::default();
                let now = Instant::now();
                let mut delivered = vec![];
                for id in 0..width as u64 {
                    for frame in encoder.push(MediaFrame {
                        kind: MediaKind::Video,
                        epoch: 1,
                        pts_ns: Some(123),
                        frame_id: id,
                        payload: vec![id as u8; 12 + id as usize],
                    })? {
                        if frame.kind == MediaKind::Parity || id >= losses {
                            delivered.extend(decoder.push(frame, now)?);
                        }
                    }
                }
                assert_eq!(decoder.recovered_frames(), u64::from(losses == 1));
                if losses == 1 {
                    assert_eq!(delivered.len(), width);
                    let repaired = delivered.iter().find(|frame| frame.frame_id == 0).unwrap();
                    assert_eq!(repaired.payload, vec![0; 12]);
                    assert_eq!(repaired.pts_ns, Some(123));
                } else {
                    assert_eq!(delivered.len(), width - 2);
                }
            }
        }
        Ok(())
    }

    #[test]
    fn full_reed_solomon_caches_do_not_starve_or_panic_the_xor_cache() -> Result<()> {
        let mut decoder = FecDecoder::default();
        let now = Instant::now();
        // Each marked original at block index 255 reserves a whole block. 24 video blocks sit
        // just under the video cache's own bound, and one audio block adds to the sum.
        let marked = |kind, block: u64| MediaFrame {
            kind,
            epoch: 1,
            pts_ns: None,
            frame_id: fec_rs::mark(block * 1000 + 255, 255),
            payload: vec![1; 16],
        };
        for block in 0..24 {
            decoder.push(marked(MediaKind::Video, block), now)?;
        }
        decoder.push(marked(MediaKind::Audio, 100), now)?;
        assert!(decoder.buffered_bytes() + FEC_LARGE_MAX_SHARD * (MAX_WIDTH + 1) > FEC_MAX_BYTES);
        let audio = |id| MediaFrame {
            kind: MediaKind::Audio,
            epoch: 1,
            pts_ns: None,
            frame_id: id,
            payload: vec![2; 16],
        };
        assert_eq!(decoder.push(audio(200_000), now)?.len(), 1);
        assert_eq!(decoder.push(audio(200_004), now)?.len(), 1);
        // The first group survived the second one's arrival.
        assert_eq!(decoder.groups.len(), 2);
        Ok(())
    }
}
