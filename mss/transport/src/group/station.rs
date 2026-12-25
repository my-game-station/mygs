//! The network side of the group for the worker, which owns `group.json` (the daemon only
//! reads it): join requests and invites on unpinned connections, offers between members,
//! decisions, leave, remove, rename and member sync. Every change bumps `subscribe`; the
//! worker then applies `take_changes` (connections of removed devices close) and
//! `take_rekeyed` (the listener serves the new key), and posts the incoming requests.
//!
//! Asking (on the asking device's connection, one stream): `GroupAsk` -> `{"request",
//! "commitment","group","expires_in"}` (or `granted` at once for a current member, or
//! `refused`); `GroupNonce` -> `{"reveal"}`; then `{"granted":{"group","entries"}}` or
//! `{"refused":..}`. Inviting is the same order the other way round: the invited device
//! commits and picks, then answers `{"accept":{"name","kind"}}` and gets `granted`.
use super::digits::{self, Nonce, check_reveal};
use super::gate::REQUEST_TTL;
use super::joins::{
    DEFAULT_GROUP_NAME, Decision, Joins, Outcome, Pick, Refusal, clean_name, request_id,
};
use super::link::{self, Message};
use super::log;
use super::outbox::{KEEP_MS, Outbox, Target as OutboxTarget};
use super::owner::{Changed, GroupOwner, lock};
use super::{
    DeviceCard, DeviceId, DeviceKind, Entry, GroupId, GroupInfo, GroupState, MAX_MEMBERS, MAX_NAME,
    Payload, device_id_of, valid_name,
};
use crate::cursor::hex;
use crate::reach;
use anyhow::{Context, Result, bail, ensure};
use mygs_discovery::Nearby;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use std::time::Instant;
use tokio::sync::{oneshot, watch};

/// A grant carries every entry; 4096 entries fit with room to spare.
const MAX_FRAME: usize = 8 << 20;
mod membership;
pub use membership::CARD_PORTS;
mod now_playing;
mod outgoing;

const STEP: Duration = Duration::from_secs(10);
/// How long the asked device waits for members to say whether they show a request.
const OFFER_WAIT: Duration = Duration::from_secs(5);
const REACH: Duration = Duration::from_secs(3);
/// A member that answered this recently counts as online.
const ONLINE: Duration = Duration::from_secs(90);

/// Which device an ask must reach: one alone device, or any member of one group.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Device(DeviceId),
    Group(GroupId),
}

struct Outgoing {
    request: String,
    digits: Option<u8>,
    to: String,
    expires_at: Instant,
    refused: Option<Refusal>,
    cancel: Option<oneshot::Sender<()>>,
}

pub struct Station {
    pub group: Arc<Mutex<GroupOwner>>,
    joins: Mutex<Joins>,
    playing: AtomicBool,
    name: Mutex<String>,
    /// What this device is: a computer on desktops, a phone or TV on Android.
    kind: DeviceKind,
    outgoing: Mutex<Option<Outgoing>>,
    nearby: Mutex<Vec<Nearby>>,
    seen: Mutex<HashMap<DeviceId, Instant>>,
    changes: Mutex<Vec<Changed>>,
    rekeyed: AtomicBool,
    notify: watch::Sender<u64>,
    /// Search the LAN (mDNS) for members; off on loopback.
    lan: bool,
    /// A leave delivery loop runs (`keep_delivering`).
    delivering: AtomicBool,
    /// Wakes that loop when another leave is saved.
    leave_saved: tokio::sync::Notify,
    leave_retry: Mutex<Duration>,
    /// What this host and the other members play now.
    now_playing: Mutex<now_playing::Records>,
    now_playing_notify: watch::Sender<u64>,
    /// This station, for the catch-up a member coming online gets.
    me: std::sync::Weak<Station>,
    /// `GroupCard` answers per source address.
    cards: Mutex<mygs_discovery::find::SourceBuckets>,
}

fn guard<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

pub(super) fn unhex32(text: &str) -> Option<[u8; 32]> {
    if text.len() != 64 {
        return None;
    }
    crate::cursor::unhex(text).ok()?.try_into().ok()
}

/// The join steps on the wire, inside the request envelope `{"version":1,"action":..}`: the
/// same frames the host's `Action` enum parses.
// A frame is parsed once and handled at once; boxing the large entry buys nothing.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    GroupAsk {
        name: String,
        kind: DeviceKind,
    },
    GroupNonce {
        request: String,
        /// 32 bytes, lowercase hex.
        nonce: String,
    },
    GroupInvite {
        group: GroupInfo,
        from: String,
        kind: DeviceKind,
    },
    GroupOffer {
        request: String,
        requester: DeviceCard,
        right: u8,
    },
    GroupSettled {
        request: String,
    },
    GroupDecided {
        request: String,
        pick: Option<u8>,
        #[serde(default)]
        entry: Option<Entry>,
        #[serde(default)]
        past: Vec<Entry>,
    },
    /// Member to member, unsigned: what the sender plays now. Reply `{"ok":bool}`.
    NowPlaying {
        record: super::now_playing::NowPlaying,
    },
    /// Anyone, unauthenticated: what this device's mDNS record shows (`Station::card`).
    GroupCard {},
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Request {
    pub version: u32,
    pub action: Action,
}

pub fn request(action: Action) -> Request {
    Request { version: 1, action }
}

async fn write<T: serde::Serialize>(send: &mut quinn::SendStream, value: &T) -> Result<()> {
    tokio::time::timeout(STEP, crate::write_bounded(send, value, MAX_FRAME)).await?
}

async fn read<T: serde::de::DeserializeOwned>(recv: &mut quinn::RecvStream) -> Result<T> {
    tokio::time::timeout(STEP, crate::read_bounded(recv, MAX_FRAME))
        .await??
        .context("the other device ended the exchange")
}

/// Finish the stream and give the last frame a moment to arrive.
async fn close(mut send: quinn::SendStream) {
    let _ = send.finish();
    let _ = tokio::time::timeout(Duration::from_secs(2), send.stopped()).await;
}

/// The other device's nonce, sent in `GroupNonce` for `request` before `deadline`.
async fn read_nonce(
    recv: &mut quinn::RecvStream,
    request_id: &str,
    deadline: tokio::time::Instant,
) -> Result<[u8; 32]> {
    let frame: Request = tokio::time::timeout_at(deadline, read(recv)).await??;
    match frame.action {
        Action::GroupNonce { request, nonce } if request == request_id => {
            unhex32(&nonce).context("invalid nonce")
        }
        _ => bail!("expected the nonce"),
    }
}

/// A name for this device's card: the host name cut to the group's rule.
fn card_name(name: &str) -> String {
    let cut: String = name
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_NAME)
        .collect();
    clean_name(&cut).unwrap_or_else(|| "Device".into())
}

/// `{"me","group","incoming":[],"outgoing":null,"offline":false}` for `group.status`.
pub fn status_of(
    me: &DeviceId,
    name: &str,
    kind: DeviceKind,
    info: Option<&GroupInfo>,
    state: &GroupState,
    online: impl Fn(&DeviceId) -> bool,
) -> Value {
    let my_name = state.members.get(me).map_or(name, |m| m.name.as_str());
    let group = info.map(|info| {
        let members: Vec<Value> = state
            .members
            .iter()
            .map(|(id, member)| {
                json!({
                    "id": id,
                    "name": member.name,
                    "kind": member.kind.as_str(),
                    "color": state.color(id),
                    "online": id == me || online(id),
                    "this": id == me,
                })
            })
            .collect();
        json!({"id": info.id, "name": info.name, "members": members})
    });
    json!({
        "me": {"id": me, "name": my_name, "kind": kind.as_str()},
        "group": group,
        "incoming": [],
        "outgoing": null,
        "offline": false,
    })
}

impl Station {
    pub fn new(
        group: Arc<Mutex<GroupOwner>>,
        name: &str,
        kind: DeviceKind,
        lan: bool,
    ) -> Arc<Station> {
        Arc::new_cyclic(|me| Station {
            group,
            joins: Mutex::new(Joins::default()),
            playing: AtomicBool::new(false),
            name: Mutex::new(name.to_owned()),
            kind,
            outgoing: Mutex::new(None),
            nearby: Mutex::new(Vec::new()),
            seen: Mutex::new(HashMap::new()),
            changes: Mutex::new(Vec::new()),
            rekeyed: AtomicBool::new(false),
            notify: watch::channel(0).0,
            lan,
            delivering: AtomicBool::new(false),
            leave_saved: tokio::sync::Notify::new(),
            leave_retry: Mutex::new(Duration::from_secs(3600)),
            now_playing: Mutex::default(),
            now_playing_notify: watch::channel(0).0,
            me: me.clone(),
            cards: Mutex::default(),
        })
    }

    /// The `GroupCard` reply to `from`: exactly what the mDNS record shows. Alone, the name
    /// and kind (the asker takes the id from the certificate); a member, only its group.
    /// A burst of 6, then 2 a second per source; past that `{"ok":false}`.
    pub fn card(&self, from: std::net::IpAddr) -> Value {
        if !guard(&self.cards).admit(from.to_canonical(), Instant::now()) {
            return json!({"ok": false});
        }
        match lock(&self.group).info() {
            Some(info) => json!({"ok": true, "group": {"id": info.id, "name": info.name}}),
            None => json!({"ok": true, "name": self.name(), "kind": self.kind.as_str()}),
        }
    }

    /// Answer a `GroupCard` on its stream and finish it.
    pub async fn serve_card(
        &self,
        connection: &quinn::Connection,
        mut send: quinn::SendStream,
    ) -> Result<()> {
        write(&mut send, &self.card(connection.remote_address().ip())).await?;
        close(send).await;
        Ok(())
    }

    fn joins(&self) -> MutexGuard<'_, Joins> {
        guard(&self.joins)
    }
    /// Bumped on every change the worker or the owner's screen should see.
    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.notify.subscribe()
    }
    fn changed(&self) {
        self.notify.send_modify(|n| *n = n.wrapping_add(1));
    }
    fn push(&self, changed: Changed) {
        if changed != Changed::default() {
            guard(&self.changes).push(changed);
        }
    }
    /// What merges since the last call changed (removed devices, this device removed).
    pub fn take_changes(&self) -> Vec<Changed> {
        std::mem::take(&mut *guard(&self.changes))
    }
    /// This device left: the listener must serve the new key.
    pub fn take_rekeyed(&self) -> bool {
        self.rekeyed.swap(false, Ordering::SeqCst)
    }
    /// A game is played here: requests are not shown (and the notifications go).
    pub fn set_playing(&self, playing: bool) {
        if self.playing.swap(playing, Ordering::SeqCst) != playing {
            self.changed();
        }
    }
    pub fn playing(&self) -> bool {
        self.playing.load(Ordering::SeqCst)
    }
    /// The host name (`hosting.name`), the single source while alone.
    pub fn set_name(&self, name: &str) {
        *guard(&self.name) = name.to_owned();
    }
    fn name(&self) -> String {
        card_name(&guard(&self.name))
    }
    /// Member `id` reached this device, or answered it: it is online, and gets this host's now
    /// playing record when it was not. This device's own programs use its key: not a contact.
    pub fn seen(&self, id: &DeviceId) {
        {
            let g = lock(&self.group);
            if *id == g.me() || !g.is_member(id) {
                return;
            }
        }
        let now = Instant::now();
        let was_online = guard(&self.seen)
            .insert(id.clone(), now)
            .is_some_and(|at| now.saturating_duration_since(at) < ONLINE);
        if !was_online {
            self.catch_up(id);
        }
    }

    /// `group.status`; `online` holds the members connected now.
    pub fn status(&self, online: &BTreeSet<DeviceId>, offline: bool) -> Value {
        let now = Instant::now();
        let incoming = if self.playing() {
            Vec::new()
        } else {
            self.joins().incoming(now)
        };
        let seen = guard(&self.seen).clone();
        let name = self.name();
        let mut status = {
            let g = lock(&self.group);
            status_of(&g.me(), &name, self.kind, g.info(), g.state(), |id| {
                online.contains(id)
                    || seen
                        .get(id)
                        .is_some_and(|at| now.saturating_duration_since(*at) < ONLINE)
            })
        };
        status["incoming"] = json!(incoming);
        status["outgoing"] = guard(&self.outgoing).as_ref().map_or(Value::Null, |o| {
            let mut view = json!({
                "request": o.request,
                "digits": o.digits,
                "to": o.to,
                "expires_in": o.expires_at.saturating_duration_since(now).as_secs(),
                "refused": o.refused.map(Refusal::code),
            });
            if let Some(Refusal::Wait(secs)) = o.refused {
                view["wait_secs"] = json!(secs);
            }
            view
        });
        status["offline"] = json!(offline);
        status
    }

    /// The incoming requests, for the owner's notifications: none while playing.
    pub fn incoming(&self) -> Vec<Value> {
        if self.playing() {
            return Vec::new();
        }
        self.joins().incoming(Instant::now())
    }

    /// Hints to reach member `id`: its last addresses and names, and the LAN search.
    fn hints(&self, g: &GroupOwner, id: &DeviceId) -> reach::Hints {
        let hint = g.hints().devices.get(id);
        reach::Hints {
            saved: None,
            reach: hint
                .map(|h| {
                    h.every_address()
                        .iter()
                        .filter_map(|a| a.parse().ok())
                        .collect()
                })
                .unwrap_or_default(),
            names: hint.map(|h| h.names.clone()).unwrap_or_default(),
            lan: self.lan.then(|| {
                (
                    mygs_discovery::find::MDNS_GROUP,
                    mygs_discovery::find::MDNS_PORT,
                )
                    .into()
            }),
            reach_key: g.reach_key(),
        }
    }

    /// Connect to member `id` and sync; the connection is for further streams.
    async fn reach(&self, id: &DeviceId, certificate: &[u8]) -> Result<reach::Reached> {
        let (hints, identity) = {
            let g = lock(&self.group);
            (self.hints(&g, id), g.identity().clone())
        };
        let reached = reach::find_as(&hints, certificate, REACH, &identity).await?;
        let verdict = self
            .contact(id, &reached.connection, reached.address)
            .await?;
        ensure!(
            verdict.ok,
            "refused: {}",
            verdict.reason.unwrap_or_default()
        );
        Ok(reached)
    }

    /// Sync and learn the verdict on a connection this device opened to member `id` at
    /// `address`: a member's reach, or a client's connection (browsing, play). A `removed`
    /// verdict that counts reaches `take_changes`.
    pub async fn contact(
        &self,
        id: &DeviceId,
        connection: &quinn::Connection,
        address: SocketAddr,
    ) -> Result<link::Verdict> {
        let mut changed = Changed::default();
        let verdict = link::hello(&self.group, connection, &mut changed).await;
        self.note(changed);
        let verdict = verdict?;
        if verdict.ok {
            self.keep_address(id, address);
            self.seen(id);
        }
        Ok(verdict)
    }

    /// Member `id` answered at `address`: the next connection to it starts there.
    fn keep_address(&self, id: &DeviceId, address: SocketAddr) {
        if let Err(error) = lock(&self.group).record_hint(id, address) {
            log::line(&format!("reach hint not saved: {error:#}"));
        }
    }

    /// Answer the `group.hello` a caller sent on a connection this device accepted: the
    /// caller's device id when it is a member.
    pub async fn answer(
        &self,
        connection: &quinn::Connection,
        hello: Message,
        send: &mut quinn::SendStream,
        recv: &mut quinn::RecvStream,
    ) -> Result<Option<DeviceId>> {
        let mut changed = Changed::default();
        let device = link::answer(&self.group, connection, hello, send, recv, &mut changed).await;
        self.note(changed);
        let device = device?;
        if let Some(id) = &device {
            self.seen(id);
        }
        Ok(device)
    }

    /// Keep what a merge changed and wake the followers.
    fn note(&self, changed: Changed) {
        if changed != Changed::default() {
            self.push(changed);
            self.changed();
        }
    }

    /// The other members `wanted` picks, with their certificates.
    fn other_members(&self, wanted: impl Fn(&super::Member) -> bool) -> Vec<(DeviceId, Vec<u8>)> {
        let g = lock(&self.group);
        let me = g.me();
        g.state()
            .members
            .iter()
            .filter(|(id, member)| **id != me && wanted(member))
            .map(|(id, member)| (id.clone(), member.certificate.clone()))
            .collect()
    }

    /// Sync with every member this device can reach (worker start; after each entry it
    /// signs).
    pub async fn sync_members(self: &Arc<Self>) {
        let members = self.other_members(|_| true);
        let mut tasks = tokio::task::JoinSet::new();
        for (id, certificate) in members {
            let station = self.clone();
            tasks.spawn(async move {
                match station.reach(&id, &certificate).await {
                    Ok(reached) => reached.connection.close(0u32.into(), b"done"),
                    Err(error) => log::line(&format!(
                        "sync with {} failed: {error:#}",
                        log::account(&id)
                    )),
                }
            });
        }
        while tasks.join_next().await.is_some() {}
        self.changed();
    }

    /// Sync toward member `id` now: a client of this host was refused by it as not a member.
    pub async fn sync_with(self: &Arc<Self>, id: &DeviceId) -> Result<()> {
        let certificate = lock(&self.group)
            .member(id)
            .map(|member| member.certificate.clone())
            .context("not a member")?;
        let reached = self.reach(id, &certificate).await?;
        reached.connection.close(0u32.into(), b"done");
        self.changed();
        Ok(())
    }

    /// This device signed an entry: members hear of it now.
    fn signed(self: &Arc<Self>) {
        self.changed();
        let station = self.clone();
        tokio::spawn(async move { station.sync_members().await });
    }

    /// Grant a request held here: count the `add` a member signed, else sign `add` (or
    /// `create` when this device is alone, named `group_name` or "Home").
    fn grant(
        self: &Arc<Self>,
        request: &str,
        signed: Option<(DeviceId, Entry, Vec<Entry>)>,
        group_name: Option<String>,
    ) -> Result<()> {
        let card = self.joins().requester(request).context("request ended")?;
        let id = device_id_of(&card.certificate);
        let full = {
            let mut g = lock(&self.group);
            if let Some((member, entry, mut past)) = signed
                && entry.body.author == member
                && matches!(&entry.body.payload, Payload::Add { device } if *device == card)
            {
                past.push(entry);
                let changed = g.accept(past)?;
                self.push(changed);
            }
            if g.is_member(&id) {
                false
            } else if g.group_id().is_none() {
                let founders = [g.card(&self.name(), self.kind), card];
                let group_name = group_name.unwrap_or_else(|| DEFAULT_GROUP_NAME.into());
                g.sign(
                    None,
                    Payload::Create {
                        founders,
                        group_name,
                    },
                    now_ms(),
                )?;
                // This device is in a group now: its own waiting ask must not be granted.
                self.end_outgoing();
                false
            } else if g.state().members.len() >= MAX_MEMBERS {
                true
            } else {
                g.sign(Some(id.clone()), Payload::Add { device: card }, now_ms())?;
                false
            }
        };
        let outcome = if full {
            Outcome::Refused(Refusal::Full)
        } else {
            log::line(&format!("{} joined", log::account(&id)));
            Outcome::Granted
        };
        self.joins().finish(request, outcome);
        self.signed();
        Ok(())
    }

    /// `group.decide`: the owner's pick (none for Reject) on an incoming request.
    pub async fn decide(
        self: &Arc<Self>,
        request: &str,
        pick: Option<u8>,
        group_name: Option<String>,
    ) -> Result<Decision> {
        let group_name = match group_name {
            Some(name) => Some(clean_name(&name).context("invalid group name")?),
            None => None,
        };
        if self.joins().holds(request) {
            let decision = self.joins().decide(Instant::now(), request, pick);
            if decision == Decision::Approved
                && let Err(error) = self.grant(request, None, group_name)
            {
                log::line(&format!("join not granted: {error:#}"));
                self.joins()
                    .finish(request, Outcome::Refused(Refusal::Busy));
            }
            self.changed();
            return Ok(decision);
        }
        let Some(sender) = self.joins().take_pick(request) else {
            return Ok(Decision::Settled);
        };
        self.changed();
        let (done, answer) = oneshot::channel();
        if sender.send(Pick { pick, done }).is_err() {
            return Ok(Decision::Settled);
        }
        Ok(tokio::time::timeout(STEP * 2, answer)
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or(Decision::Settled))
    }

    /// The asked side of `GroupAsk` on a join connection; runs until the request ends.
    /// `deadline` bounds the steps before the request is shown.
    pub async fn serve_ask(
        self: Arc<Self>,
        connection: quinn::Connection,
        name: String,
        kind: DeviceKind,
        mut send: quinn::SendStream,
        mut recv: quinn::RecvStream,
        deadline: tokio::time::Instant,
    ) -> Result<()> {
        let certificate = crate::peer_certificate(&connection).context("no client certificate")?;
        let id = device_id_of(&certificate);
        let source = connection.remote_address().ip().to_canonical();
        let name = clean_name(&name).context("invalid device name")?;
        let card = DeviceCard {
            certificate: certificate.clone(),
            name,
            kind,
        };
        let (info, refusal, granted) = {
            let g = lock(&self.group);
            let refusal = if g.removal_of(&id).is_some() {
                Some(Refusal::Removed)
            } else if g.state().members.len() >= MAX_MEMBERS {
                Some(Refusal::Full)
            } else {
                None
            };
            let granted = g.is_member(&id).then(|| grant_reply(&g));
            (g.info().cloned(), refusal, granted)
        };
        // A current member whose grant never arrived (backgrounded mid-join): no digits.
        if let Some(granted) = granted {
            write(&mut send, &granted).await?;
            close(send).await;
            return Ok(());
        }
        let waiting = match refusal.map_or_else(
            || self.joins().ask(Instant::now(), source, card.clone()),
            Err,
        ) {
            Ok(waiting) => waiting,
            Err(refusal) => {
                write(&mut send, &refusal.reply()).await?;
                close(send).await;
                return Ok(());
            }
        };
        let request = waiting.request.clone();
        let shown = async {
            write(
                &mut send,
                &json!({
                    "request": request,
                    "commitment": hex(&waiting.nonce.commitment()),
                    "group": info,
                    "expires_in": REQUEST_TTL.as_secs(),
                }),
            )
            .await?;
            let theirs = read_nonce(&mut recv, &request, deadline).await?;
            let mine = lock(&self.group).identity().certificate_der().to_vec();
            let right = digits::digits(&certificate, &mine, &theirs, &waiting.nonce.0);
            // The requester shows its digits before any approver shows the three choices.
            write(&mut send, &json!({"reveal": hex(&waiting.nonce.0)})).await?;
            self.joins().reveal(&request, right);
            Ok::<_, anyhow::Error>(self.offer(&request, &card, right, &waiting.outcome).await)
        }
        .await;
        let shown = match shown {
            Ok(shown) => shown,
            Err(error) => {
                self.joins().drop_unshown(&request);
                return Err(error);
            }
        };
        if shown == 0 {
            self.joins().drop_unshown(&request);
            write(&mut send, &Refusal::Busy.reply()).await?;
            close(send).await;
            return Ok(());
        }
        self.changed();
        let mut outcome = waiting.outcome;
        let ends = tokio::time::Instant::now() + REQUEST_TTL;
        let ended = loop {
            tokio::select! {
                changed = outcome.changed() => {
                    let now = outcome.borrow().clone();
                    if changed.is_err() || now != Outcome::Waiting {
                        break now;
                    }
                }
                _ = connection.closed() => {
                    self.joins().cancel(Instant::now(), &request);
                    self.changed();
                    return Ok(());
                }
                _ = tokio::time::sleep_until(ends) => self.joins().expire(Instant::now()),
            }
        };
        self.changed();
        let reply = match ended {
            Outcome::Granted => grant_reply(&lock(&self.group)),
            Outcome::Refused(refusal) => refusal.reply(),
            Outcome::Waiting => Refusal::Expired.reply(),
        };
        write(&mut send, &reply).await?;
        close(send).await;
        Ok(())
    }

    /// Show `request` here (unless playing) and offer it to every member; how many show it.
    async fn offer(
        self: &Arc<Self>,
        request: &str,
        card: &DeviceCard,
        right: u8,
        outcome: &watch::Receiver<Outcome>,
    ) -> usize {
        let members = self.other_members(|_| true);
        let mut answers = Vec::new();
        for (member, certificate) in members {
            let (shown, answer) = oneshot::channel();
            answers.push(answer);
            let (station, request, card, outcome) = (
                self.clone(),
                request.to_owned(),
                card.clone(),
                outcome.clone(),
            );
            tokio::spawn(async move {
                let result = station
                    .offer_one(&member, &certificate, &request, card, right, outcome, shown)
                    .await;
                if let Err(error) = result {
                    log::line(&format!(
                        "offer to {} failed: {error:#}",
                        log::account(&member)
                    ));
                }
            });
        }
        let mut count = usize::from(!self.playing());
        let until = tokio::time::Instant::now() + OFFER_WAIT;
        for answer in answers {
            if let Ok(Ok(true)) = tokio::time::timeout_at(until, answer).await {
                count += 1;
            }
        }
        count
    }

    /// One member: offer the request, then pass on its decision or tell it the request
    /// settled.
    #[allow(clippy::too_many_arguments)]
    async fn offer_one(
        self: &Arc<Self>,
        member: &DeviceId,
        certificate: &[u8],
        request_id: &str,
        requester: DeviceCard,
        right: u8,
        mut outcome: watch::Receiver<Outcome>,
        shown: oneshot::Sender<bool>,
    ) -> Result<()> {
        let reached = self.reach(member, certificate).await?;
        let (mut send, mut recv) = reached.connection.open_bi().await?;
        let offer = Action::GroupOffer {
            request: request_id.to_owned(),
            requester,
            right,
        };
        write(&mut send, &request(offer)).await?;
        let reply: Value = read(&mut recv).await?;
        let on = reply["shown"] == true;
        let _ = shown.send(on);
        if !on {
            return Ok(());
        }
        loop {
            tokio::select! {
                frame = crate::read_bounded::<Request>(&mut recv, MAX_FRAME) => {
                    if let Some(Request {
                        action: Action::GroupDecided { request, pick, entry, past },
                        ..
                    }) = frame?
                        && request == request_id
                    {
                        let decision = self.decided_by(member, request_id, pick, entry, past);
                        write(&mut send, &json!({"decision": decision.as_str()})).await?;
                        close(send).await;
                    }
                    return Ok(());
                }
                changed = outcome.changed() => {
                    if changed.is_err() || *outcome.borrow() != Outcome::Waiting {
                        let settled = Action::GroupSettled { request: request_id.to_owned() };
                        let _ = write(&mut send, &request(settled)).await;
                        close(send).await;
                        return Ok(());
                    }
                }
            }
        }
    }

    /// Member `member` answered an offer of a request held here.
    fn decided_by(
        self: &Arc<Self>,
        member: &DeviceId,
        request: &str,
        pick: Option<u8>,
        entry: Option<Entry>,
        past: Vec<Entry>,
    ) -> Decision {
        let mut decision = self.joins().decide(Instant::now(), request, pick);
        if decision == Decision::Approved {
            let signed = entry.map(|entry| (member.clone(), entry, past));
            if let Err(error) = self.grant(request, signed, None) {
                log::line(&format!("join not granted: {error:#}"));
                self.joins()
                    .finish(request, Outcome::Refused(Refusal::Busy));
                // The member keeps no `add` for a device that was told it was refused.
                decision = Decision::Settled;
            }
        }
        self.changed();
        decision
    }

    /// A member's `GroupOffer` (on its member connection): show it, and when the owner picks,
    /// send the decision (with a signed `add` for the right pick) to the holder.
    pub async fn serve_offer(
        self: Arc<Self>,
        holder: DeviceId,
        request_id: String,
        requester: DeviceCard,
        right: u8,
        mut send: quinn::SendStream,
        mut recv: quinn::RecvStream,
    ) -> Result<()> {
        let allowed = !self.playing()
            && right < 100
            && valid_name(&requester.name)
            && lock(&self.group).is_member(&holder);
        let picked = allowed
            .then(|| {
                self.joins()
                    .show(
                        Instant::now(),
                        &request_id,
                        &requester.name,
                        requester.kind,
                        right,
                        None,
                    )
                    .ok()
            })
            .flatten();
        write(&mut send, &json!({"shown": picked.is_some()})).await?;
        let Some(picked) = picked else {
            close(send).await;
            return Ok(());
        };
        self.changed();
        let pick = tokio::select! {
            pick = picked => pick.ok(),
            // `GroupSettled`, or the holder went away.
            _ = crate::read_bounded::<Request>(&mut recv, MAX_FRAME) => None,
        };
        let Some(pick) = pick else {
            self.joins().unshow(&request_id);
            self.changed();
            close(send).await;
            return Ok(());
        };
        let id = device_id_of(&requester.certificate);
        let (entry, past) = if pick.pick == Some(right) {
            let g = lock(&self.group);
            let entry = g.draft(Some(id), Payload::Add { device: requester }, now_ms())?;
            (Some(entry), g.missing(&[]))
        } else {
            (None, Vec::new())
        };
        let decided = Action::GroupDecided {
            request: request_id.clone(),
            pick: pick.pick,
            entry: entry.clone(),
            past,
        };
        write(&mut send, &request(decided)).await?;
        let reply: Value = read(&mut recv).await.unwrap_or_default();
        let decision = reply["decision"]
            .as_str()
            .map_or(Decision::Settled, Decision::parse);
        if decision == Decision::Approved
            && let Some(entry) = entry
        {
            let changed = lock(&self.group).accept(vec![entry])?;
            self.push(changed);
        }
        let _ = pick.done.send(decision);
        self.changed();
        close(send).await;
        Ok(())
    }

    /// The invited side of `GroupInvite` on a join connection; runs until the owner picks.
    #[allow(clippy::too_many_arguments)]
    pub async fn serve_invite(
        self: Arc<Self>,
        connection: quinn::Connection,
        group: GroupInfo,
        from: String,
        from_kind: DeviceKind,
        mut send: quinn::SendStream,
        mut recv: quinn::RecvStream,
        deadline: tokio::time::Instant,
    ) -> Result<()> {
        let certificate = crate::peer_certificate(&connection).context("no client certificate")?;
        let inviter = device_id_of(&certificate);
        let source = connection.remote_address().ip().to_canonical();
        let (Some(from), Some(group_name)) = (clean_name(&from), clean_name(&group.name)) else {
            bail!("invalid invite names");
        };
        let refusal = if lock(&self.group).group_id().is_some() {
            Some(Refusal::Rejected)
        } else if self.playing() {
            Some(Refusal::Busy)
        } else {
            self.joins().check(Instant::now(), source, &inviter).err()
        };
        if let Some(refusal) = refusal {
            write(&mut send, &refusal.reply()).await?;
            close(send).await;
            return Ok(());
        }
        let nonce = Nonce::random();
        let request_id = request_id();
        write(
            &mut send,
            &json!({"request": request_id, "commitment": hex(&nonce.commitment())}),
        )
        .await?;
        let theirs = read_nonce(&mut recv, &request_id, deadline).await?;
        let mine = lock(&self.group).identity().certificate_der().to_vec();
        let right = digits::digits(&certificate, &mine, &theirs, &nonce.0);
        let shown = self.joins().show(
            Instant::now(),
            &request_id,
            &from,
            from_kind,
            right,
            Some(group_name),
        );
        let picked = match shown {
            Ok(picked) => picked,
            Err(refusal) => {
                write(&mut send, &refusal.reply()).await?;
                close(send).await;
                return Ok(());
            }
        };
        self.changed();
        write(&mut send, &json!({"reveal": hex(&nonce.0)})).await?;
        let pick = tokio::select! {
            pick = picked => pick.ok(),
            _ = connection.closed() => None,
            _ = tokio::time::sleep(REQUEST_TTL) => None,
        };
        let Some(pick) = pick else {
            self.joins().unshow(&request_id);
            self.changed();
            return Ok(());
        };
        if pick.pick != Some(right) {
            let wrong = pick.pick.is_some();
            self.joins()
                .limits()
                .refused(Instant::now(), source, &inviter, wrong);
            let refusal = if wrong {
                Refusal::WrongPick
            } else {
                Refusal::Rejected
            };
            let _ = write(&mut send, &refusal.reply()).await;
            let _ = pick.done.send(Decision::Refused);
            self.changed();
            close(send).await;
            return Ok(());
        }
        // It joined another group while this invite waited: the inviter must not sign it in.
        let elsewhere = lock(&self.group)
            .group_id()
            .is_some_and(|id| *id != group.id);
        if elsewhere {
            let _ = write(&mut send, &Refusal::Rejected.reply()).await;
            let _ = pick.done.send(Decision::Settled);
            self.changed();
            close(send).await;
            return Ok(());
        }
        let accept = json!({"accept": {"name": self.name(), "kind": self.kind.as_str()}});
        let joined = async {
            write(&mut send, &accept).await?;
            let reply: Value = read(&mut recv).await?;
            self.adopt_grant(&reply, &Target::Group(group.id.clone()), None)
        }
        .await;
        let decision = match joined {
            Ok(()) => {
                self.end_outgoing();
                self.joins().limits().succeeded(source, &inviter);
                log::line("joined by invite");
                Decision::Approved
            }
            Err(error) => {
                log::line(&format!("invite not joined: {error:#}"));
                Decision::Settled
            }
        };
        let _ = pick.done.send(decision);
        self.changed();
        close(send).await;
        Ok(())
    }
}

fn grant_reply(g: &GroupOwner) -> Value {
    json!({"granted": {"group": g.info(), "entries": g.missing(&[])}})
}
