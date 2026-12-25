//! One kept connection per device of the group, for reads (covers, pages, the jobs poll).
//! Changes and session actions connect on their own. This host is asked `group.peer` before
//! every read, so a kept link never outlives membership. A link that leaves the map closes.
use super::*;
use mss_transport::{bytes::Bytes, quinn};
use std::{collections::BTreeMap, time::Instant};

/// Feature requests at once on one link. The host refuses a fifth with 429 and frees a slot
/// slightly after its reply is read, so one stays spare.
const PER_LINK: usize = 3;
/// An unused link closes after this.
const IDLE: Duration = Duration::from_secs(10);
/// This host is told this often that the device on a link in use answers (online is 90 s).
const TOLD: Duration = Duration::from_secs(30);
/// A link its device answered on within this is used as it is; an older one is probed first.
const FRESH: Duration = Duration::from_secs(2);
const PROBE: Duration = Duration::from_secs(1);

struct Link {
    /// Kept alive with `connection`.
    _endpoint: quinn::Endpoint,
    connection: quinn::Connection,
    /// This device's addresses when it connected.
    here: Vec<std::net::IpAddr>,
    slots: tokio::sync::Semaphore,
    /// When the device last answered.
    heard: Mutex<Instant>,
    /// When this host was last told so.
    told: Mutex<Option<Instant>>,
}
impl Link {
    fn answered(&self, device: &str) {
        *self.heard() = Instant::now();
        let mut told = self.told.lock().unwrap_or_else(|e| e.into_inner());
        if told.is_none_or(|at| at.elapsed() >= TOLD) {
            *told = Some(Instant::now());
            group::answered(device);
        }
    }
    fn heard(&self) -> std::sync::MutexGuard<'_, Instant> {
        self.heard.lock().unwrap_or_else(|e| e.into_inner())
    }
    /// Whether the device is still there. A device that slept or moved leaves a link that looks
    /// open for up to 10 s, so a quiet link is sent one byte the host ignores: its QUIC stack
    /// acknowledges it at once, even while the host itself is busy.
    async fn alive(&self) -> bool {
        if self.connection.close_reason().is_some() {
            return false;
        }
        if self.heard().elapsed() < FRESH {
            return true;
        }
        let received = || self.connection.stats().udp_rx.datagrams;
        let before = received();
        let byte = Bytes::from_static(&[0]);
        if self.connection.send_datagram(byte).is_err() {
            return false;
        }
        let answered = tokio::time::timeout(PROBE, async {
            while received() == before {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        });
        if answered.await.is_err() || self.connection.close_reason().is_some() {
            return false;
        }
        *self.heard() = Instant::now();
        true
    }
}
/// A dropped link closes once the last request on it ends.
impl Drop for Link {
    fn drop(&mut self) {
        self.connection.close(0u32.into(), b"done");
    }
}

/// One connect to a device, shared by every request that waits for it, then its link.
type Attempt = tokio::sync::OnceCell<Result<Arc<Link>>>;
struct Links {
    kept: BTreeMap<String, Arc<Attempt>>,
    sweeper: Option<tokio::task::JoinHandle<()>>,
}
static LINKS: Mutex<Links> = Mutex::new(Links {
    kept: BTreeMap::new(),
    sweeper: None,
});
fn links() -> std::sync::MutexGuard<'static, Links> {
    LINKS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Close the links of the devices `gone` names, reads on them included. A connect still going
/// on is let go: `open` does not use a link that is no longer in the map.
pub(super) fn close(gone: impl Fn(&str) -> bool) {
    links()
        .kept
        .retain(|device, attempt| !(gone(device) && end(attempt)));
}
fn end(attempt: &Attempt) -> bool {
    if let Some(Ok(link)) = attempt.get() {
        link.connection.close(0u32.into(), b"done");
    }
    true
}
fn drop_one(device: &str, attempt: &Arc<Attempt>) {
    links()
        .kept
        .retain(|id, kept| !(id == device && Arc::ptr_eq(kept, attempt) && end(kept)));
}

/// `group.peer` for `device`; its link closes when it is no longer a member.
async fn peer(device: &str) -> Result<group::Peer> {
    let peer = group::peer(device).await;
    if let Err(error) = &peer
        && error.to_string() == mygs_store_contract::codes::NOT_MEMBER
    {
        close(|id| id == device);
    }
    peer
}

/// One task drops the links nobody uses and those of devices removed on another device, which
/// nothing else tells the app of, and ends with the last one.
fn sweep() {
    let mut held = links();
    if held.sweeper.as_ref().is_some_and(|t| !t.is_finished()) {
        return;
    }
    held.sweeper = Some(tokio::spawn(async {
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let devices: Vec<String> = links().kept.keys().cloned().collect();
            for device in devices {
                let _ = peer(&device).await;
            }
            let mut held = links();
            held.kept.retain(|_, attempt| {
                let unused = Arc::strong_count(attempt) == 1;
                match attempt.get() {
                    Some(Ok(link)) => {
                        link.connection.close_reason().is_none()
                            && (!unused
                                || Arc::strong_count(link) > 1
                                || link.heard().elapsed() < IDLE)
                    }
                    _ => !unused,
                }
            });
            if held.kept.is_empty() {
                held.sweeper = None;
                return;
            }
        }
    }));
}

/// Whether `link` may carry the next read: this device has not moved, the device is there, and
/// this host still names it a member with the certificate the link was pinned to. That is asked
/// last, so no read starts once this host has heard of a removal.
async fn usable(device: &str, link: &Link) -> Result<bool> {
    if link.here != local_addresses() || !link.alive().await {
        return Ok(false);
    }
    let peer = peer(device).await?;
    Ok(mss_transport::peer_certificate(&link.connection).as_ref() == Some(&peer.certificate))
}

async fn connect(device: &str) -> Result<Arc<Link>> {
    let here = local_addresses();
    let (endpoint, connection) = connection(device).await?;
    Ok(Arc::new(Link {
        _endpoint: endpoint,
        connection,
        here,
        slots: tokio::sync::Semaphore::new(PER_LINK),
        heard: Mutex::new(Instant::now()),
        told: Mutex::new(None),
    }))
}

fn keeps(device: &str, attempt: &Arc<Attempt>) -> bool {
    links()
        .kept
        .get(device)
        .is_some_and(|kept| Arc::ptr_eq(kept, attempt))
}

/// The link to `device`, connected now if there is none.
async fn open(device: &str) -> Result<Arc<Link>> {
    loop {
        let attempt = links().kept.entry(device.to_owned()).or_default().clone();
        if let Some(Ok(link)) = attempt.get() {
            if usable(device, link).await? {
                return Ok(link.clone());
            }
            drop_one(device, &attempt);
            continue;
        }
        let mut mine = false;
        let connected = attempt
            .get_or_init(|| {
                mine = true;
                connect(device)
            })
            .await;
        match connected {
            // The device was removed, or this one left, while it connected.
            Ok(link) if !keeps(device, &attempt) => {
                link.connection.close(0u32.into(), b"done");
            }
            Ok(link) if mine => {
                sweep();
                // It may have been removed while it connected.
                peer(device).await?;
                return Ok(link.clone());
            }
            // Another request made it: this one still asks its own host about the device.
            Ok(_) => {}
            Err(error) => {
                drop_one(device, &attempt);
                return Err(match error.downcast_ref::<TypedError>() {
                    Some(typed) => typed.clone().into(),
                    None => anyhow::anyhow!("{error:#}"),
                });
            }
        }
    }
}

/// `exchange` (one read) on the link to `device`. The caller sets the time limit. A read whose
/// link was lost, also to another read that replaced it, is sent once more on a new one.
pub(super) async fn read<T, F: Future<Output = Result<T>>>(
    device: &str,
    exchange: impl Fn(quinn::Connection) -> F,
) -> Result<T> {
    let mut retry = true;
    loop {
        let link = open(device).await?;
        let Ok(_slot) = link.slots.try_acquire() else {
            // After the wait this host is asked about the device again.
            drop(link.slots.acquire().await?);
            continue;
        };
        let reply = exchange(link.connection.clone()).await;
        if reply.is_ok() {
            link.answered(device);
        } else if retry && link.connection.close_reason().is_some() {
            retry = false;
            continue;
        }
        return reply;
    }
}
