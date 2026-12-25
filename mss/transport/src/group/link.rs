//! Sync and authorization at the start of a connection. The caller opens a stream and sends
//! `group.hello` (its group id and entry digest). When both are in the same group and the
//! digests differ, the host sends `group.hashes` (empty to a caller that is not a member
//! yet), the caller answers with its own `group.hashes` and the `group.entries` the host
//! lacks, and the host merges them. Only then does the host decide: a current member (or
//! this device itself) gets the entries it lacks and `{"ok":true}`; a removed one
//! `{"ok":false,"reason":"removed","entry":..}`; anyone else
//! `{"ok":false,"reason":"not-member"}`. A stranger never sees a hash or an entry.
use super::codes;
use super::owner::{Changed, GroupOwner, lock};
use super::{DeviceId, Entry, EntryHash, GroupId, MAX_HELD, Payload};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::sync::Mutex;
use std::time::Duration;

/// One frame of hashes or entries; 4096 entries fit with room to spare.
const MAX_FRAME: usize = 8 << 20;
const TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum Message {
    #[serde(rename = "group.hello")]
    Hello {
        group: Option<GroupId>,
        digest: String,
    },
    #[serde(rename = "group.hashes")]
    Hashes { hashes: Vec<EntryHash> },
    #[serde(rename = "group.entries")]
    Entries { entries: Vec<Entry> },
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Verdict {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry: Option<Entry>,
    /// With `removed`: every entry in the removal's past, so a device behind can count it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub past: Vec<Entry>,
}

async fn read<T: serde::de::DeserializeOwned>(recv: &mut quinn::RecvStream) -> Result<T> {
    crate::read_bounded(recv, MAX_FRAME)
        .await?
        .context("group sync ended early")
}

async fn write<T: Serialize>(send: &mut quinn::SendStream, value: &T) -> Result<()> {
    crate::write_bounded(send, value, MAX_FRAME).await
}

fn refusal(reason: &str, entry: Option<Entry>) -> Verdict {
    Verdict {
        ok: false,
        reason: Some(reason.into()),
        entry,
        past: Vec::new(),
    }
}

/// `removed` with the signed removal of `peer` and its past, or `None` when neither the
/// group nor one that ended here removed it.
pub fn removed(group: &GroupOwner, peer: &DeviceId) -> Option<Verdict> {
    let removal = group
        .removal_of(peer)
        .map(|entry| (group.past_of(&entry), entry))
        .or_else(|| group.ended_removal_of(peer));
    removal.map(|(past, entry)| Verdict {
        past,
        ..refusal(codes::REMOVED, Some(entry))
    })
}

/// A device that left takes any answer as its acknowledgement and sends its `leave` no more, so
/// it gets none while this group is not on disk. A device that was removed still hears of it.
fn unsaved_leave(group: &Mutex<GroupOwner>, verdict: &Verdict) -> Result<()> {
    let removal = verdict
        .entry
        .as_ref()
        .is_some_and(|e| matches!(e.body.payload, Payload::Remove));
    ensure!(removal || lock(group).settle(), "the group is not saved");
    Ok(())
}

/// The host's side after the caller's `group.hello` (already read). Writes the verdict and
/// returns the caller's device id when it is authorized. `changed` holds what a merge changed,
/// also when the exchange fails after it: a later sync does not report it again.
pub async fn answer(
    group: &Mutex<GroupOwner>,
    connection: &quinn::Connection,
    hello: Message,
    send: &mut quinn::SendStream,
    recv: &mut quinn::RecvStream,
    changed: &mut Changed,
) -> Result<Option<DeviceId>> {
    tokio::time::timeout(
        TIMEOUT,
        answer_within(group, connection, hello, send, recv, changed),
    )
    .await?
}

async fn answer_within(
    group: &Mutex<GroupOwner>,
    connection: &quinn::Connection,
    hello: Message,
    send: &mut quinn::SendStream,
    recv: &mut quinn::RecvStream,
    changed: &mut Changed,
) -> Result<Option<DeviceId>> {
    let Message::Hello {
        group: theirs,
        digest,
    } = hello
    else {
        bail!("expected group.hello");
    };
    let Some(peer) = crate::peer_device_id(connection) else {
        write(send, &refusal(codes::NOT_MEMBER, None)).await?;
        let _ = send.finish();
        return Ok(None);
    };
    let (exchange, known_removal) = {
        let mut g = lock(group);
        g.settle();
        let removal = g
            .state()
            .removed
            .contains(&peer)
            .then(|| removed(&g, &peer))
            .flatten();
        let same = g.group_id().is_some() && theirs.as_ref() == g.group_id();
        // A caller that is not a member yet may only send entries: it learns no hashes.
        let hashes = || {
            if g.is_authorized(&peer) {
                g.hashes()
            } else {
                Vec::new()
            }
        };
        ((same && digest != g.digest()).then(hashes), removal)
    };
    // A device this host already knows is removed pushes nothing more.
    if let Some(verdict) = known_removal {
        unsaved_leave(group, &verdict)?;
        write(send, &verdict).await?;
        let _ = send.finish();
        return Ok(None);
    }
    let mut theirs = None;
    let mut sent = Vec::new();
    if let Some(hashes) = exchange {
        write(send, &Message::Hashes { hashes }).await?;
        let Message::Hashes { hashes } = read(recv).await? else {
            bail!("expected group.hashes");
        };
        let Message::Entries { entries } = read(recv).await? else {
            bail!("expected group.entries");
        };
        ensure!(
            hashes.len() <= MAX_HELD && entries.len() <= MAX_HELD,
            "too many group entries"
        );
        sent = entries.clone();
        *changed = lock(group).accept(entries)?;
        theirs = Some(hashes);
    }
    let (verdict, lacking, device_id) = {
        let g = lock(group);
        if g.is_authorized(&peer) {
            let lacking = theirs.map(|hashes| g.missing(&hashes));
            let verdict = Verdict {
                ok: true,
                reason: None,
                entry: None,
                past: Vec::new(),
            };
            (verdict, lacking, Some(peer.clone()))
        } else {
            // A caller that is not a member (a device that left, delivering its `leave`)
            // learns which of the entries it sent this host now holds: its acknowledgement.
            // A leave that ended the group is held by nobody, so it is acknowledged whole.
            let held: Vec<Entry> = sent
                .into_iter()
                .filter(|e| changed.ended || g.holds(&e.hash()))
                .collect();
            let lacking = (!held.is_empty()).then_some(held);
            let verdict = removed(&g, &peer).unwrap_or_else(|| refusal(codes::NOT_MEMBER, None));
            (verdict, lacking, None)
        }
    };
    if device_id.is_none() {
        unsaved_leave(group, &verdict)?;
    }
    if let Some(entries) = lacking {
        write(send, &Message::Entries { entries }).await?;
    }
    write(send, &verdict).await?;
    let _ = send.finish();
    if device_id.is_none() {
        super::log::line(&format!(
            "refused {}: {}",
            super::log::account(&peer),
            verdict.reason.as_deref().unwrap_or_default()
        ));
    }
    Ok(device_id)
}

/// The caller's side on a new connection to a member: sync, then the host's verdict. A
/// `removed` verdict's entry is merged too, so this device's own removal counts only when
/// its signature and author check out. `changed` as in [`answer`].
pub async fn hello(
    group: &Mutex<GroupOwner>,
    connection: &quinn::Connection,
    changed: &mut Changed,
) -> Result<Verdict> {
    tokio::time::timeout(TIMEOUT, hello_within(group, connection, changed)).await?
}

async fn hello_within(
    group: &Mutex<GroupOwner>,
    connection: &quinn::Connection,
    changed: &mut Changed,
) -> Result<Verdict> {
    let (mut send, mut recv) = connection.open_bi().await?;
    let hello = {
        let g = lock(group);
        Message::Hello {
            group: g.group_id().cloned(),
            digest: g.digest(),
        }
    };
    write(&mut send, &hello).await?;
    let mut frame: serde_json::Value = read(&mut recv).await?;
    if frame["type"] == "group.hashes" {
        let Message::Hashes { hashes } = serde_json::from_value(frame)? else {
            bail!("expected group.hashes");
        };
        ensure!(hashes.len() <= MAX_HELD, "too many group entries");
        let (mine, lacking) = {
            let g = lock(group);
            (g.hashes(), g.missing(&hashes))
        };
        write(&mut send, &Message::Hashes { hashes: mine }).await?;
        write(&mut send, &Message::Entries { entries: lacking }).await?;
        frame = read(&mut recv).await?;
        if frame["type"] == "group.entries" {
            let Message::Entries { entries } = serde_json::from_value(frame)? else {
                bail!("expected group.entries");
            };
            ensure!(entries.len() <= MAX_HELD, "too many group entries");
            *changed = lock(group).accept(entries)?;
            frame = read(&mut recv).await?;
        }
    }
    let _ = send.finish();
    let verdict: Verdict = serde_json::from_value(frame)?;
    if verdict.reason.as_deref() == Some(codes::REMOVED)
        && let Some(entry) = verdict.entry.clone()
    {
        let mut entries = verdict.past.clone();
        entries.push(entry);
        let more = lock(group).accept(entries)?;
        changed.me_removed = changed.me_removed.take().or(more.me_removed);
        changed.ended |= more.ended;
        changed.removed_now.extend(more.removed_now);
        changed.members |= more.members;
    }
    Ok(verdict)
}

/// The side of a client of this host (`myclient`, the daemon's own asks) on a new connection to
/// a member: `group.hello` with no group, so nothing syncs (the worker is the only writer of
/// `group.json`), then the member's verdict.
pub async fn greet(connection: &quinn::Connection) -> Result<Verdict> {
    tokio::time::timeout(TIMEOUT, async {
        let (mut send, mut recv) = connection.open_bi().await?;
        let hello = Message::Hello {
            group: None,
            digest: String::new(),
        };
        write(&mut send, &hello).await?;
        let _ = send.finish();
        read(&mut recv).await
    })
    .await?
}
