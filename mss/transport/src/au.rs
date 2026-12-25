//! Whole AnnexB access-unit sharding before FEC; reassemble after epoch/FEC checks.
use crate::fec::Replay;
use crate::media::{Fragments, age_ns};
use crate::{MAX_FRAME, MAX_PTS_NS, MediaFrame, MediaKind, ReassemblyEvent, ReassemblyObserver};
use anyhow::{Result, ensure};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};
pub const AU_HEADER: usize = 20;
pub const AU_SHARD_BYTES: usize = 940;
/// The largest AU shard a receiver takes: the one sized for [`crate::LARGE_PACKET`].
pub const AU_MAX_SHARD_BYTES: usize = au_shard_bytes(crate::LARGE_PACKET);
const MIN_DATA: usize = au_shard_bytes(crate::MIN_PACKET) - AU_HEADER;

/// The AU shard size for UDP datagrams of `packet` bytes: the standard 940 keeps the same
/// headroom for parity and headers at every size.
pub const fn au_shard_bytes(packet: usize) -> usize {
    AU_SHARD_BYTES + packet - crate::STANDARD_PACKET
}
const MAX_BYTES: usize = 8 * 1024 * 1024;
const TTL: Duration = Duration::from_millis(250);
#[derive(Default)]
pub struct AccessUnitEncoder {
    next_au: u64,
    next_shard: u64,
    adaptive_fec: bool,
}
impl AccessUnitEncoder {
    pub fn with_adaptive_fec() -> Self {
        Self {
            adaptive_fec: true,
            ..Self::default()
        }
    }

    pub fn next_access_unit_id(&self) -> u64 {
        self.next_au
    }
    pub fn encode(&mut self, epoch: u64, pts_ns: u64, payload: &[u8]) -> Result<Vec<MediaFrame>> {
        self.encode_sized(epoch, pts_ns, payload, AU_SHARD_BYTES)
    }

    /// Shards of `shard_bytes` (header included), for a session with another datagram size.
    pub fn encode_sized(
        &mut self,
        epoch: u64,
        pts_ns: u64,
        payload: &[u8],
        shard_bytes: usize,
    ) -> Result<Vec<MediaFrame>> {
        ensure!(
            !payload.is_empty() && payload.len() <= MAX_FRAME && pts_ns <= MAX_PTS_NS,
            "invalid access unit"
        );
        ensure!(
            (MIN_DATA + AU_HEADER..=AU_MAX_SHARD_BYTES).contains(&shard_bytes),
            "invalid AU shard size"
        );
        let data = shard_bytes - AU_HEADER;
        let count = payload.len().div_ceil(data);
        let alignment = if self.adaptive_fec { 8 } else { 4 };
        let next = self
            .next_shard
            .checked_add(count as u64)
            .and_then(|v| v.checked_add(alignment - 1))
            .map(|v| v / alignment * alignment)
            .ok_or_else(|| anyhow::anyhow!("AU shard sequence exhausted"))?;
        let next_au = self
            .next_au
            .checked_add(1)
            .ok_or_else(|| anyhow::anyhow!("AU sequence exhausted"))?;
        let mut frames = Vec::with_capacity(count);
        for (index, chunk) in payload.chunks(data).enumerate() {
            let mut bytes = Vec::with_capacity(AU_HEADER + chunk.len());
            bytes.extend(b"AAU1");
            bytes.extend(self.next_au.to_be_bytes());
            bytes.extend((index as u16).to_be_bytes());
            bytes.extend((count as u16).to_be_bytes());
            bytes.extend((payload.len() as u32).to_be_bytes());
            bytes.extend(chunk);
            frames.push(MediaFrame {
                kind: MediaKind::Video,
                epoch,
                pts_ns: Some(pts_ns),
                frame_id: self.next_shard + index as u64,
                payload: bytes,
            })
        }
        self.next_shard = next;
        self.next_au = next_au;
        Ok(frames)
    }
}
struct Pending {
    created: Instant,
    total: usize,
    pts: u64,
    parts: Fragments,
    /// Payload bytes per shard; the sender's datagram size sets it.
    data: usize,
    reserved: usize,
    repaired: bool,
    /// Wire shard id of part 0, to ask the FEC decoder about missing parts.
    first_shard: u64,
}
#[derive(Default)]
pub struct AccessUnitReassembler {
    epoch: Option<u64>,
    observer: Option<ReassemblyObserver>,
    pending: HashMap<u64, Pending>,
    reserved: usize,
    replay: Replay,
    /// When a unit within the replay window of its highest id last arrived.
    near_at: Option<Instant>,
    repaired_frames: u64,
}
impl AccessUnitReassembler {
    pub fn observe(&mut self, observer: ReassemblyObserver) {
        self.observer = Some(observer);
    }
    fn report(&self, id: u64, p: &Pending, reason: &'static str, now: Instant) {
        if let Some(observer) = &self.observer {
            observer(ReassemblyEvent {
                stage: "access_unit",
                reason,
                epoch: self.epoch.unwrap_or(0),
                frame_id: id,
                pts_ns: Some(p.pts),
                received: p.parts.received,
                expected: p.parts.len(),
                age_ns: age_ns(now, p.created),
            });
        }
    }

    /// True while parity that has not arrived yet could still complete access unit `id`:
    /// some of it arrived and every FEC group misses at most one shard and its parity.
    pub fn fec_can_complete(&self, id: u64, fec: &crate::FecDecoder) -> bool {
        let Some(unit) = self.pending.get(&id) else {
            return false;
        };
        let mut last_group = None;
        unit.parts.missing().all(|index| {
            let shard = unit.first_shard + index as u64;
            if fec.rs_can_repair(shard) {
                return true;
            }
            let group = fec.awaiting_parity(MediaKind::Video, shard);
            // Missing parts come in order, so two in one group are adjacent.
            group.is_some() && std::mem::replace(&mut last_group, group) != group
        })
    }

    pub fn pending_bytes(&self) -> usize {
        self.reserved
    }
    pub fn pending_units(&self) -> usize {
        self.pending.len()
    }
    fn remove(&mut self, id: u64) {
        if let Some(old) = self.pending.remove(&id) {
            self.reserved -= old.reserved;
        }
        self.replay.insert(id)
    }
    pub fn expire(&mut self, now: Instant) {
        let old = self
            .pending
            .iter()
            .filter_map(|(&id, p)| (now.saturating_duration_since(p.created) >= TTL).then_some(id))
            .collect::<Vec<_>>();
        for id in old {
            if let Some(p) = self.pending.get(&id) {
                self.report(id, p, "expiry", now);
            }
            self.remove(id)
        }
    }
    pub fn push(&mut self, frame: MediaFrame, now: Instant) -> Result<Option<MediaFrame>> {
        self.push_with_repair(frame, now, false)
    }

    pub fn repaired_frames(&self) -> u64 {
        self.repaired_frames
    }

    pub fn push_with_repair(
        &mut self,
        frame: MediaFrame,
        now: Instant,
        repaired: bool,
    ) -> Result<Option<MediaFrame>> {
        self.push_shard(&frame, now, repaired)
    }

    /// The receive loop can reuse the input shard allocation after copying its bytes.
    pub fn push_shard(
        &mut self,
        frame: &MediaFrame,
        now: Instant,
        repaired: bool,
    ) -> Result<Option<MediaFrame>> {
        self.expire(now);
        ensure!(frame.kind == MediaKind::Video, "AU kind must be video");
        let pts = frame
            .pts_ns
            .ok_or_else(|| anyhow::anyhow!("AU source timestamp missing"))?;
        ensure!(pts <= MAX_PTS_NS, "invalid AU timestamp");
        ensure!(
            self.epoch.is_none_or(|e| e == frame.epoch),
            "AU epoch mismatch; reset on attach"
        );
        let p = &frame.payload;
        ensure!(
            p.len() > AU_HEADER && p.len() <= AU_MAX_SHARD_BYTES && &p[..4] == b"AAU1",
            "invalid AU shard header"
        );
        let id = u64::from_be_bytes(p[4..12].try_into().unwrap());
        let index = u16::from_be_bytes(p[12..14].try_into().unwrap()) as usize;
        let count = u16::from_be_bytes(p[14..16].try_into().unwrap()) as usize;
        let total = u32::from_be_bytes(p[16..20].try_into().unwrap()) as usize;
        ensure!(
            total > 0 && total <= MAX_FRAME && index < count,
            "invalid AU shard bounds"
        );
        // Every shard but the last is full, so any one shard gives the sender's shard size.
        let len = p.len() - AU_HEADER;
        let data = if index + 1 < count || count == 1 {
            len
        } else {
            let rest = total.saturating_sub(len);
            ensure!(rest.is_multiple_of(count - 1), "invalid AU shard bounds");
            rest / (count - 1)
        };
        ensure!(
            (count == 1 || data >= MIN_DATA)
                && data <= AU_MAX_SHARD_BYTES - AU_HEADER
                && count == total.div_ceil(data),
            "invalid AU shard bounds"
        );
        let expected = data.min(total - index * data);
        ensure!(len == expected, "invalid AU shard length");
        self.epoch = Some(frame.epoch);
        let far = self
            .replay
            .highest
            .is_some_and(|high| id > high.saturating_add(1024));
        let refused = if self.replay.contains(id) {
            Some("replay_or_expired")
        } else if far
            && self
                .near_at
                .is_some_and(|at| now.saturating_duration_since(at) < TTL)
        {
            // A distant id while near units still arrive is stray or spoofed: remembering it
            // would refuse every real unit as expired. After a real outage nothing near arrives.
            Some("too_far_ahead")
        } else {
            None
        };
        if !far && refused.is_none() {
            self.near_at = Some(now);
        }
        if let Some(reason) = refused {
            if let Some(observer) = &self.observer {
                observer(ReassemblyEvent {
                    stage: "access_unit",
                    reason,
                    epoch: frame.epoch,
                    frame_id: id,
                    pts_ns: Some(pts),
                    received: 0,
                    expected: count,
                    age_ns: 0,
                });
            }
            return Ok(None);
        }
        if let Some(old) = self.pending.get(&id) {
            ensure!(
                old.total == total
                    && old.parts.len() == count
                    && old.data == data
                    && old.pts == pts,
                "conflicting AU metadata"
            )
        } else {
            // Keep the same admission limit as the previous per-shard storage.
            let reservation = total + count * std::mem::size_of::<Option<Vec<u8>>>();
            while self.pending.len() >= 8 || self.reserved + reservation > MAX_BYTES {
                let old = *self
                    .pending
                    .iter()
                    .min_by_key(|(_, p)| p.created)
                    .ok_or_else(|| anyhow::anyhow!("AU exceeds memory budget"))?
                    .0;
                if let Some(p) = self.pending.get(&old) {
                    self.report(old, p, "budget_eviction", now);
                }
                self.remove(old)
            }
            self.pending.insert(
                id,
                Pending {
                    created: now,
                    total,
                    pts,
                    parts: Fragments::new(count, total),
                    data,
                    reserved: reservation,
                    repaired: false,
                    first_shard: frame.frame_id.saturating_sub(index as u64),
                },
            );
            self.reserved += reservation;
        }
        let entry = self.pending.get_mut(&id).unwrap();
        if !entry
            .parts
            .insert(index, index * data, &p[AU_HEADER..])
            .map_err(|()| anyhow::anyhow!("conflicting AU duplicate"))?
        {
            return Ok(None);
        }
        entry.repaired |= repaired;
        if entry.parts.received != count {
            return Ok(None);
        }
        let complete = self.pending.remove(&id).unwrap();
        self.report(id, &complete, "complete", now);
        self.repaired_frames += u64::from(complete.repaired);
        self.reserved -= complete.reserved;
        self.replay.insert(id);
        Ok(Some(MediaFrame {
            kind: MediaKind::Video,
            epoch: frame.epoch,
            pts_ns: Some(pts),
            frame_id: id,
            payload: complete.parts.payload,
        }))
    }
}
