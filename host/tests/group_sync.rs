//! Host group store, authorization and sync on loopback. Every path comes from
//! a temp profile; nothing reads the real home.
use mss_transport::group::{DeviceCard, DeviceKey, DeviceKind, Entry, EntryBody, Payload};
use mss_transport::{ServerIdentity, bind_server, connect_as};
use mygs_host::group::link::{self, Message, Verdict};
use mygs_host::group::{Changed, GroupOwner};
use std::os::unix::fs::PermissionsExt;
use std::sync::{Arc, Mutex, MutexGuard};

struct Device {
    dir: tempfile::TempDir,
    identity: ServerIdentity,
    group: Arc<Mutex<GroupOwner>>,
}

impl Device {
    fn new() -> Device {
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let identity = ServerIdentity::load_or_create(dir.path().join("identity")).unwrap();
        let group = GroupOwner::open(dir.path(), &identity).unwrap();
        Device {
            dir,
            identity,
            group: Arc::new(Mutex::new(group)),
        }
    }
    fn g(&self) -> MutexGuard<'_, GroupOwner> {
        self.group.lock().unwrap()
    }
    fn id(&self) -> String {
        self.identity.fingerprint()
    }
    fn card(&self, name: &str) -> DeviceCard {
        DeviceKey::from_identity(&self.identity)
            .unwrap()
            .card(name, DeviceKind::Computer)
    }
    /// `self` approves `other` into its group: `create` when alone, else `add`.
    fn admit(&self, other: &Device, name: &str, at: u64) {
        let alone = self.g().group_id().is_none();
        if alone {
            let founders = [self.card("A"), other.card(name)];
            self.g()
                .sign(
                    None,
                    Payload::Create {
                        founders,
                        group_name: "Home".into(),
                    },
                    at,
                )
                .unwrap();
        } else {
            self.g()
                .sign(
                    Some(other.id()),
                    Payload::Add {
                        device: other.card(name),
                    },
                    at,
                )
                .unwrap();
        }
        let entries = self.g().missing(&[]);
        other.g().adopt(entries).unwrap();
    }
}

/// The host's side of one contact: the caller's id when it was authorized, and the changes.
#[derive(Debug)]
struct Contact {
    device_id: Option<String>,
    changed: Changed,
}

/// Read the caller's `group.hello` on the first stream and answer it.
async fn serve_hello(
    group: &Mutex<GroupOwner>,
    connection: &mss_transport::quinn::Connection,
) -> (
    anyhow::Result<Option<String>>,
    Changed,
    mss_transport::quinn::SendStream,
) {
    let (mut send, mut recv) = connection.accept_bi().await.unwrap();
    let hello: Message = mss_transport::read_bounded(&mut recv, 1 << 20)
        .await
        .unwrap()
        .unwrap();
    let mut changed = Changed::default();
    let device = link::answer(group, connection, hello, &mut send, &mut recv, &mut changed).await;
    (device, changed, send)
}

/// `caller` opens a connection to `host` and both run the group exchange.
async fn contact(host: &Device, caller: &Device) -> (Verdict, Changed, Contact) {
    let server = bind_server("127.0.0.1:0".parse().unwrap(), &host.identity).unwrap();
    let group = host.group.clone();
    let accepting = server.clone();
    let serving = tokio::spawn(async move {
        let connection = accepting.accept().await.unwrap().await.unwrap();
        let (device, changed, send) = serve_hello(&group, &connection).await;
        let device_id = device.unwrap();
        let _ = send.stopped().await;
        Contact { device_id, changed }
    });
    let (_endpoint, connection) = connect_as(
        server.local_addr().unwrap(),
        host.identity.certificate_der(),
        &caller.identity,
    )
    .await
    .unwrap();
    let mut changed = Changed::default();
    let verdict = link::hello(&caller.group, &connection, &mut changed)
        .await
        .unwrap();
    let served = serving.await.unwrap();
    connection.close(0u32.into(), b"done");
    (verdict, changed, served)
}

fn pair() -> (Device, Device) {
    let (a, b) = (Device::new(), Device::new());
    a.admit(&b, "B", 1);
    (a, b)
}

#[tokio::test]
async fn member_connects_and_is_authorized() {
    let (a, b) = pair();
    let (verdict, _, served) = contact(&a, &b).await;
    assert!(verdict.ok, "{verdict:?}");
    assert_eq!(served.device_id, Some(b.id()));
    assert_eq!(a.g().state().members.len(), 2);
}

#[tokio::test]
async fn stranger_is_refused_not_member() {
    let (a, _b) = pair();
    let stranger = Device::new();
    let (verdict, _, served) = contact(&a, &stranger).await;
    assert!(!verdict.ok);
    assert_eq!(verdict.reason.as_deref(), Some("not-member"));
    assert_eq!(verdict.entry, None);
    assert_eq!(served.device_id, None);
}

#[tokio::test]
async fn offline_member_learns_new_device_from_its_add() {
    let (a, b) = pair();
    let c = Device::new();
    // B's host is down while A adds C.
    a.admit(&c, "C", 2);
    assert!(!b.g().is_member(&c.id()));
    let (verdict, _, served) = contact(&b, &c).await;
    assert!(verdict.ok, "{verdict:?}");
    assert_eq!(served.device_id, Some(c.id()));
    assert!(b.g().is_member(&c.id()));
}

#[tokio::test]
async fn removed_device_is_refused_with_the_signed_remove() {
    let (a, b) = pair();
    let c = Device::new();
    a.admit(&c, "C", 2);
    a.g().sign(Some(c.id()), Payload::Remove, 3).unwrap();
    // B hears of the removal from A.
    assert!(contact(&a, &b).await.0.ok);
    assert!(!b.g().is_member(&c.id()));
    let (verdict, changed, served) = contact(&b, &c).await;
    assert_eq!(verdict.reason.as_deref(), Some("removed"));
    let entry = verdict.entry.expect("the signed remove");
    assert_eq!(entry.body.payload, Payload::Remove);
    assert_eq!(entry.body.subject, Some(c.id()));
    assert!(entry.verify(a.identity.certificate_der()));
    assert_eq!(served.device_id, None);
    // C checks it and learns it was removed.
    assert_eq!(changed.me_removed, Some(entry));
}

#[tokio::test]
async fn removed_device_entries_are_dropped_after_sync() {
    let (a, b) = pair();
    let x = Device::new();
    a.admit(&x, "X", 2);
    assert!(contact(&b, &a).await.0.ok);
    assert!(b.g().is_member(&x.id()));
    a.g().sign(Some(x.id()), Payload::Remove, 3).unwrap();
    // X, removed on A, pushes a backdated rename to B, which has not heard yet.
    x.g()
        .sign(
            None,
            Payload::RenameGroup {
                name: "Stolen".into(),
            },
            1_000,
        )
        .unwrap();
    assert!(contact(&b, &x).await.0.ok);
    assert_eq!(b.g().state().name, "Stolen");
    let (verdict, _, served) = contact(&b, &a).await;
    assert!(verdict.ok);
    assert_eq!(b.g().state().name, "Home");
    // The host closes X's connections from this list.
    assert_eq!(served.changed.removed_now, vec![x.id()]);
    assert_eq!(contact(&b, &x).await.0.reason.as_deref(), Some("removed"));
}

#[tokio::test]
async fn last_member_left_ends_the_group() {
    let (a, b) = pair();
    b.g().sign(Some(b.id()), Payload::Leave, 2).unwrap();
    let (verdict, _, served) = contact(&a, &b).await;
    // A is alone now and keeps no record of B.
    assert_eq!(verdict.reason.as_deref(), Some("not-member"));
    assert!(served.changed.ended);
    assert_eq!(a.g().state().members.len(), 0);
    let file: serde_json::Value =
        serde_json::from_slice(&std::fs::read(a.dir.path().join("group/group.json")).unwrap())
            .unwrap();
    assert!(file["group"].is_null(), "{file}");
    assert_eq!(file["entries"], serde_json::json!([]));
}

#[tokio::test]
async fn bad_signature_copy_is_dropped_and_good_copy_accepted() {
    let (a, b) = pair();
    let c = Device::new();
    a.admit(&c, "C", 2);
    let rename = c
        .g()
        .sign(
            Some(c.id()),
            Payload::RenameDevice { name: "Den".into() },
            3,
        )
        .unwrap();
    assert!(contact(&a, &c).await.0.ok);
    // B gets a broken copy before it knows C: it does not count, so it is not stored.
    let mut broken: Entry = rename.clone();
    broken.sig[10] ^= 0xff;
    b.g().accept(vec![broken.clone()]).unwrap();
    assert!(!b.g().missing(&[]).contains(&broken));
    // Sync brings C's add and the good copy.
    assert!(contact(&a, &b).await.0.ok);
    assert_eq!(b.g().member(&c.id()).unwrap().name, "Den");
    assert!(b.g().missing(&[]).contains(&rename));
}

#[tokio::test]
async fn removed_host_reopens_alone_with_a_new_key() {
    let (a, b) = pair();
    a.g().sign(Some(b.id()), Payload::Remove, 2).unwrap();
    let (verdict, changed, _) = contact(&a, &b).await;
    assert_eq!(verdict.reason.as_deref(), Some("removed"));
    assert!(changed.me_removed.is_some());
    // The worker stopped before `become_alone`: group.json still lists B as removed.
    let reopened = GroupOwner::open(b.dir.path(), &b.identity).unwrap();
    assert_eq!(reopened.group_id(), None);
    assert_ne!(reopened.me(), b.id());
    let stored = ServerIdentity::load_or_create(b.dir.path().join("identity")).unwrap();
    assert_eq!(stored.fingerprint(), reopened.me());
}

#[tokio::test]
async fn junk_from_a_removed_device_is_not_stored() {
    let (a, b) = pair();
    let x = Device::new();
    a.admit(&x, "X", 2);
    assert!(contact(&b, &a).await.0.ok);
    a.g().sign(Some(x.id()), Payload::Remove, 3).unwrap();
    // X, removed on A, fills B (which has not heard) with entries that never count.
    let key = DeviceKey::from_identity(&x.identity).unwrap();
    let group = b.g().group_id().unwrap().clone();
    let junk: Vec<Entry> = (0..mss_transport::group::MAX_ENTRIES)
        .map(|i| {
            let body = EntryBody {
                group: group.clone(),
                subject: Some(x.id()),
                payload: Payload::RenameDevice { name: "J".into() },
                author: x.id(),
                parents: vec![format!("{i:064x}")],
                at: i as u64,
            };
            Entry::sign(body, &key).unwrap()
        })
        .collect();
    let held = b.g().missing(&[]);
    b.g().accept(junk).unwrap();
    assert_eq!(b.g().missing(&[]), held);
    // A's signed remove still lands.
    let (verdict, _, served) = contact(&b, &a).await;
    assert!(verdict.ok);
    assert_eq!(served.changed.removed_now, vec![x.id()]);
}

#[tokio::test]
async fn stranger_gets_no_hashes() {
    let (a, _b) = pair();
    let stranger = Device::new();
    let server = bind_server("127.0.0.1:0".parse().unwrap(), &a.identity).unwrap();
    let group = a.group.clone();
    let accepting = server.clone();
    let serving = tokio::spawn(async move {
        let connection = accepting.accept().await.unwrap().await.unwrap();
        let (device, changed, send) = serve_hello(&group, &connection).await;
        let device_id = device.unwrap();
        let _ = send.stopped().await;
        Contact { device_id, changed }
    });
    let (_endpoint, connection) = connect_as(
        server.local_addr().unwrap(),
        a.identity.certificate_der(),
        &stranger.identity,
    )
    .await
    .unwrap();
    let (mut send, mut recv) = connection.open_bi().await.unwrap();
    let limit = 8 << 20;
    // It claims the group (its id leaked) with a different digest.
    let hello = Message::Hello {
        group: a.g().group_id().cloned(),
        digest: "0".repeat(64),
    };
    mss_transport::write_bounded(&mut send, &hello, limit)
        .await
        .unwrap();
    let first: serde_json::Value = mss_transport::read_bounded(&mut recv, limit)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        first,
        serde_json::json!({"type": "group.hashes", "hashes": []})
    );
    for message in [
        Message::Hashes { hashes: vec![] },
        Message::Entries { entries: vec![] },
    ] {
        mss_transport::write_bounded(&mut send, &message, limit)
            .await
            .unwrap();
    }
    let verdict: serde_json::Value = mss_transport::read_bounded(&mut recv, limit)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        verdict,
        serde_json::json!({"ok": false, "reason": "not-member"})
    );
    assert_eq!(serving.await.unwrap().device_id, None);
}

/// R12: a removed device that is behind the remover still counts its removal, because the
/// `removed` refusal carries every entry in the removal's past.
#[tokio::test]
async fn removed_device_behind_the_remover_counts_its_removal() {
    let (a, b) = pair();
    let c = Device::new();
    // A admits C, then removes B; B has heard of neither.
    a.admit(&c, "C", 2);
    a.g().sign(Some(b.id()), Payload::Remove, 3).unwrap();
    let (verdict, changed, _) = contact(&a, &b).await;
    assert_eq!(verdict.reason.as_deref(), Some("removed"));
    assert!(!verdict.past.is_empty());
    assert!(changed.me_removed.is_some(), "{changed:?}");
}

/// R12: an author with 64 renames held gets no more, so a member cannot fill the store.
#[test]
fn renames_past_64_per_author_are_refused() {
    let (a, b) = pair();
    let key = DeviceKey::from_identity(&b.identity).unwrap();
    let group = a.g().group_id().unwrap().clone();
    let mut parents = a.g().state().heads.clone();
    let mut renames = Vec::new();
    for i in 0..(mygs_host::group::MAX_RENAMES + 10) {
        let body = EntryBody {
            group: group.clone(),
            subject: Some(b.id()),
            payload: Payload::RenameDevice {
                name: format!("B{i}"),
            },
            author: b.id(),
            parents: parents.clone(),
            at: 10 + i as u64,
        };
        let entry = Entry::sign(body, &key).unwrap();
        parents = vec![entry.hash()];
        renames.push(entry);
    }
    a.g().accept(renames).unwrap();
    let held = a
        .g()
        .missing(&[])
        .into_iter()
        .filter(|e| matches!(e.body.payload, Payload::RenameDevice { .. }))
        .count();
    assert_eq!(held, mygs_host::group::MAX_RENAMES);
}

/// `group.peer`: a member's certificate and the group's reach key for the bridge; nothing for
/// this device itself or a stranger.
#[test]
fn peer_names_a_member_only() {
    let (a, b) = pair();
    let peer = mygs_host::group::peer(a.dir.path(), &b.id())
        .unwrap()
        .unwrap()
        .json();
    assert_eq!(
        peer["certificate"],
        mss_transport::cursor::hex(b.identity.certificate_der())
    );
    let key = a.g().reach_key().map(|k| mss_transport::cursor::hex(&k));
    assert_eq!(peer["reach_key"], serde_json::json!(key));
    assert!(peer["hints"]["addresses"].is_array());
    assert!(
        mygs_host::group::peer(a.dir.path(), &a.id())
            .unwrap()
            .is_none()
    );
    let stranger = Device::new();
    assert!(
        mygs_host::group::peer(a.dir.path(), &stranger.id())
            .unwrap()
            .is_none()
    );
}

/// A caller that sends its entries and goes away before the verdict: the host still reports
/// what it merged, because the next sync has nothing new to tell.
#[tokio::test]
async fn a_merge_is_reported_when_the_caller_goes_away() {
    let (a, b) = pair();
    let x = Device::new();
    b.admit(&x, "X", 2);
    let server = bind_server("127.0.0.1:0".parse().unwrap(), &a.identity).unwrap();
    let (group, accepting) = (a.group.clone(), server.clone());
    let serving = tokio::spawn(async move {
        let connection = accepting.accept().await.unwrap().await.unwrap();
        let (device, changed, _) = serve_hello(&group, &connection).await;
        (device.is_err(), changed)
    });
    let address = server.local_addr().unwrap();
    let (_endpoint, connection) = connect_as(address, a.identity.certificate_der(), &b.identity)
        .await
        .unwrap();
    let (mut send, mut recv) = connection.open_bi().await.unwrap();
    let (hello, hashes, entries) = {
        let g = b.g();
        let (group, digest) = (g.group_id().cloned(), g.digest());
        (Message::Hello { group, digest }, g.hashes(), g.missing(&[]))
    };
    let limit = 8 << 20;
    mss_transport::write_bounded(&mut send, &hello, limit)
        .await
        .unwrap();
    let _: Option<Message> = mss_transport::read_bounded(&mut recv, limit).await.unwrap();
    // The host's reply cannot be written any more once this side refuses to read it.
    recv.stop(0u32.into()).unwrap();
    mss_transport::write_bounded(&mut send, &Message::Hashes { hashes }, limit)
        .await
        .unwrap();
    mss_transport::write_bounded(&mut send, &Message::Entries { entries }, limit)
        .await
        .unwrap();
    let (failed, changed) = serving.await.unwrap();
    assert!(failed, "the verdict could not be written");
    assert!(changed.members);
    assert!(a.g().is_member(&x.id()));
}
