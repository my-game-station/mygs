//! Finding devices and changing the group from here: nearby rows, remove, rename, and
//! leave with its outbox.
use super::*;
use crate::ServerIdentity;
use std::net::IpAddr;

/// The ports a `GroupCard` is asked on: desktops listen on 48189, phones and TVs on 48200.
pub const CARD_PORTS: [u16; 2] = [48189, 48200];
const MAX_CANDIDATES: usize = 32;
const CARD_WAIT: Duration = Duration::from_secs(1);
const MAX_CARD: usize = 4096;

impl Station {
    /// `group.nearby`: alone devices and groups on the LAN (mDNS) and at `tailnet`, the
    /// addresses of peers on networks without multicast (each asked for its `GroupCard`); a
    /// member sees only devices.
    pub async fn nearby(&self, tailnet: &[IpAddr]) -> Vec<Nearby> {
        self.nearby_on(tailnet, &CARD_PORTS).await
    }

    /// `nearby`, asking each candidate on `ports`.
    pub async fn nearby_on(&self, candidates: &[IpAddr], ports: &[u16]) -> Vec<Nearby> {
        let browse = async {
            if self.lan {
                mygs_discovery::browse(Duration::from_secs(2))
                    .await
                    .unwrap_or_default()
            } else {
                Vec::new()
            }
        };
        let identity = lock(&self.group).identity().clone();
        let mut asks = tokio::task::JoinSet::new();
        let mut ports = ports.to_vec();
        ports.sort_unstable();
        ports.dedup();
        let mut candidates = candidates.to_vec();
        candidates.dedup();
        for ip in candidates.into_iter().take(MAX_CANDIDATES) {
            for port in &ports {
                asks.spawn(ask_card(SocketAddr::new(ip, *port), identity.clone()));
            }
        }
        let (mut rows, cards) = tokio::join!(browse, asks.join_all());
        merge_cards(&mut rows, cards.into_iter().flatten().collect());
        let (me, member) = {
            let g = lock(&self.group);
            (g.me(), g.group_id().is_some())
        };
        rows.retain(|row| match row {
            Nearby::Device { device_id, .. } => *device_id != me,
            Nearby::Group { .. } => !member,
        });
        guard(&self.nearby).clone_from(&rows);
        rows
    }

    /// A row of the last `nearby`: its addresses, ask target and name.
    pub fn nearby_row(&self, id: &str) -> Option<(Vec<SocketAddr>, Target, String)> {
        guard(&self.nearby).iter().find_map(|row| match row {
            Nearby::Device {
                device_id,
                name,
                addresses,
                ..
            } if device_id == id => Some((
                addresses.clone(),
                Target::Device(device_id.clone()),
                name.clone(),
            )),
            Nearby::Group {
                group_id,
                group_name,
                addresses,
                ..
            } if group_id == id => Some((
                addresses.clone(),
                Target::Group(group_id.clone()),
                group_name.clone(),
            )),
            _ => None,
        })
    }

    /// `group.remove`: sign the removal of member `device`; its connections close here now
    /// and on every member as the entry reaches it.
    pub fn remove(self: &Arc<Self>, device: &DeviceId) -> Result<()> {
        {
            let mut g = lock(&self.group);
            ensure!(
                *device != g.me() && g.is_member(device),
                "not another member"
            );
            g.sign(Some(device.clone()), Payload::Remove, now_ms())?;
            let me = g.me();
            if g.state().members.keys().all(|id| *id == me) {
                g.become_alone(false)?;
            }
        }
        log::line(&format!("removed {}", log::account(device)));
        self.push(Changed {
            removed_now: vec![device.clone()],
            ..Changed::default()
        });
        self.signed();
        Ok(())
    }

    /// `group.rename`: sign the group's new name.
    pub fn rename_group(self: &Arc<Self>, name: &str) -> Result<()> {
        let name = clean_name(name).context("invalid group name")?;
        lock(&self.group).sign(None, Payload::RenameGroup { name }, now_ms())?;
        self.signed();
        Ok(())
    }

    /// `device.rename`: this device's name; in a group, signed as `rename-device`.
    pub fn rename_device(self: &Arc<Self>, name: &str) -> Result<()> {
        let name = clean_name(name).context("invalid device name")?;
        self.set_name(&name);
        let signed = {
            let mut g = lock(&self.group);
            let me = g.me();
            g.group_id().is_some() && {
                g.sign(Some(me), Payload::RenameDevice { name }, now_ms())?;
                true
            }
        };
        if signed {
            self.signed();
        } else {
            self.changed();
        }
        Ok(())
    }

    /// `group.leave`: sign `leave`, keep it in the outbox, and become alone with a new key at
    /// once. The entry is delivered now and at each start until a member acknowledges it.
    pub fn leave(self: &Arc<Self>) -> Result<()> {
        {
            let mut g = lock(&self.group);
            let group = g.group_id().context("not in a group")?.clone();
            let me = g.me();
            // Not kept here: the outbox delivers it, and nothing of this group stays.
            let entry = g.draft(Some(me.clone()), Payload::Leave, now_ms())?;
            let targets = g
                .state()
                .members
                .iter()
                .filter(|(id, _)| **id != me)
                .map(|(id, member)| OutboxTarget {
                    card: DeviceCard {
                        certificate: member.certificate.clone(),
                        name: member.name.clone(),
                        kind: member.kind,
                    },
                    addresses: g
                        .hints()
                        .devices
                        .get(id)
                        .map(|h| h.every_address())
                        .unwrap_or_default(),
                })
                .collect();
            let past = g.past_of(&entry);
            let file = Outbox::new(group, entry, past, now_ms(), targets, g.reach_key())
                .save(g.directory())?;
            if let Err(error) = g.become_alone(true) {
                // Still a member: this leave must not go out later.
                Outbox::clear(g.directory(), &file)?;
                return Err(error);
            }
        }
        log::line("left the group");
        self.rekeyed.store(true, Ordering::SeqCst);
        self.changed();
        self.keep_delivering();
        Ok(())
    }

    /// Deliver a waiting `leave` now and again every `set_leave_retry` interval (an hour)
    /// until a member acknowledges it or the outbox drops it. One loop at a time; a running
    /// one is woken.
    pub fn keep_delivering(self: &Arc<Self>) {
        if self.delivering.swap(true, Ordering::SeqCst) {
            self.leave_saved.notify_one();
            return;
        }
        let station = self.clone();
        tokio::spawn(async move {
            loop {
                match station.deliver_leave().await {
                    Ok(true) => {
                        station.delivering.store(false, Ordering::SeqCst);
                        // A leave saved while this loop was ending found it still running.
                        let waits = Outbox::load_all(lock(&station.group).directory())
                            .is_ok_and(|waiting| !waiting.is_empty());
                        if !waits || station.delivering.swap(true, Ordering::SeqCst) {
                            return;
                        }
                        continue;
                    }
                    Ok(false) => {}
                    Err(error) => log::line(&format!("leave not delivered: {error:#}")),
                }
                let wait = *guard(&station.leave_retry);
                let _ = tokio::time::timeout(wait, station.leave_saved.notified()).await;
            }
        });
    }

    /// How long a waiting leave rests between tries.
    pub fn set_leave_retry(&self, every: Duration) {
        *guard(&self.leave_retry) = every;
    }

    /// Deliver each waiting `leave` to one member of its group. `true` when nothing waits any
    /// more.
    pub async fn deliver_leave(&self) -> Result<bool> {
        let (directory, identity, group) = {
            let g = lock(&self.group);
            (
                g.directory().to_owned(),
                g.identity().clone(),
                g.group_id().cloned(),
            )
        };
        let mut done = true;
        for (file, outbox) in Outbox::load_all(&directory)? {
            if now_ms().saturating_sub(outbox.saved_ms) > KEEP_MS {
                log::line("leave dropped after 30 days");
            } else if group.as_ref() == Some(&outbox.group)
                && outbox.entry.body.author == identity.fingerprint()
            {
                // Still in that group with the key that signed it: that leave failed.
                done = false;
                continue;
            } else if self.deliver_one(&outbox, &identity).await {
                log::line("leave acknowledged");
            } else {
                done = false;
                continue;
            }
            Outbox::clear(&directory, &file)?;
        }
        Ok(done)
    }

    /// Whether a member of `outbox`'s group acknowledged its leave.
    async fn deliver_one(&self, outbox: &Outbox, identity: &ServerIdentity) -> bool {
        for target in &outbox.targets {
            let hints = reach::Hints {
                saved: None,
                reach: target
                    .addresses
                    .iter()
                    .filter_map(|a| a.parse().ok())
                    .collect(),
                names: Vec::new(),
                lan: self.lan.then(|| {
                    (
                        mygs_discovery::find::MDNS_GROUP,
                        mygs_discovery::find::MDNS_PORT,
                    )
                        .into()
                }),
                reach_key: outbox.reach_key(),
            };
            let Ok(reached) =
                reach::find_as(&hints, &target.card.certificate, REACH, identity).await
            else {
                continue;
            };
            let acknowledged = deliver(&reached.connection, outbox).await;
            reached.connection.close(0u32.into(), b"done");
            match acknowledged {
                Ok(true) => return true,
                Ok(false) => {}
                Err(error) => log::line(&format!("leave not sent: {error:#}")),
            }
        }
        false
    }
}

/// Send the outbox's `leave` as a sync. The member acknowledges with a `group.entries`
/// holding it; a host that is no longer in that group (it ended) answers without an
/// exchange, which counts too.
async fn deliver(connection: &quinn::Connection, outbox: &Outbox) -> Result<bool> {
    let (mut send, mut recv) = connection.open_bi().await?;
    let hello = Message::Hello {
        group: Some(outbox.group.clone()),
        digest: String::new(),
    };
    write(&mut send, &hello).await?;
    let frame: Value = read(&mut recv).await?;
    if frame["type"] != "group.hashes" {
        return Ok(true);
    }
    write(&mut send, &Message::Hashes { hashes: Vec::new() }).await?;
    let mut entries = outbox.past.clone();
    entries.push(outbox.entry.clone());
    write(&mut send, &Message::Entries { entries }).await?;
    let frame: Message = match read(&mut recv).await {
        Ok(frame) => frame,
        // The verdict (not a `Message`): nothing was acknowledged.
        Err(_) => return Ok(false),
    };
    let _ = send.finish();
    let hash = outbox.entry.hash();
    Ok(matches!(frame, Message::Entries { entries } if entries.iter().any(|e| e.hash() == hash)))
}

/// Ask `address` for its `GroupCard` within `CARD_WAIT`: the row it shows, with the device id
/// its certificate proves, or nothing.
async fn ask_card(address: SocketAddr, identity: ServerIdentity) -> Option<(Nearby, DeviceId)> {
    tokio::time::timeout(CARD_WAIT, async {
        let (_endpoint, connection, certificate) =
            crate::connect_unpinned(address, &identity).await.ok()?;
        let (mut send, mut recv) = connection.open_bi().await.ok()?;
        crate::write_bounded(&mut send, &request(Action::GroupCard {}), MAX_CARD)
            .await
            .ok()?;
        let reply: Value = crate::read_bounded(&mut recv, MAX_CARD).await.ok()??;
        connection.close(0u32.into(), b"card");
        let id = device_id_of(&certificate);
        Some((card_row(&reply, &id, address)?, id))
    })
    .await
    .ok()
    .flatten()
}

/// The row a `GroupCard` reply shows, checked like an mDNS record: exact keys, valid names,
/// a kind of at most 16 bytes, a group id of 64 hex digits. Anything else is dropped.
pub(crate) fn card_row(reply: &Value, device_id: &str, address: SocketAddr) -> Option<Nearby> {
    let reply = reply.as_object()?;
    if reply.get("ok")? != true {
        return None;
    }
    let text = |value: Option<&Value>| {
        value
            .and_then(Value::as_str)
            .filter(|t| valid_name(t))
            .map(str::to_owned)
    };
    let (addresses, port) = (vec![address], address.port());
    if let Some(group) = reply.get("group") {
        let group = group
            .as_object()
            .filter(|g| g.len() == 2 && reply.len() == 2)?;
        return Some(Nearby::Group {
            group_id: group
                .get("id")?
                .as_str()
                .filter(|id| unhex32(id).is_some() && *id == id.to_ascii_lowercase())?
                .to_owned(),
            group_name: text(group.get("name"))?,
            devices: 1,
            addresses,
            port,
        });
    }
    if reply.len() != 3 {
        return None;
    }
    Some(Nearby::Device {
        device_id: device_id.to_owned(),
        name: text(reply.get("name"))?,
        kind: text(reply.get("kind")).filter(|k| k.len() <= 16)?,
        addresses,
        port,
    })
}

/// Add the card rows to the mDNS rows: the same device or group merges its addresses, and a
/// group counts the distinct devices that answered. Sorted by name like `mygs_discovery`.
fn merge_cards(rows: &mut Vec<Nearby>, cards: Vec<(Nearby, DeviceId)>) {
    let mut answered: HashMap<String, BTreeSet<DeviceId>> = HashMap::new();
    for (card, device) in cards {
        let key = |row: &Nearby| match row {
            Nearby::Device { device_id, .. } => (false, device_id.clone()),
            Nearby::Group { group_id, .. } => (true, group_id.clone()),
        };
        let (is_group, id) = key(&card);
        let more = match &card {
            Nearby::Device { addresses, .. } | Nearby::Group { addresses, .. } => addresses.clone(),
        };
        let have = rows
            .iter_mut()
            .find(|row| key(row) == (is_group, id.clone()));
        let row = match have {
            Some(row) => row,
            None => {
                rows.push(card);
                rows.last_mut().expect("pushed")
            }
        };
        match row {
            Nearby::Device { addresses, .. } => merge(addresses, more),
            Nearby::Group {
                addresses, devices, ..
            } => {
                merge(addresses, more);
                let seen = answered.entry(id).or_default();
                seen.insert(device);
                // shortcut: mDNS hides member ids, so the count is the larger of the two
                // views, not their union; exact once mDNS rows carry ids.
                *devices = (*devices).max(seen.len());
            }
        }
    }
    rows.sort_by_key(|row| match row {
        Nearby::Device {
            name, device_id, ..
        } => (name.clone(), device_id.clone()),
        Nearby::Group {
            group_name,
            group_id,
            ..
        } => (group_name.clone(), group_id.clone()),
    });
}

fn merge(into: &mut Vec<SocketAddr>, more: Vec<SocketAddr>) {
    into.extend(more);
    into.sort();
    into.dedup();
    into.truncate(mygs_discovery::MAX_ADDRESSES);
}

#[cfg(test)]
mod tests {
    use super::*;

    const G1: &str = "48de31acdce8fbb1a8a717ed19ede999327eefe121df2708437ca43dc31cf020";

    fn station(dir: &std::path::Path, name: &str) -> Arc<Station> {
        let identity = ServerIdentity::load_or_create(dir.join("identity")).unwrap();
        let owner = GroupOwner::open(dir, &identity).unwrap();
        Station::new(Arc::new(Mutex::new(owner)), name, DeviceKind::Tv, false)
    }

    #[test]
    fn card_rows_follow_the_mdns_record_rules() {
        let at: SocketAddr = "100.64.0.2:48200".parse().unwrap();
        let alone = json!({"ok": true, "name": "Living room", "kind": "tv"});
        assert!(matches!(
            card_row(&alone, "abc", at),
            Some(Nearby::Device { device_id, name, kind, port: 48200, .. })
                if device_id == "abc" && name == "Living room" && kind == "tv"
        ));
        let member = json!({"ok": true, "group": {"id": G1, "name": "Home"}});
        assert!(matches!(
            card_row(&member, "abc", at),
            Some(Nearby::Group { group_id, group_name, devices: 1, .. })
                if group_id == G1 && group_name == "Home"
        ));
        for bad in [
            json!({"ok": false}),
            json!({"ok": true, "name": "TV", "kind": "a-kind-longer-than-16"}),
            json!({"ok": true, "name": "", "kind": "tv"}),
            json!({"ok": true, "name": "T\u{7}V", "kind": "tv"}),
            json!({"ok": true, "name": "TV", "kind": "tv", "id": "abc"}),
            json!({"ok": true, "name": "TV"}),
            json!({"ok": true, "group": {"id": G1, "name": "Home"}, "name": "TV"}),
            json!({"ok": true, "group": {"id": G1}}),
            json!({"ok": true, "group": {"id": "g1", "name": "Home"}}),
            json!({"ok": true, "group": "g1"}),
            json!(["ok"]),
        ] {
            assert!(card_row(&bad, "abc", at).is_none(), "{bad}");
        }
    }

    #[test]
    fn cards_merge_by_id_and_count_distinct_devices() {
        let at = |a: &str| -> SocketAddr { a.parse().unwrap() };
        let group = |addr: &str| {
            card_row(
                &json!({"ok": true, "group": {"id": G1, "name": "Home"}}),
                "x",
                at(addr),
            )
            .unwrap()
        };
        let mut rows = vec![Nearby::Device {
            device_id: "d1".into(),
            name: "Zed".into(),
            kind: "tv".into(),
            addresses: vec![at("192.168.7.5:48200")],
            port: 48200,
        }];
        let device = card_row(
            &json!({"ok": true, "name": "Zed", "kind": "tv"}),
            "d1",
            at("100.64.0.5:48200"),
        )
        .unwrap();
        merge_cards(
            &mut rows,
            vec![
                (device, "d1".into()),
                (group("100.64.0.6:48189"), "m1".into()),
                (group("[fd7a:115c:a1e0::6]:48189"), "m1".into()),
                (group("100.64.0.7:48189"), "m2".into()),
            ],
        );
        assert_eq!(rows.len(), 2);
        assert!(
            matches!(&rows[0], Nearby::Group { devices: 2, addresses, .. } if addresses.len() == 3)
        );
        assert!(matches!(&rows[1], Nearby::Device { addresses, .. } if addresses.len() == 2));
    }

    /// A grant of another group than the one this device joined meanwhile is refused.
    #[tokio::test]
    async fn a_grant_of_another_group_is_not_a_join() {
        let dirs: Vec<_> = (0..3).map(|_| tempfile::tempdir().unwrap()).collect();
        let [pc, laptop, tv] = [0, 1, 2].map(|i| station(dirs[i].path(), "D"));
        let found = |by: &Arc<Station>, with: &Arc<Station>| {
            let card = lock(&with.group).card("D", DeviceKind::Tv);
            let mut g = lock(&by.group);
            let founders = [g.card("D", DeviceKind::Tv), card];
            let group_name = "Home".into();
            let create = Payload::Create {
                founders,
                group_name,
            };
            g.sign(None, create, 1).unwrap();
            grant_reply(&g)
        };
        let (own, other) = (found(&pc, &tv), found(&laptop, &pc));
        let target = Target::Device(lock(&laptop.group).me());
        assert!(pc.adopt_grant(&other, &target, None).is_err());
        assert!(
            pc.adopt_grant(&own, &target, None).is_ok(),
            "the same group again"
        );
    }

    /// A device that is alone but still has the key its group removed takes a new one, and its
    /// ask reaches the group's owner as any new device's does.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_removed_key_is_replaced_when_an_alone_device_asks() {
        let dirs: Vec<_> = (0..3).map(|_| tempfile::tempdir().unwrap()).collect();
        let [pc, laptop, tv] = [0, 1, 2].map(|i| station(dirs[i].path(), "D"));
        let card = |of: &Arc<Station>| lock(&of.group).card("D", DeviceKind::Tv);
        let (laptop, device) = (card(&laptop), card(&tv));
        let old = lock(&tv.group).me();
        let identity = {
            let mut g = lock(&pc.group);
            let founders = [g.card("D", DeviceKind::Tv), laptop];
            let group_name = "Home".into();
            let create = Payload::Create {
                founders,
                group_name,
            };
            g.sign(None, create, 1).unwrap();
            g.sign(Some(old.clone()), Payload::Add { device }, 2)
                .unwrap();
            g.sign(Some(old.clone()), Payload::Remove, 3).unwrap();
            g.identity().clone()
        };
        let server = crate::bind_server("127.0.0.1:0".parse().unwrap(), &identity).unwrap();
        let address = server.local_addr().unwrap();
        let asked = pc.clone();
        tokio::spawn(async move {
            while let Some(incoming) = server.accept().await {
                let connection = incoming.await.unwrap();
                let (send, mut recv) = connection.accept_bi().await.unwrap();
                let first: Request = crate::read_bounded(&mut recv, MAX_CARD)
                    .await
                    .unwrap()
                    .unwrap();
                let Action::GroupAsk { name, kind } = first.action else {
                    panic!("not an ask");
                };
                let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
                tokio::spawn(
                    asked
                        .clone()
                        .serve_ask(connection, name, kind, send, recv, deadline),
                );
            }
        });
        let host = Target::Device(lock(&pc.group).me());
        let reply = tv.ask_at(&[address], host, "PC").await.unwrap();
        assert_eq!(reply["ok"], true, "{reply}");
        assert!(reply["digits"].is_u64(), "{reply}");
        assert_ne!(lock(&tv.group).me(), old, "the removed key is gone");
        assert!(tv.take_rekeyed(), "the listener serves the new key");
        let shown = async {
            while pc.incoming().is_empty() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(10), shown)
            .await
            .expect("the owner sees the request");
    }

    #[test]
    fn the_seventh_quick_card_to_one_source_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let tv = station(dir.path(), "TV");
        let (one, two) = ("100.64.0.2".parse().unwrap(), "100.64.0.3".parse().unwrap());
        for _ in 0..6 {
            assert_eq!(tv.card(one)["name"], "TV");
        }
        assert_eq!(tv.card(one), json!({"ok": false}));
        assert_eq!(
            tv.card(two),
            json!({"ok": true, "name": "TV", "kind": "tv"})
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn nearby_asks_a_candidate_for_its_card() {
        let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (tv, desk) = (station(a.path(), "TV"), station(b.path(), "Desk"));
        let identity = lock(&tv.group).identity().clone();
        let server = crate::bind_server("127.0.0.1:0".parse().unwrap(), &identity).unwrap();
        let port = server.local_addr().unwrap().port();
        let answering = tv.clone();
        tokio::spawn(async move {
            while let Some(incoming) = server.accept().await {
                let Ok(connection) = incoming.await else {
                    continue;
                };
                let (send, mut recv) = connection.accept_bi().await.unwrap();
                let asked: Request = crate::read_bounded(&mut recv, MAX_CARD)
                    .await
                    .unwrap()
                    .unwrap();
                assert!(matches!(asked.action, Action::GroupCard {}));
                answering.serve_card(&connection, send).await.unwrap();
            }
        });
        let loopback = "127.0.0.1".parse().unwrap();
        let rows = desk
            .nearby_on(&[loopback, loopback], &[port, port, 1])
            .await;
        let tv_id = lock(&tv.group).me();
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert!(matches!(
            &rows[0],
            Nearby::Device { device_id, name, kind, addresses, .. }
                if *device_id == tv_id && name == "TV" && kind == "tv" && addresses.len() == 1
        ));
        assert_eq!(desk.nearby_row(&tv_id).unwrap().0[0].port(), port);
        // Asking itself shows nothing.
        assert!(tv.nearby_on(&[loopback], &[port]).await.is_empty());
    }
}
