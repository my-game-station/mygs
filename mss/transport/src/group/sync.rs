use super::*;

/// One hash over the set of entry hashes, so two devices see at once whether they differ.
pub fn digest(entries: &BTreeMap<EntryHash, Entry>) -> String {
    let mut hasher = Sha256::new();
    for hash in entries.keys() {
        hasher.update(hash.as_bytes());
        hasher.update(b"\n");
    }
    to_hex(&hasher.finalize())
}

/// The entries `have` holds that `theirs` lacks.
pub fn missing(have: &BTreeMap<EntryHash, Entry>, theirs: &[EntryHash]) -> Vec<Entry> {
    let theirs: BTreeSet<&str> = theirs.iter().map(String::as_str).collect();
    have.iter()
        .filter(|(hash, _)| !theirs.contains(hash.as_str()))
        .map(|(_, entry)| entry.clone())
        .collect()
}

/// Add the new well-formed entries, keyed by their hash; returns how many were added. Two
/// entries with one body share a hash: the held one stays unless only the new one verifies.
/// Past `MAX_ENTRIES` only `remove` and `leave` are kept (up to `MAX_HELD`); the others are
/// skipped and the merge reports it once the rest of the batch is in.
pub fn merge(entries: &mut BTreeMap<EntryHash, Entry>, incoming: Vec<Entry>) -> Result<usize> {
    let mut added = 0;
    let mut skipped = 0;
    for entry in incoming {
        if !entry.well_formed() {
            continue;
        }
        let hash = entry.hash();
        if let Some(held) = entries.get(&hash) {
            if let Some(certificate) = author_certificate(entries, &entry.body.author)
                && !held.verify(&certificate)
                && entry.verify(&certificate)
            {
                entries.insert(hash, entry);
            }
            continue;
        }
        let removal = matches!(entry.body.payload, Payload::Remove | Payload::Leave);
        if entries.len() >= if removal { MAX_HELD } else { MAX_ENTRIES } {
            skipped += 1;
            continue;
        }
        entries.insert(hash, entry);
        added += 1;
    }
    anyhow::ensure!(skipped == 0, "group has too many entries");
    Ok(added)
}

/// The author's certificate from any card the entries carry (a device id is its hash).
fn author_certificate(entries: &BTreeMap<EntryHash, Entry>, author: &str) -> Option<Vec<u8>> {
    entries.values().find_map(|entry| {
        let cards: &[DeviceCard] = match &entry.body.payload {
            Payload::Create { founders, .. } => founders,
            Payload::Add { device } => std::slice::from_ref(device),
            _ => &[],
        };
        cards
            .iter()
            .find(|card| device_id_of(&card.certificate) == author)
            .map(|card| card.certificate.clone())
    })
}
