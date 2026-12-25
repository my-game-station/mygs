use super::*;
use crate::ServerIdentity;

const G: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

thread_local! {
    /// The group `sign` puts on non-`create` entries: the current fixture's `create` hash.
    static GROUP: std::cell::RefCell<GroupId> = std::cell::RefCell::new(G.into());
}
fn group() -> GroupId {
    GROUP.with(|g| g.borrow().clone())
}

fn device(name: &str) -> (DeviceKey, DeviceCard) {
    let key = DeviceKey::from_identity(&ServerIdentity::generate().unwrap()).unwrap();
    let card = key.card(name, DeviceKind::Computer);
    (key, card)
}

fn id(card: &DeviceCard) -> DeviceId {
    device_id_of(&card.certificate)
}

fn sign(
    key: &DeviceKey,
    parents: &[EntryHash],
    subject: Option<DeviceId>,
    payload: Payload,
    at: u64,
) -> Entry {
    let group = match payload {
        Payload::Create { .. } => String::new(),
        _ => group(),
    };
    Entry::sign(
        EntryBody {
            group,
            subject,
            payload,
            author: key.device_id(),
            parents: parents.to_vec(),
            at,
        },
        key,
    )
    .unwrap()
}

/// A group of A and B, created by B.
struct Fixture {
    a: (DeviceKey, DeviceCard),
    b: (DeviceKey, DeviceCard),
    entries: BTreeMap<EntryHash, Entry>,
}
impl Fixture {
    fn new() -> Self {
        let a = device("A");
        let b = device("B");
        let create = sign(
            &b.0,
            &[],
            None,
            Payload::Create {
                founders: [a.1.clone(), b.1.clone()],
                group_name: "Home".into(),
            },
            1,
        );
        GROUP.with(|g| *g.borrow_mut() = create.hash());
        let mut entries = BTreeMap::new();
        merge(&mut entries, vec![create]).unwrap();
        Self { a, b, entries }
    }
    fn heads(&self) -> Vec<EntryHash> {
        self.state().heads
    }
    fn state(&self) -> GroupState {
        derive(&group(), &self.entries)
    }
    fn add(&mut self, entry: Entry) -> EntryHash {
        let hash = entry.hash();
        merge(&mut self.entries, vec![entry]).unwrap();
        hash
    }
}

fn add_of(card: &DeviceCard) -> (Option<DeviceId>, Payload) {
    (
        Some(id(card)),
        Payload::Add {
            device: card.clone(),
        },
    )
}

fn signed_add(key: &DeviceKey, parents: &[EntryHash], card: &DeviceCard, at: u64) -> Entry {
    let (subject, payload) = add_of(card);
    sign(key, parents, subject, payload, at)
}

#[test]
fn entry_signature_round_trips() {
    let (key, card) = device("A");
    let entry = sign(&key, &[], Some(key.device_id()), Payload::Leave, 3);
    assert!(entry.verify(&card.certificate));
    let mut flipped = entry.clone();
    flipped.sig[10] ^= 1;
    assert!(!flipped.verify(&card.certificate));
    let mut later = entry.clone();
    later.body.at = 4;
    assert!(!later.verify(&card.certificate));
    assert_ne!(later.hash(), entry.hash());
    let (_, other) = device("B");
    assert!(!entry.verify(&other.certificate));
}

#[test]
fn create_makes_two_members_named_home() {
    let f = Fixture::new();
    let state = f.state();
    assert_eq!(state.members.len(), 2);
    assert_eq!(state.name, "Home");
    assert!(state.members.contains_key(&f.a.0.device_id()));
    assert_eq!(state.members[&f.b.0.device_id()].name, "B");
}

#[test]
fn add_by_member_counts_and_by_stranger_does_not() {
    let mut f = Fixture::new();
    let c = device("C");
    let d = device("D");
    let h = f.heads();
    f.add(signed_add(&f.a.0, &h, &c.1, 2));
    assert_eq!(f.state().members.len(), 3);
    let stranger = device("C2");
    let h = f.heads();
    let by_stranger = f.add(signed_add(&stranger.0, &h, &d.1, 3));
    let state = f.state();
    assert!(!state.counted.contains(&by_stranger));
    assert!(!state.members.contains_key(&id(&d.1)));
    assert_eq!(state.members.len(), 3);
}

#[test]
fn derive_is_order_independent() {
    let mut f = Fixture::new();
    let (c, d, e, x, y) = (
        device("C"),
        device("D"),
        device("E"),
        device("X"),
        device("Y"),
    );
    let h = f.heads();
    f.add(signed_add(&f.a.0, &h, &c.1, 2));
    let h = f.heads();
    f.add(signed_add(&f.b.0, &h, &d.1, 3));
    let h = f.heads();
    f.add(signed_add(&c.0, &h, &e.1, 4));
    let h = f.heads();
    let rename = |k: &DeviceKey, name: &str| {
        sign(k, &h, None, Payload::RenameGroup { name: name.into() }, 9)
    };
    f.add(rename(&f.a.0, "Den"));
    f.add(rename(&f.b.0, "Attic"));
    let h = f.heads();
    f.add(sign(&f.a.0, &h, Some(id(&d.1)), Payload::Remove, 10));
    f.add(sign(&e.0, &h, Some(id(&e.1)), Payload::Leave, 10));
    let h = f.heads();
    f.add(signed_add(&f.a.0, &h, &x.1, 11));
    f.add(signed_add(&f.b.0, &h, &y.1, 11));
    assert_eq!(f.entries.len(), 10);
    let all: Vec<Entry> = f.entries.values().cloned().collect();
    let expected = f.state();
    assert_eq!(expected.members.len(), 5);
    assert!(expected.removed.contains(&id(&d.1)) && expected.removed.contains(&id(&e.1)));
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    for _ in 0..200 {
        let mut order = all.clone();
        for i in (1..order.len()).rev() {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            order.swap(i, (seed >> 33) as usize % (i + 1));
        }
        let mut map = BTreeMap::new();
        for entry in order {
            merge(&mut map, vec![entry]).unwrap();
        }
        assert_eq!(derive(&group(), &map), expected);
    }
}

#[test]
fn add_by_member_removed_concurrently_is_dropped() {
    let mut f = Fixture::new();
    let x = device("X");
    let h = f.heads();
    f.add(signed_add(&f.a.0, &h, &x.1, 2));
    f.add(sign(
        &f.b.0,
        &h,
        Some(f.a.0.device_id()),
        Payload::Remove,
        2,
    ));
    let state = f.state();
    assert!(!state.members.contains_key(&f.a.0.device_id()));
    assert!(!state.members.contains_key(&id(&x.1)));
    assert!(!state.removed.contains(&id(&x.1)));
    assert_eq!(state.members.len(), 1);
}

#[test]
fn add_seen_before_removal_counts() {
    let mut f = Fixture::new();
    let x = device("X");
    let h = f.heads();
    f.add(signed_add(&f.a.0, &h, &x.1, 2));
    let h = f.heads();
    f.add(sign(
        &f.b.0,
        &h,
        Some(f.a.0.device_id()),
        Payload::Remove,
        3,
    ));
    let state = f.state();
    assert!(state.members.contains_key(&id(&x.1)));
    assert!(state.removed.contains(&f.a.0.device_id()));
}

#[test]
fn mutual_removal_cancels_out() {
    let mut f = Fixture::new();
    let h = f.heads();
    f.add(sign(
        &f.a.0,
        &h,
        Some(f.b.0.device_id()),
        Payload::Remove,
        2,
    ));
    f.add(sign(
        &f.b.0,
        &h,
        Some(f.a.0.device_id()),
        Payload::Remove,
        2,
    ));
    let state = f.state();
    assert!(state.removed.is_empty());
    assert_eq!(state.members.len(), 2);
}

#[test]
fn removed_author_cannot_remove_others() {
    let mut f = Fixture::new();
    let c = device("C");
    let h = f.heads();
    f.add(signed_add(&f.b.0, &h, &c.1, 2));
    let h = f.heads();
    f.add(sign(
        &f.b.0,
        &h,
        Some(f.a.0.device_id()),
        Payload::Remove,
        3,
    ));
    let rename = f.add(sign(
        &f.a.0,
        &h,
        None,
        Payload::RenameGroup {
            name: "Mine".into(),
        },
        4,
    ));
    let mut parents = h.clone();
    parents.push(rename);
    f.add(sign(&f.a.0, &parents, Some(id(&c.1)), Payload::Remove, 5));
    let state = f.state();
    assert!(state.members.contains_key(&id(&c.1)));
    assert!(!state.members.contains_key(&f.a.0.device_id()));
    assert_eq!(state.removed, BTreeSet::from([f.a.0.device_id()]));
    assert_eq!(state.name, "Home");
}

#[test]
fn removed_author_cannot_backdate() {
    let mut f = Fixture::new();
    let h = f.heads();
    f.add(sign(
        &f.b.0,
        &h,
        Some(f.a.0.device_id()),
        Payload::Remove,
        2,
    ));
    f.add(sign(
        &f.a.0,
        &h,
        None,
        Payload::RenameGroup {
            name: "Mine".into(),
        },
        9,
    ));
    assert_eq!(f.state().name, "Home");
}

#[test]
fn removed_key_never_returns() {
    let mut f = Fixture::new();
    let (c, x) = (device("C"), device("X"));
    let h = f.heads();
    f.add(signed_add(&f.a.0, &h, &c.1, 2));
    let h = f.heads();
    f.add(signed_add(&f.a.0, &h, &x.1, 3));
    let h = f.heads();
    f.add(sign(&f.b.0, &h, Some(id(&x.1)), Payload::Remove, 4));
    let h = f.heads();
    let again = f.add(signed_add(&c.0, &h, &x.1, 5));
    let state = f.state();
    assert!(state.counted.contains(&again));
    assert!(!state.members.contains_key(&id(&x.1)));
    assert!(state.removed.contains(&id(&x.1)));
}

#[test]
fn concurrent_adds_past_32_drop_highest_hash() {
    let mut f = Fixture::new();
    for n in 0..28 {
        let (_, card) = device(&format!("M{n}"));
        let h = f.heads();
        f.add(signed_add(&f.a.0, &h, &card, 2 + n));
    }
    assert_eq!(f.state().members.len(), 30);
    let h = f.heads();
    let mut late: Vec<(EntryHash, DeviceId)> = (0..4)
        .map(|n| {
            let (_, card) = device(&format!("L{n}"));
            (f.add(signed_add(&f.b.0, &h, &card, 50)), id(&card))
        })
        .collect();
    late.sort();
    let state = f.state();
    assert_eq!(state.members.len(), MAX_MEMBERS);
    assert!(state.members.contains_key(&late[0].1) && state.members.contains_key(&late[1].1));
    assert_eq!(
        state.full,
        BTreeSet::from([late[2].1.clone(), late[3].1.clone()])
    );
    assert!(!state.counted.contains(&late[2].0) && !state.counted.contains(&late[3].0));
}

#[test]
fn names_newest_at_then_lower_hash() {
    let mut f = Fixture::new();
    let a = f.a.0.device_id();
    let rename = |key: &DeviceKey, h: &[EntryHash], name: &str, at| {
        sign(
            key,
            h,
            Some(key.device_id()),
            Payload::RenameDevice { name: name.into() },
            at,
        )
    };
    let h = f.heads();
    f.add(rename(&f.a.0, &h, "Seven", 7));
    f.add(rename(&f.a.0, &h, "Five", 5));
    assert_eq!(f.state().members[&a].name, "Seven");
    let h = f.heads();
    let one = f.add(rename(&f.a.0, &h, "One", 20));
    let two = f.add(rename(&f.a.0, &h, "Two", 20));
    let expected = if one < two { "One" } else { "Two" };
    assert_eq!(f.state().members[&a].name, expected);
}

#[test]
fn rename_device_by_another_device_is_ignored() {
    let mut f = Fixture::new();
    let h = f.heads();
    let entry = f.add(sign(
        &f.b.0,
        &h,
        Some(f.a.0.device_id()),
        Payload::RenameDevice {
            name: "Stolen".into(),
        },
        9,
    ));
    let state = f.state();
    assert_eq!(state.members[&f.a.0.device_id()].name, "A");
    assert!(!state.counted.contains(&entry));
}

#[test]
fn sync_missing_sends_only_what_the_other_lacks() {
    let mut f = Fixture::new();
    let mut theirs = f.entries.clone();
    let (c, d) = (device("C"), device("D"));
    let h = f.heads();
    let e2 = f.add(signed_add(&f.a.0, &h, &c.1, 2));
    let h = f.heads();
    let e3 = f.add(signed_add(&f.a.0, &h, &d.1, 3));
    assert_ne!(digest(&f.entries), digest(&theirs));
    let known: Vec<EntryHash> = theirs.keys().cloned().collect();
    let sent = missing(&f.entries, &known);
    let mut hashes: Vec<EntryHash> = sent.iter().map(Entry::hash).collect();
    hashes.sort();
    let mut expected = vec![e2, e3];
    expected.sort();
    assert_eq!(hashes, expected);
    assert_eq!(merge(&mut theirs, sent).unwrap(), 2);
    assert_eq!(digest(&f.entries), digest(&theirs));
}

#[test]
fn merge_refuses_past_max_entries() {
    let (key, _) = device("A");
    let entries: Vec<Entry> = (0..=MAX_ENTRIES as u64)
        .map(|at| {
            sign(
                &key,
                &[],
                None,
                Payload::RenameGroup { name: "N".into() },
                at,
            )
        })
        .collect();
    let mut map = BTreeMap::new();
    assert!(merge(&mut map, entries).is_err());
    assert_eq!(map.len(), MAX_ENTRIES);
}

#[test]
fn group_file_round_trips_private() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new();
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("group");
    let me = f.a.0.device_id();
    assert_eq!(
        GroupFile::load(&dir, &me).unwrap(),
        GroupFile::alone(me.clone())
    );
    let file = GroupFile {
        version: 1,
        group: Some(GroupInfo {
            id: G.into(),
            name: "Home".into(),
        }),
        me: me.clone(),
        entries: f.entries.values().cloned().collect(),
    };
    file.save(&dir).unwrap();
    assert_eq!(GroupFile::load(&dir, &me).unwrap(), file);
    let path = dir.join("group.json");
    let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&path), 0o600);
    assert_eq!(mode(&dir), 0o700);

    let linked = root.path().join("linked");
    std::fs::create_dir(&linked).unwrap();
    std::fs::set_permissions(&linked, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::os::unix::fs::symlink(&path, linked.join("group.json")).unwrap();
    assert!(GroupFile::load(&linked, &me).is_err());

    let text =
        std::fs::read_to_string(&path)
            .unwrap()
            .replacen("\"version\":1", "\"version\":2", 1);
    assert!(text.contains("\"version\":2"));
    std::fs::write(&path, text).unwrap();
    assert!(GroupFile::load(&dir, &me).is_err());
}

#[test]
fn stranger_create_for_known_group_id_is_ignored() {
    let mut f = Fixture::new();
    let before = f.state();
    let stranger = device("S");
    // A stranger who knows the group id signs its own create and an entry under that id.
    let create = sign(
        &stranger.0,
        &[],
        None,
        Payload::Create {
            founders: [stranger.1.clone(), f.a.1.clone()],
            group_name: "Taken".into(),
        },
        0,
    );
    let other = create.hash();
    f.add(create);
    f.add(sign(
        &stranger.0,
        &[other],
        None,
        Payload::RenameGroup {
            name: "Taken".into(),
        },
        99,
    ));
    assert_eq!(f.state(), before);
    // A create that names a group id is malformed.
    let mut tagged = sign(
        &f.b.0,
        &[],
        None,
        Payload::Create {
            founders: [f.a.1.clone(), f.b.1.clone()],
            group_name: "Home".into(),
        },
        1,
    );
    tagged.body.group = group();
    let mut map = BTreeMap::new();
    assert_eq!(merge(&mut map, vec![tagged]).unwrap(), 0);
}

#[test]
fn malleated_signature_does_not_create_a_second_entry() {
    let f = Fixture::new();
    let h = f.heads();
    let c = device("C");
    let first = signed_add(&f.a.0, &h, &c.1, 2);
    // ECDSA signs with a random nonce: a second valid signature over the same body.
    let second = Entry::sign(first.body.clone(), &f.a.0).unwrap();
    assert_ne!(first.sig, second.sig);
    assert!(second.verify(&f.a.1.certificate));
    assert_eq!(first.hash(), second.hash());
    let mut entries = f.entries.clone();
    assert_eq!(merge(&mut entries, vec![first.clone(), second]).unwrap(), 1);
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[&first.hash()], first);

    // A broken copy that arrives first gives way to the one that verifies.
    let mut broken = first.clone();
    broken.sig[8] ^= 1;
    let mut entries = f.entries.clone();
    merge(&mut entries, vec![broken, first.clone()]).unwrap();
    assert_eq!(entries[&first.hash()], first);
    assert!(derive(&group(), &entries).members.contains_key(&id(&c.1)));
}

#[test]
fn left_device_cannot_remove_others() {
    let mut f = Fixture::new();
    let c = device("C");
    let h = f.heads();
    f.add(signed_add(&f.b.0, &h, &c.1, 2));
    let h = f.heads();
    let leave = f.add(sign(&f.a.0, &h, Some(f.a.0.device_id()), Payload::Leave, 3));
    let removal = f.add(sign(&f.a.0, &[leave], Some(id(&c.1)), Payload::Remove, 4));
    let state = f.state();
    assert!(!state.counted.contains(&removal));
    assert!(state.members.contains_key(&id(&c.1)));
    assert_eq!(state.removed, BTreeSet::from([f.a.0.device_id()]));
}

#[test]
fn names_refuse_control_and_bidi_characters() {
    let (key, _) = device("A");
    let named = |name: &str| {
        sign(
            &key,
            &[],
            None,
            Payload::RenameGroup { name: name.into() },
            1,
        )
    };
    assert!(named("Den").names_ok());
    for bad in ["a\nb", "a\u{7}b", "a\u{202E}b", "a\u{2066}b", "a\u{2069}b"] {
        assert!(!named(bad).names_ok(), "{bad:?}");
    }
    let mut map = BTreeMap::new();
    assert_eq!(merge(&mut map, vec![named("a\u{202A}b")]).unwrap(), 0);
}

#[test]
fn reach_key_is_the_create_signature_hash_and_differs_per_group() {
    let one = Fixture::new();
    let key = reach_key(&group(), &one.entries).unwrap();
    let mut hash = Sha256::new();
    hash.update(b"mygs-reach-key-v1\0");
    hash.update(&one.entries[&group()].sig);
    assert_eq!(key, <[u8; 32]>::from(hash.finalize()));
    let two = Fixture::new();
    assert_ne!(Some(key), reach_key(&group(), &two.entries));
    assert_eq!(reach_key(&"0".repeat(64), &two.entries), None);
}

/// Colours tell devices of one kind apart. They come from the record, so all agree, and nobody's
/// changes when another device joins or goes.
#[test]
fn a_device_keeps_its_color_while_others_join_and_go() {
    let mut f = Fixture::new();
    let (a, b) = (id(&f.a.1), id(&f.b.1));
    let (c, d) = (device("C"), device("D"));
    let phone = DeviceKey::from_identity(&ServerIdentity::generate().unwrap()).unwrap();
    let phone = phone.card("P", DeviceKind::Phone);
    let color = |f: &Fixture, id: &DeviceId| f.state().color(id);
    let [first, second, third, ..] = DEVICE_COLORS;
    assert_eq!((color(&f, &a), color(&f, &b)), (Some(first), Some(second)));
    let h = f.heads();
    f.add(signed_add(&f.a.0, &h, &phone, 2));
    assert_eq!(color(&f, &id(&phone)), None, "the only phone needs none");
    let h = f.heads();
    f.add(signed_add(&f.a.0, &h, &c.1, 3));
    assert_eq!(color(&f, &id(&c.1)), Some(third));
    let h = f.heads();
    f.add(sign(&f.a.0, &h, Some(b.clone()), Payload::Remove, 4));
    assert_eq!(color(&f, &a), Some(first));
    assert_eq!(
        color(&f, &id(&c.1)),
        Some(third),
        "it stays when another goes"
    );
    let h = f.heads();
    f.add(signed_add(&f.a.0, &h, &d.1, 5));
    assert_eq!(
        color(&f, &id(&d.1)),
        Some(second),
        "the free one is used again"
    );
    assert_eq!(color(&f, &id(&c.1)), Some(third));
}

#[test]
fn devices_added_apart_get_different_colors_that_all_agree_on() {
    let mut f = Fixture::new();
    let (c, d) = (device("C"), device("D"));
    let h = f.heads();
    let by_a = signed_add(&f.a.0, &h, &c.1, 2);
    let by_b = signed_add(&f.b.0, &h, &d.1, 2);
    let mut other = f.entries.clone();
    f.add(by_a.clone());
    f.add(by_b.clone());
    merge(&mut other, vec![by_b]).unwrap();
    merge(&mut other, vec![by_a]).unwrap();
    let state = f.state();
    assert_eq!(state, derive(&group(), &other));
    let colors: BTreeSet<_> = state
        .members
        .keys()
        .filter_map(|m| state.color(m))
        .collect();
    assert_eq!(colors.len(), 4);
}
