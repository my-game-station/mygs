//! The derive rules. Every device applies them to the same set and
//! gets the same state, whatever order the entries arrived in.
use super::*;
use std::collections::HashMap;

struct Node<'a> {
    hash: &'a str,
    entry: &'a Entry,
    parents: Vec<usize>,
    depth: u32,
    /// Bit set of ancestor positions.
    ancestors: Vec<u64>,
}
impl Node<'_> {
    fn has_ancestor(&self, j: usize) -> bool {
        self.ancestors[j / 64] & (1 << (j % 64)) != 0
    }
    fn author(&self) -> &str {
        &self.entry.body.author
    }
    fn subject(&self) -> Option<&str> {
        self.entry.body.subject.as_deref()
    }
    fn is_remove(&self) -> bool {
        matches!(self.entry.body.payload, Payload::Remove)
    }
    fn is_leave(&self) -> bool {
        matches!(self.entry.body.payload, Payload::Leave)
    }
}

/// Rules 1 and 2: the well-formed set `W` in Kahn order, ties to the lower hash. Entries with a
/// missing parent, and their descendants, wait outside it.
fn order<'a>(group: &GroupId, entries: &'a BTreeMap<EntryHash, Entry>) -> Vec<Node<'a>> {
    let candidates: Vec<(&str, &Entry)> = entries
        .iter()
        .filter(|(h, e)| (e.body.group == *group || *h == group) && e.names_ok())
        .map(|(h, e)| (h.as_str(), e))
        .collect();
    let index: HashMap<&str, usize> = candidates
        .iter()
        .enumerate()
        .map(|(i, (h, _))| (*h, i))
        .collect();
    let mut children = vec![Vec::new(); candidates.len()];
    let mut waiting = vec![0usize; candidates.len()];
    let mut parents = Vec::with_capacity(candidates.len());
    for (i, (_, entry)) in candidates.iter().enumerate() {
        let unique: BTreeSet<&str> = entry.body.parents.iter().map(String::as_str).collect();
        let mut known = Vec::new();
        for parent in unique {
            // A missing parent is never released: this entry and its descendants wait.
            waiting[i] += 1;
            if let Some(&p) = index.get(parent) {
                children[p].push(i);
                known.push(p);
            }
        }
        parents.push(known);
    }
    // Candidates are in hash order, so the lowest index is the lowest hash.
    let mut ready: BTreeSet<usize> = (0..candidates.len()).filter(|&i| waiting[i] == 0).collect();
    let mut position = vec![usize::MAX; candidates.len()];
    let mut nodes: Vec<Node> = Vec::new();
    while let Some(i) = ready.pop_first() {
        position[i] = nodes.len();
        for &c in &children[i] {
            waiting[c] -= 1;
            if waiting[c] == 0 {
                ready.insert(c);
            }
        }
        let (hash, entry) = candidates[i];
        nodes.push(Node {
            hash,
            entry,
            parents: parents[i].iter().map(|&p| position[p]).collect(),
            depth: 0,
            ancestors: Vec::new(),
        });
    }
    let words = nodes.len().div_ceil(64);
    for i in 0..nodes.len() {
        let mut ancestors = vec![0u64; words];
        let mut depth = 0;
        for &p in &nodes[i].parents {
            for (word, theirs) in ancestors.iter_mut().zip(&nodes[p].ancestors) {
                *word |= theirs;
            }
            ancestors[p / 64] |= 1 << (p % 64);
            depth = depth.max(nodes[p].depth + 1);
        }
        nodes[i].ancestors = ancestors;
        nodes[i].depth = match nodes[i].entry.body.payload {
            Payload::Create { .. } => 0,
            _ => depth.max(1),
        };
    }
    nodes
}

/// The group's reach key: SHA-256 of `mygs-reach-key-v1\0` and the signature of the counted
/// `create` (the entry whose hash is the group id). Outsiders never see entries, so they
/// cannot compute it. `None` when `create` is not among `entries`.
pub fn reach_key(group: &GroupId, entries: &BTreeMap<EntryHash, Entry>) -> Option<[u8; 32]> {
    let create = entries.get(group)?;
    matches!(create.body.payload, Payload::Create { .. }).then(|| {
        let mut hash = sha2::Sha256::new();
        hash.update(b"mygs-reach-key-v1\0");
        hash.update(&create.sig);
        hash.finalize().into()
    })
}

pub fn derive(group: &GroupId, entries: &BTreeMap<EntryHash, Entry>) -> GroupState {
    let nodes = order(group, entries);
    let n = nodes.len();

    // Rule 3: the group id is the hash of its `create`, so exactly one can count.
    let Some((create, founders, group_name)) = nodes
        .iter()
        .position(|node| node.hash == group.as_str())
        .and_then(|i| {
            let node = &nodes[i];
            match &node.entry.body.payload {
                Payload::Create {
                    founders,
                    group_name,
                } if node.entry.body.parents.is_empty()
                    && node.entry.body.group.is_empty()
                    && founders.iter().any(|card| {
                        device_id_of(&card.certificate) == node.author()
                            && node.entry.verify(&card.certificate)
                    }) =>
                {
                    Some((i, founders, group_name))
                }
                _ => None,
            }
        })
    else {
        return GroupState::default();
    };
    let founder_ids: Vec<DeviceId> = founders
        .iter()
        .map(|card| device_id_of(&card.certificate))
        .collect();

    // Certificates by device id, from every card in `W` (the id is the certificate's hash).
    let mut certificates: HashMap<DeviceId, &[u8]> = founder_ids
        .iter()
        .cloned()
        .zip(founders.iter().map(|card| card.certificate.as_slice()))
        .collect();
    let mut adds_of: HashMap<&str, Vec<usize>> = HashMap::new();
    let mut static_ok = vec![false; n];
    for (i, node) in nodes.iter().enumerate() {
        static_ok[i] = match &node.entry.body.payload {
            Payload::Create { .. } => i == create,
            Payload::Add { device } => {
                let id = device_id_of(&device.certificate);
                let ok = node.subject() == Some(id.as_str());
                if ok {
                    adds_of.entry(node.subject().unwrap()).or_default().push(i);
                    certificates
                        .entry(id)
                        .or_insert(device.certificate.as_slice());
                }
                ok
            }
            Payload::Remove => node.subject().is_some(),
            Payload::Leave | Payload::RenameDevice { .. } => node.subject() == Some(node.author()),
            Payload::RenameGroup { .. } => true,
        };
    }
    let signed: Vec<bool> = nodes
        .iter()
        .map(|node| {
            certificates
                .get(node.author())
                .is_some_and(|certificate| node.entry.verify(certificate))
        })
        .collect();
    // Admitted in the entry's past: a founder below the counted `create`, or the subject of a
    // counted `add` that is an ancestor.
    let admitted = |i: usize, v: &[bool]| {
        let node = &nodes[i];
        let author = node.author();
        (founder_ids.iter().any(|f| f == author) && (i == create || node.has_ancestor(create)))
            || adds_of
                .get(author)
                .is_some_and(|adds| adds.iter().any(|&j| v[j] && node.has_ancestor(j)))
    };

    // Rule 4.
    let mut v = vec![false; n];
    for i in 0..n {
        v[i] = static_ok[i] && signed[i] && admitted(i, &v);
    }
    let removed_set = |v: &[bool]| -> BTreeSet<DeviceId> {
        (0..n)
            .filter(|&i| v[i])
            .filter_map(|i| {
                let node = &nodes[i];
                if node.is_remove() {
                    node.subject().map(str::to_owned)
                } else if node.is_leave() {
                    Some(node.author().to_owned())
                } else {
                    None
                }
            })
            .collect()
    };
    // Whether `i` is an ancestor of a counted exit of `author`: a `remove` of it or its `leave`.
    let seen_before_exit = |i: usize, author: &str, v: &[bool]| {
        (0..n).any(|k| {
            let exit = &nodes[k];
            v[k] && exit.has_ancestor(i)
                && ((exit.is_remove() && exit.subject() == Some(author))
                    || (exit.is_leave() && exit.author() == author))
        })
    };
    let mut full = BTreeSet::new();
    loop {
        let before = v.clone();
        let r0 = removed_set(&v);
        let snapshot = v.clone();
        for i in 0..n {
            let author = nodes[i].author();
            if v[i]
                && nodes[i].is_remove()
                && r0.contains(author)
                && !seen_before_exit(i, author, &snapshot)
            {
                v[i] = false;
            }
        }
        let removed = removed_set(&v);
        let snapshot = v.clone();
        for i in 0..n {
            let node = &nodes[i];
            if v[i]
                && !node.is_remove()
                && !node.is_leave()
                && removed.contains(node.author())
                && !seen_before_exit(i, node.author(), &snapshot)
            {
                v[i] = false;
            }
        }
        // The cap.
        let founders_in = founder_ids.iter().filter(|f| !removed.contains(*f)).count();
        let adds: Vec<usize> = (0..n)
            .filter(|&i| v[i] && matches!(nodes[i].entry.body.payload, Payload::Add { .. }))
            .filter(|&i| {
                let subject = nodes[i].subject().unwrap_or_default();
                !removed.contains(subject) && !founder_ids.iter().any(|f| f == subject)
            })
            .collect();
        let subjects: BTreeSet<&str> = adds.iter().filter_map(|&i| nodes[i].subject()).collect();
        if founders_in + subjects.len() > MAX_MEMBERS {
            let mut sorted = adds;
            sorted.sort_by_key(|&i| (nodes[i].depth, nodes[i].hash));
            let slots = MAX_MEMBERS.saturating_sub(founders_in);
            let mut kept = BTreeSet::new();
            for i in sorted {
                let subject = nodes[i].subject().unwrap_or_default();
                if kept.contains(subject) {
                    continue;
                }
                if kept.len() < slots {
                    kept.insert(subject);
                } else {
                    v[i] = false;
                    full.insert(subject.to_owned());
                }
            }
        }
        for i in 0..n {
            if v[i] && !admitted(i, &v) {
                v[i] = false;
            }
        }
        if v == before {
            break;
        }
    }

    // Rule 5: members, with certificate and kind from the admitting entry.
    let removed = removed_set(&v);
    let mut members = BTreeMap::new();
    for (card, id) in founders.iter().zip(&founder_ids) {
        if !removed.contains(id) {
            members.insert(id.clone(), member(card));
        }
    }
    for i in (0..n).filter(|&i| v[i]) {
        if let (Payload::Add { device }, Some(subject)) =
            (&nodes[i].entry.body.payload, nodes[i].subject())
            && !removed.contains(subject)
        {
            members
                .entry(subject.to_owned())
                .or_insert_with(|| member(device));
        }
    }
    // Slots, in the order of the record: who joins takes the lowest one that is free among the
    // devices of its kind, who goes frees its own.
    let mut taken: BTreeMap<DeviceId, (DeviceKind, usize)> = BTreeMap::new();
    let seat = |taken: &mut BTreeMap<DeviceId, (DeviceKind, usize)>, card: &DeviceCard| {
        let id = device_id_of(&card.certificate);
        if !taken.contains_key(&id) {
            let used = |slot| taken.values().any(|held| *held == (card.kind, slot));
            let slot = (0..).find(|slot| !used(*slot)).unwrap_or_default();
            taken.insert(id, (card.kind, slot));
        }
    };
    for i in (0..n).filter(|&i| v[i]) {
        let node = &nodes[i];
        match &node.entry.body.payload {
            Payload::Create { founders, .. } => {
                founders.iter().for_each(|card| seat(&mut taken, card));
            }
            Payload::Add { device } => seat(&mut taken, device),
            Payload::Remove | Payload::Leave => {
                node.subject().and_then(|subject| taken.remove(subject));
            }
            Payload::RenameGroup { .. } | Payload::RenameDevice { .. } => {}
        }
    }
    for (id, member) in &mut members {
        member.slot = taken.get(id).map_or(0, |(_, slot)| *slot);
    }
    // Rule 6: the newest `at` wins, ties to the lower hash.
    let newest = |pick: &dyn Fn(&Node) -> Option<(String, String)>| {
        let mut best: BTreeMap<String, (u64, std::cmp::Reverse<&str>, String)> = BTreeMap::new();
        for i in (0..n).filter(|&i| v[i]) {
            if let Some((key, name)) = pick(&nodes[i]) {
                let rank = (
                    nodes[i].entry.body.at,
                    std::cmp::Reverse(nodes[i].hash),
                    name,
                );
                if best.get(&key).is_none_or(|b| (b.0, b.1) < (rank.0, rank.1)) {
                    best.insert(key, rank);
                }
            }
        }
        best
    };
    for (id, (_, _, name)) in newest(&|node| match &node.entry.body.payload {
        Payload::RenameDevice { name } => Some((node.author().to_owned(), name.clone())),
        _ => None,
    }) {
        if let Some(member) = members.get_mut(&id) {
            member.name = name;
        }
    }
    let name = newest(&|node| match &node.entry.body.payload {
        Payload::RenameGroup { name } => Some((String::new(), name.clone())),
        _ => None,
    })
    .remove("")
    .map_or_else(|| group_name.clone(), |(_, _, name)| name);

    // Rule 7.
    let mut is_parent = vec![false; n];
    for node in &nodes {
        for &p in &node.parents {
            is_parent[p] = true;
        }
    }
    let mut heads: Vec<EntryHash> = (0..n)
        .filter(|&i| !is_parent[i])
        .map(|i| nodes[i].hash.to_owned())
        .collect();
    heads.sort();
    GroupState {
        name,
        members,
        removed,
        full,
        heads,
        counted: (0..n)
            .filter(|&i| v[i])
            .map(|i| nodes[i].hash.to_owned())
            .collect(),
    }
}

fn member(card: &DeviceCard) -> Member {
    Member {
        certificate: card.certificate.clone(),
        name: card.name.clone(),
        kind: card.kind,
        slot: 0,
    }
}
