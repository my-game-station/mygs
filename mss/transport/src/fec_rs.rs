//! Reed-Solomon video parity, negotiated with `fec-rs-v1`. One block covers up to
//! [`FEC_RS_MAX_SOURCE`] consecutive shards of one access unit and carries several parity
//! shards; any `k` of the `k + m` rebuild the block. Originals leave immediately, as with XOR.
//!
//! Wire format. An original keeps its payload and gets the shard ID
//! `1 << 63 | (id << 8 | index in block) << 2 | 3`. A parity frame is
//! `"ARS1", k - 1, m - 1, parity index, 0, block start (u64)` followed by the parity shard. The
//! protected form of an original is `length (u16), timed (u8), pts (u64), payload`, zero padded
//! to the even shard size of its block, so a rebuilt shard carries its own length and time.
//!
//! Audio negotiated with `audio-fec-rs-v1` uses the same blocks, 4 originals and 2 parity
//! aligned to the XOR groups: the parity header's last byte is the audio kind and the parity
//! ID carries [`AUDIO_PARITY`].
use crate::media::age_ns;
use crate::{
    FEC_LARGE_MAX_SHARD, FEC_MAX_BYTES, FEC_MAX_GROUPS, FEC_TTL, MAX_PTS_NS, MediaFrame, MediaKind,
    ReassemblyEvent, ReassemblyObserver,
};
use anyhow::{Result, ensure};
use reed_solomon_simd::{ReedSolomonDecoder, ReedSolomonEncoder};
use rustc_hash::FxHashMap;
use std::time::Instant;

pub const FEC_RS_MAX_SOURCE: usize = 256;
const MAGIC: &[u8; 4] = b"ARS1";
const HEADER: usize = 16;
const META: usize = 11;
// Decoder layout only: parity on the wire is sized by the largest original of its block.
const STRIDE: usize = (META + FEC_LARGE_MAX_SHARD + 1) & !1;
const MAX_ID: u64 = 1 << 50;
const PARITY_ID: u64 = 1 << 62;
const AUDIO_PARITY: u64 = 1 << 61;
/// Originals per audio block, the same groups as audio XOR.
pub const AUDIO_GROUP: u64 = 4;

fn parity_frame_id(kind: MediaKind, start: u64, index: usize) -> u64 {
    let audio = if kind == MediaKind::Audio {
        AUDIO_PARITY
    } else {
        0
    };
    PARITY_ID | audio | start << 8 | index as u64
}

pub(crate) fn is_parity(payload: &[u8]) -> bool {
    payload.starts_with(MAGIC)
}

pub(crate) fn mark(id: u64, index: usize) -> u64 {
    1 << 63 | ((id << 8 | index as u64) << 2) | 3
}

/// The plain shard ID and block index of a marked original.
pub(crate) fn unmark(wire: u64) -> (u64, usize) {
    let value = (wire & !(1 << 63)) >> 2;
    (value >> 8, (value & 0xff) as usize)
}

pub(crate) struct RsEncoder {
    kind: MediaKind,
    width: usize,
    epoch: u64,
    start: u64,
    pts_ns: Option<u64>,
    shards: Vec<Vec<u8>>,
}

impl RsEncoder {
    /// One parity shard per `width` originals, rounded up.
    pub(crate) fn new(width: usize) -> Self {
        assert!(width > 0);
        Self {
            kind: MediaKind::Video,
            width,
            epoch: 0,
            start: 0,
            pts_ns: None,
            shards: Vec::new(),
        }
    }

    /// Audio blocks: 4 originals aligned like the XOR groups, 2 parity shards.
    pub(crate) fn audio() -> Self {
        Self {
            kind: MediaKind::Audio,
            ..Self::new(2)
        }
    }

    pub(crate) fn push(&mut self, mut frame: MediaFrame) -> Result<Vec<MediaFrame>> {
        ensure!(
            (1..=crate::fec::max_shard(self.kind)).contains(&frame.payload.len())
                && frame.frame_id < MAX_ID,
            "invalid Reed-Solomon source shard"
        );
        let mut output = Vec::new();
        if !self.shards.is_empty()
            && (self.epoch != frame.epoch
                || self.start + self.shards.len() as u64 != frame.frame_id)
        {
            output = self.flush()?;
        }
        if self.shards.is_empty() {
            self.start = frame.frame_id;
            self.epoch = frame.epoch;
        }
        let mut shard = Vec::with_capacity(STRIDE);
        shard.extend((frame.payload.len() as u16).to_be_bytes());
        shard.push(u8::from(frame.pts_ns.is_some()));
        shard.extend(frame.pts_ns.unwrap_or(0).to_be_bytes());
        shard.extend(&frame.payload);
        let id = frame.frame_id;
        frame.frame_id = mark(id, self.shards.len());
        self.pts_ns = frame.pts_ns;
        self.shards.push(shard);
        output.push(frame);
        if self.shards.len() == FEC_RS_MAX_SOURCE
            || (self.kind == MediaKind::Audio && (id + 1).is_multiple_of(AUDIO_GROUP))
        {
            output.extend(self.flush()?);
        }
        Ok(output)
    }

    /// Parity for the open block; the next original starts a new one.
    pub(crate) fn flush(&mut self) -> Result<Vec<MediaFrame>> {
        let sources = self.shards.len();
        if sources == 0 {
            return Ok(Vec::new());
        }
        let parity = sources.div_ceil(self.width);
        let size = (self.shards.iter().map(Vec::len).max().unwrap() + 1) & !1;
        let mut encoder = ReedSolomonEncoder::new(sources, parity, size)?;
        for mut shard in self.shards.drain(..) {
            shard.resize(size, 0);
            encoder.add_original_shard(shard)?;
        }
        let result = encoder.encode()?;
        let frames = result
            .recovery_iter()
            .enumerate()
            .map(|(index, shard)| {
                let mut payload = Vec::with_capacity(HEADER + size);
                payload.extend(MAGIC);
                let kind = if self.kind == MediaKind::Audio {
                    MediaKind::Audio as u8
                } else {
                    0
                };
                payload.extend([(sources - 1) as u8, (parity - 1) as u8, index as u8, kind]);
                payload.extend(self.start.to_be_bytes());
                payload.extend(shard);
                MediaFrame {
                    kind: MediaKind::Parity,
                    epoch: self.epoch,
                    pts_ns: self.pts_ns,
                    frame_id: parity_frame_id(self.kind, self.start, index),
                    payload,
                }
            })
            .collect();
        Ok(frames)
    }
}

struct Block {
    created: Instant,
    /// One zero-padded `STRIDE` slot per original index, in protected form.
    data: Vec<u8>,
    have: [u64; FEC_RS_MAX_SOURCE / 64],
    sources: usize,
    parity: Vec<(usize, Vec<u8>)>,
    /// Originals, parity shards and shard size, known once parity arrives.
    shape: Option<(usize, usize, usize)>,
    /// Complete or rebuilt: later parity for it is dropped until it expires.
    done: bool,
}

impl Block {
    fn has(&self, index: usize) -> bool {
        self.have[index / 64] >> (index % 64) & 1 == 1
    }
    fn bytes(&self) -> usize {
        self.data.len() + self.parity.iter().map(|(_, p)| p.len()).sum::<usize>()
    }
}

#[derive(Default)]
pub(crate) struct RsDecoder {
    blocks: FxHashMap<u64, Block>,
    oldest: Option<Instant>,
    bytes: usize,
    spare: Vec<u8>,
}

impl RsDecoder {
    pub(crate) fn pending(&self) -> usize {
        self.blocks.values().filter(|block| !block.done).count()
    }
    pub(crate) fn bytes(&self) -> usize {
        self.bytes
    }

    /// True while parity that has not arrived yet could still rebuild original `id`.
    pub(crate) fn can_repair(&self, id: u64) -> bool {
        let Some((start, block)) = self
            .blocks
            .iter()
            .filter(|(start, _)| (**start..**start + FEC_RS_MAX_SOURCE as u64).contains(&id))
            .max_by_key(|(start, _)| **start)
        else {
            return false;
        };
        let index = (id - start) as usize;
        !block.done
            && !block.has(index)
            && block.shape.is_none_or(|(sources, parity, _)| {
                index < sources && block.parity.len() < parity && sources - block.sources <= parity
            })
    }

    pub(crate) fn expire(
        &mut self,
        now: Instant,
        epoch: u64,
        observer: Option<&ReassemblyObserver>,
    ) {
        if self
            .oldest
            .is_none_or(|at| now.saturating_duration_since(at) < FEC_TTL)
        {
            return;
        }
        let mut oldest = None;
        let mut freed = 0;
        self.blocks.retain(|&start, block| {
            if now.saturating_duration_since(block.created) < FEC_TTL {
                oldest = Some(oldest.map_or(block.created, |at: Instant| at.min(block.created)));
                return true;
            }
            if !block.done {
                let reason = if block.shape.is_some() {
                    "parity_insufficient"
                } else {
                    "no_parity"
                };
                report(observer, epoch, start, block, reason, now);
            }
            freed += block.bytes();
            false
        });
        self.oldest = oldest;
        self.bytes -= freed;
    }

    fn block(
        &mut self,
        start: u64,
        now: Instant,
        epoch: u64,
        observer: Option<&ReassemblyObserver>,
    ) -> &mut Block {
        if !self.blocks.contains_key(&start) {
            while self.blocks.len() >= FEC_MAX_GROUPS {
                self.evict(now, epoch, observer);
            }
            self.oldest = Some(self.oldest.map_or(now, |at| at.min(now)));
            self.blocks.insert(
                start,
                Block {
                    created: now,
                    data: std::mem::take(&mut self.spare),
                    have: [0; FEC_RS_MAX_SOURCE / 64],
                    sources: 0,
                    parity: Vec::new(),
                    shape: None,
                    done: false,
                },
            );
        }
        self.blocks.get_mut(&start).unwrap()
    }

    fn evict(&mut self, now: Instant, epoch: u64, observer: Option<&ReassemblyObserver>) {
        let Some(start) = self
            .blocks
            .iter()
            .min_by_key(|(_, block)| block.created)
            .map(|(start, _)| *start)
        else {
            return;
        };
        let block = self.blocks.remove(&start).unwrap();
        if !block.done {
            report(observer, epoch, start, &block, "budget_eviction", now);
        }
        self.bytes -= block.bytes();
    }

    /// Cache an original that passed the replay check; returns the shards it completes.
    pub(crate) fn original(
        &mut self,
        frame: &MediaFrame,
        index: usize,
        now: Instant,
        observer: Option<&ReassemblyObserver>,
    ) -> Result<Vec<MediaFrame>> {
        let len = frame.payload.len();
        ensure!(
            (1..=crate::fec::max_shard(frame.kind)).contains(&len)
                && frame.frame_id >= index as u64,
            "invalid Reed-Solomon source shard"
        );
        let start = frame.frame_id - index as u64;
        let block = self.block(start, now, frame.epoch, observer);
        ensure!(
            block
                .shape
                .is_none_or(|(sources, _, size)| index < sources && META + len <= size),
            "original conflicts with Reed-Solomon parity"
        );
        if block.done || block.has(index) {
            return Ok(Vec::new());
        }
        let end = (index + 1) * STRIDE;
        let grown = end.saturating_sub(block.data.len());
        if grown > 0 {
            block.data.resize(end, 0);
        }
        let slot = &mut block.data[end - STRIDE..end];
        slot[..2].copy_from_slice(&(len as u16).to_be_bytes());
        slot[2] = u8::from(frame.pts_ns.is_some());
        slot[3..META].copy_from_slice(&frame.pts_ns.unwrap_or(0).to_be_bytes());
        slot[META..META + len].copy_from_slice(&frame.payload);
        block.have[index / 64] |= 1 << (index % 64);
        block.sources += 1;
        self.bytes += grown;
        self.complete(start, frame.kind, frame.epoch, now, observer)
    }

    /// Cache one parity frame; returns the shards it completes.
    pub(crate) fn parity(
        &mut self,
        frame: MediaFrame,
        now: Instant,
        observer: Option<&ReassemblyObserver>,
    ) -> Result<Vec<MediaFrame>> {
        let p = &frame.payload;
        ensure!(
            p.len() > HEADER + META && is_parity(p),
            "invalid Reed-Solomon parity header"
        );
        let kind = parity_kind(p)?;
        let (sources, parity, index) = (p[4] as usize + 1, p[5] as usize + 1, p[6] as usize);
        let start = u64::from_be_bytes(p[8..16].try_into().unwrap());
        let size = p.len() - HEADER;
        ensure!(
            parity <= sources
                && index < parity
                && size.is_multiple_of(2)
                && size <= STRIDE
                && start < MAX_ID
                && frame.frame_id == parity_frame_id(kind, start, index),
            "invalid Reed-Solomon parity shape"
        );
        let shape = (sources, parity, size);
        let block = self.block(start, now, frame.epoch, observer);
        if block.done {
            return Ok(Vec::new());
        }
        // Originals cached after the shape is known were checked against it on arrival.
        ensure!(
            match block.shape {
                Some(known) => known == shape,
                None =>
                    block.data.len() <= sources * STRIDE
                        && block.data.chunks(STRIDE).all(|slot| {
                            META + usize::from(u16::from_be_bytes([slot[0], slot[1]])) <= size
                        }),
            },
            "Reed-Solomon parity conflicts with its block"
        );
        block.shape = Some(shape);
        if block.parity.iter().any(|(known, _)| *known == index) {
            return Ok(Vec::new());
        }
        let len = frame.payload.len();
        block.parity.push((index, frame.payload));
        self.bytes += len;
        self.complete(start, kind, frame.epoch, now, observer)
    }

    fn complete(
        &mut self,
        start: u64,
        kind: MediaKind,
        epoch: u64,
        now: Instant,
        observer: Option<&ReassemblyObserver>,
    ) -> Result<Vec<MediaFrame>> {
        let mut rebuilt = Vec::new();
        let block = self.blocks.get_mut(&start).unwrap();
        if let Some((sources, parity, size)) = block.shape
            && block.sources + block.parity.len() >= sources
        {
            let result = if block.sources < sources {
                rebuild(
                    block,
                    (kind, start, epoch),
                    sources,
                    parity,
                    size,
                    &mut rebuilt,
                )
            } else {
                Ok(())
            };
            // Keep only the marker, so the rest of this block's parity is dropped on arrival.
            self.bytes -= block.bytes();
            block.done = true;
            block.parity = Vec::new();
            let mut data = std::mem::take(&mut block.data);
            if data.capacity() > self.spare.capacity() {
                data.clear();
                self.spare = data;
            }
            result?;
        }
        while self.bytes > FEC_MAX_BYTES {
            self.evict(now, epoch, observer);
        }
        Ok(rebuilt)
    }
}

/// The protected kind a parity frame names: video, or audio under `audio-fec-rs-v1`.
pub(crate) fn parity_kind(payload: &[u8]) -> Result<MediaKind> {
    match payload.get(7) {
        Some(0) => Ok(MediaKind::Video),
        Some(&kind) if kind == MediaKind::Audio as u8 => Ok(MediaKind::Audio),
        _ => anyhow::bail!("invalid Reed-Solomon parity kind"),
    }
}

fn rebuild(
    block: &Block,
    (kind, start, epoch): (MediaKind, u64, u64),
    sources: usize,
    parity: usize,
    size: usize,
    rebuilt: &mut Vec<MediaFrame>,
) -> Result<()> {
    let mut decoder = ReedSolomonDecoder::new(sources, parity, size)?;
    for (index, slot) in block.data.chunks(STRIDE).enumerate() {
        if block.has(index) {
            decoder.add_original_shard(index, &slot[..size])?;
        }
    }
    for (index, payload) in &block.parity {
        decoder.add_recovery_shard(*index, &payload[HEADER..])?;
    }
    let result = decoder.decode()?;
    for (index, shard) in result.restored_original_iter() {
        let len = usize::from(u16::from_be_bytes([shard[0], shard[1]]));
        let pts = u64::from_be_bytes(shard[3..META].try_into().unwrap());
        ensure!(
            (1..=size - META).contains(&len)
                && shard[2] <= 1
                && pts <= MAX_PTS_NS
                && (shard[2] == 1 || pts == 0),
            "invalid rebuilt Reed-Solomon shard"
        );
        rebuilt.push(MediaFrame {
            kind,
            epoch,
            pts_ns: (shard[2] == 1).then_some(pts),
            frame_id: start + index as u64,
            payload: shard[META..META + len].to_vec(),
        });
    }
    rebuilt.sort_unstable_by_key(|frame| frame.frame_id);
    Ok(())
}

fn report(
    observer: Option<&ReassemblyObserver>,
    epoch: u64,
    start: u64,
    block: &Block,
    reason: &'static str,
    now: Instant,
) {
    if let Some(observer) = observer {
        observer(ReassemblyEvent {
            stage: "fec_cache",
            reason,
            epoch,
            frame_id: start,
            pts_ns: None,
            received: block.sources + block.parity.len(),
            expected: block.shape.map_or(block.sources, |(sources, _, _)| sources),
            age_ns: age_ns(now, block.created),
        });
    }
}
