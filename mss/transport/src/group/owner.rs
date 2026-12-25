//! A device's copy of the trusted group: `group/group.json` and `group/reach-hints.json`
//! under its profile, with the identity key in `identity/identity.json`. Entries enter only
//! from this device's own signing, an approved join (`adopt`) or sync with a connection
//! (`accept`, see `link`). The desktop host and the Android app both own one.
use super::ended::Ended;
use super::station::now_ms;
use super::{
    DeviceCard, DeviceId, DeviceKey, Entry, EntryBody, EntryHash, GroupFile, GroupId, GroupInfo,
    GroupState, MAX_HELD, Member, Payload, derive, device_id_of, digest, merge, missing,
};
use crate::ServerIdentity;
use crate::reach_hints::{ReachHints, Reported};
use anyhow::{Context, Result, ensure};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

/// The folder under the profile that holds `group.json`.
pub const DIRECTORY: &str = "group";
/// Renames one author may have held (R12); no person renames this often. Adds and removes
/// have the same cap each, so a member cannot fill the store with entries that count.
pub const MAX_RENAMES: usize = 64;

pub fn lock(group: &std::sync::Mutex<GroupOwner>) -> std::sync::MutexGuard<'_, GroupOwner> {
    group.lock().unwrap_or_else(|e| e.into_inner())
}

pub struct GroupOwner {
    file: GroupFile,
    entries: BTreeMap<EntryHash, Entry>,
    state: GroupState,
    key: DeviceKey,
    identity: ServerIdentity,
    hints: ReachHints,
    /// Removals signed in groups that ended here.
    ended: Ended,
    /// The last write of `group.json` failed: memory is ahead of the disk.
    unsaved: bool,
    directory: PathBuf,
    identity_directory: PathBuf,
}

/// What an `accept` changed.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Changed {
    /// Members removed (or gone) by these entries: their connections close.
    pub removed_now: Vec<DeviceId>,
    /// This device's counted `remove`: the caller makes it alone with a new key.
    pub me_removed: Option<Entry>,
    /// Every other member left: this device is alone again.
    pub ended: bool,
    /// The member list changed (a join, a rename, a removal): device records follow it.
    pub members: bool,
}

impl GroupOwner {
    /// Loads `group/group.json` (missing is alone).
    pub fn open(profile: &Path, identity: &ServerIdentity) -> Result<GroupOwner> {
        let key = DeviceKey::from_identity(identity)?;
        let me = key.device_id();
        let directory = profile.join(DIRECTORY);
        let mut unsaved = false;
        let file = match GroupFile::load(&directory, &me) {
            Ok(file) => file,
            // The old key's group: `become_alone(true)` stopped between its two writes, or the
            // key was lost or replaced. Without it the daemon finds this device alone too; it
            // is kept because the right key may come back.
            Err(error) if error.to_string().contains("another device key") => {
                let kept = format!("group.json.old-key-{}", now_ms());
                match std::fs::rename(directory.join("group.json"), directory.join(&kept)) {
                    Ok(()) => super::log::line(&format!(
                        "the group belongs to another device key: alone, its file kept as {kept}"
                    )),
                    // Replaced instead: the daemon could not read it.
                    Err(error) => {
                        super::log::line(&format!("old group not set aside: {error}"));
                        unsaved = true;
                    }
                }
                GroupFile::alone(me)
            }
            Err(error) => return Err(error),
        };
        let entries = file.entries.iter().map(|e| (e.hash(), e.clone())).collect();
        let mut group = GroupOwner {
            file,
            entries,
            state: GroupState::default(),
            key,
            identity: identity.clone(),
            hints: ReachHints::load(&directory)?,
            ended: Ended::load(&directory, now_ms()),
            unsaved,
            identity_directory: profile.join("identity"),
            directory,
        };
        group.derive();
        // A removal saved but not finished (a stop or failed write in `become_alone`): the
        // removed key never serves again.
        if group.file.group.is_some() && !group.is_member(&group.me()) {
            group.become_alone(true)?;
        }
        group.settle();
        Ok(group)
    }

    pub fn me(&self) -> DeviceId {
        self.key.device_id()
    }
    pub fn identity(&self) -> &ServerIdentity {
        &self.identity
    }
    /// This device's card: its certificate with `name` and `kind`.
    pub fn card(&self, name: &str, kind: super::DeviceKind) -> DeviceCard {
        self.key.card(name, kind)
    }
    /// `group/` in the streaming profile.
    pub fn directory(&self) -> &Path {
        &self.directory
    }
    pub fn info(&self) -> Option<&GroupInfo> {
        self.file.group.as_ref()
    }
    pub fn group_id(&self) -> Option<&GroupId> {
        self.info().map(|info| &info.id)
    }
    pub fn state(&self) -> &GroupState {
        &self.state
    }
    pub fn hints(&self) -> &ReachHints {
        &self.hints
    }
    pub fn is_member(&self, id: &DeviceId) -> bool {
        self.state.members.contains_key(id)
    }
    /// This device itself, alone or in a group, or a current member.
    pub fn is_authorized(&self, id: &DeviceId) -> bool {
        *id == self.me() || self.is_member(id)
    }
    pub fn member(&self, id: &DeviceId) -> Option<&Member> {
        self.state.members.get(id)
    }
    /// The key that names this group's members on the LAN (`reach::Hints::reach_key`).
    pub fn reach_key(&self) -> Option<[u8; 32]> {
        self.group_id()
            .and_then(|id| super::reach_key(id, &self.entries))
    }
    pub fn holds(&self, hash: &EntryHash) -> bool {
        self.entries.contains_key(hash)
    }
    /// Whether every change so far is on disk, after another try when the last write failed.
    pub fn settle(&mut self) -> bool {
        if self.unsaved
            && let Err(error) = self.save()
        {
            super::log::line(&format!("group not saved: {error:#}"));
        }
        !self.unsaved
    }
    pub fn digest(&self) -> String {
        digest(&self.entries)
    }
    pub fn hashes(&self) -> Vec<EntryHash> {
        self.entries.keys().cloned().collect()
    }
    /// The entries this device holds that `theirs` lacks.
    pub fn missing(&self, theirs: &[EntryHash]) -> Vec<Entry> {
        missing(&self.entries, theirs)
    }

    /// The counted `remove` of `id`, or its `leave`.
    pub fn removal_of(&self, id: &DeviceId) -> Option<Entry> {
        self.state
            .counted
            .iter()
            .filter_map(|hash| self.entries.get(hash))
            .find(|entry| match entry.body.payload {
                Payload::Remove => entry.body.subject.as_ref() == Some(id),
                Payload::Leave => entry.body.author == *id,
                _ => false,
            })
            .cloned()
    }

    /// The `remove` of `id` in a group that ended here within 30 days, and its past: the
    /// device may still hold that group.
    pub fn ended_removal_of(&self, id: &DeviceId) -> Option<(Vec<Entry>, Entry)> {
        self.ended.removal_of(id, now_ms())
    }

    fn my_removal(&self) -> Option<Entry> {
        let me = self.me();
        (self.state.removed.contains(&me))
            .then(|| self.removal_of(&me))
            .flatten()
    }

    /// Sign an entry on the current heads and keep it. A `create` makes this device's group
    /// (its id is the entry's hash); any other entry needs one.
    /// When it cannot be written nothing is signed, so it can be tried again.
    /// A rename is dated after the newest one of the same name it follows, so a device with a
    /// fast clock cannot make its name win over later ones.
    pub fn sign(&mut self, subject: Option<DeviceId>, payload: Payload, at: u64) -> Result<Entry> {
        let at = self
            .newest_rename(&payload)
            .map_or(at, |newest| at.max(newest.saturating_add(1)));
        let create = match &payload {
            Payload::Create { group_name, .. } => Some(group_name.clone()),
            _ => None,
        };
        let group = match &create {
            Some(_) => {
                ensure!(self.file.group.is_none(), "already in a group");
                String::new()
            }
            None => self.group_id().context("not in a group")?.clone(),
        };
        let parents = if create.is_some() {
            Vec::new()
        } else {
            self.state.heads.clone()
        };
        let entry = Entry::sign(
            EntryBody {
                group,
                subject,
                payload,
                author: self.me(),
                parents,
                at,
            },
            &self.key,
        )?;
        if let Some(k) = kind(&entry) {
            let me = self.me();
            let held = self
                .entries
                .values()
                .filter(|e| e.body.author == me && kind(e) == Some(k))
                .count();
            ensure!(
                held < MAX_RENAMES,
                "this device has signed too many of these"
            );
        }
        let before = (self.entries.clone(), self.file.group.clone(), self.unsaved);
        let hints = self.hints.clone();
        if let Some(name) = create {
            self.file.group = Some(GroupInfo {
                id: entry.hash(),
                name,
            });
        }
        let kept = merge(&mut self.entries, vec![entry.clone()]).and_then(|_| {
            self.derive();
            self.save()
        });
        if let Err(error) = kept {
            (self.entries, self.file.group, self.unsaved) = before;
            // A `remove` dropped the member's, maybe on disk too.
            if self.hints != hints {
                self.hints = hints;
                let _ = self.hints.save(&self.directory);
            }
            self.derive();
            return Err(error);
        }
        Ok(entry)
    }

    /// When the newest counted rename of what `payload` renames (the group, or this device) was
    /// signed. `None` when `payload` is no rename or none counts.
    fn newest_rename(&self, payload: &Payload) -> Option<u64> {
        let me = self.me();
        self.state
            .counted
            .iter()
            .filter_map(|hash| self.entries.get(hash))
            .filter(|e| match (payload, &e.body.payload) {
                (Payload::RenameGroup { .. }, Payload::RenameGroup { .. }) => true,
                (Payload::RenameDevice { .. }, Payload::RenameDevice { .. }) => e.body.author == me,
                _ => false,
            })
            .map(|e| e.body.at)
            .max()
    }

    /// Sign an entry on the current heads without keeping it: a join approval that another
    /// member may already have settled. `accept` keeps it once it is granted.
    pub fn draft(&self, subject: Option<DeviceId>, payload: Payload, at: u64) -> Result<Entry> {
        ensure!(
            !matches!(payload, Payload::Create { .. }),
            "a create is signed with sign"
        );
        let group = self.group_id().context("not in a group")?.clone();
        Entry::sign(
            EntryBody {
                group,
                subject,
                payload,
                author: self.me(),
                parents: self.state.heads.clone(),
                at,
            },
            &self.key,
        )
    }

    /// Every held entry in `entry`'s past (its parents, theirs, and so on), so a device that
    /// is behind can count it (R12).
    pub fn past_of(&self, entry: &Entry) -> Vec<Entry> {
        past_of(&self.entries, entry)
    }

    /// Take the entries of the group this device was approved into (a join grant). The group
    /// is the one whose `create` the entries carry; this device must be a member of it.
    pub fn adopt(&mut self, entries: Vec<Entry>) -> Result<()> {
        ensure!(self.file.group.is_none(), "already in a group");
        let create = entries
            .iter()
            .find(|e| matches!(e.body.payload, Payload::Create { .. }) && e.body.group.is_empty())
            .context("the entries carry no group")?
            .clone();
        let mut held = BTreeMap::new();
        merge(&mut held, entries)?;
        let id = create.hash();
        let state = derive(&id, &held);
        ensure!(
            state.members.contains_key(&self.me()),
            "this device is not in that group"
        );
        self.file.group = Some(GroupInfo {
            id,
            name: state.name.clone(),
        });
        self.entries = held;
        self.derive();
        // The others already list this device, so it is in the group even when that is not saved.
        self.unsaved = true;
        self.settle();
        Ok(())
    }

    /// Merge entries from a connection. Entries of other groups are ignored, and an alone
    /// device takes nothing (it joins only through `adopt`).
    pub fn accept(&mut self, incoming: Vec<Entry>) -> Result<Changed> {
        // A write that fails again must not hold back what arrives now, such as a removal.
        self.settle();
        let Some(id) = self.group_id().cloned() else {
            return Ok(Changed::default());
        };
        // An author with `MAX_RENAMES` renames, adds or removes held gets no more of that
        // kind (R12): a member cannot fill the store with entries that count.
        let mut held: HashMap<(DeviceId, u8), usize> = HashMap::new();
        for entry in self.entries.values() {
            if let Some(k) = kind(entry) {
                *held.entry((entry.body.author.clone(), k)).or_default() += 1;
            }
        }
        let incoming: Vec<Entry> = incoming
            .into_iter()
            .filter(|e| e.body.group == id || (e.body.group.is_empty() && e.hash() == id))
            .filter(|e| {
                let Some(k) = kind(e) else { return true };
                if self.entries.contains_key(&e.hash()) {
                    return true;
                }
                let count = held.entry((e.body.author.clone(), k)).or_default();
                *count += 1;
                *count <= MAX_RENAMES
            })
            .take(MAX_HELD)
            .collect();
        let before_members = self.state.members.clone();
        let before: BTreeSet<DeviceId> = before_members.keys().cloned().collect();
        // Store only what counts: merge into a scratch copy and keep the held entries plus the
        // new ones that count or are in a counted entry's past. Junk, and entries waiting on a
        // missing parent, are not kept (sync sends them again with their parents).
        let mut scratch = self.entries.clone();
        if let Err(error) = merge(&mut scratch, incoming) {
            super::log::line(&format!("sync entries cut short: {error:#}"));
        }
        let counted = derive(&id, &scratch).counted;
        let mut keep: BTreeSet<EntryHash> = BTreeSet::new();
        let mut walk: Vec<EntryHash> = counted.into_iter().collect();
        while let Some(hash) = walk.pop() {
            if let Some(entry) = scratch.get(&hash)
                && keep.insert(hash)
            {
                walk.extend(entry.body.parents.iter().cloned());
            }
        }
        scratch.retain(|hash, _| self.entries.contains_key(hash) || keep.contains(hash));
        let me = self.me();
        if scratch == self.entries {
            // Told again of this device's own removal: becoming alone failed the first time.
            return Ok(Changed {
                me_removed: self.my_removal(),
                ..Changed::default()
            });
        }
        self.entries = scratch;
        self.derive();
        let removed_now: Vec<DeviceId> = before
            .iter()
            .filter(|id| **id != me && !self.state.members.contains_key(*id))
            .cloned()
            .collect();
        let me_removed = self.my_removal();
        let ended = me_removed.is_none()
            && before.iter().any(|id| *id != me)
            && self.state.members.keys().all(|id| *id == me);
        // The change counts from now on in memory, so it is reported even when it is not saved.
        if ended {
            self.become_alone(false)?;
        } else {
            self.unsaved = true;
            self.settle();
        }
        Ok(Changed {
            removed_now,
            me_removed,
            ended,
            members: self.state.members != before_members,
        })
    }

    /// Clear the group. `new_key` replaces the identity (`identity/identity.json`): a removed
    /// or leaving key never comes back. The caller restarts the listener with `identity()`.
    /// An error means the new key could not be stored and nothing changed.
    pub fn become_alone(&mut self, new_key: bool) -> Result<()> {
        if new_key {
            // The new key first: if group.json is never rewritten, `open` sees a key mismatch
            // and starts alone with the new key.
            let identity = ServerIdentity::generate()?;
            let key = DeviceKey::from_identity(&identity)?;
            identity.store(&self.identity_directory)?;
            (self.identity, self.key) = (identity, key);
        } else {
            let removals: Vec<Entry> = self
                .state
                .counted
                .iter()
                .filter_map(|hash| self.entries.get(hash))
                .filter(|e| matches!(e.body.payload, Payload::Remove))
                .cloned()
                .collect();
            if !removals.is_empty()
                && let Err(error) = self.ended.keep(
                    &self.directory,
                    removals,
                    self.entries.values().cloned().collect(),
                    now_ms(),
                )
            {
                super::log::line(&format!("removals not kept: {error:#}"));
            }
        }
        self.file = GroupFile::alone(self.me());
        self.entries.clear();
        self.state = GroupState::default();
        self.hints = ReachHints::default();
        self.unsaved = true;
        // Alone from here on. What cannot be written now is written later (`settle`). After a
        // restart before that, `open` drops the old group if the key is new, and else loads it.
        self.settle();
        if let Err(error) = self.hints.save(&self.directory) {
            super::log::line(&format!("reach hints not saved: {error:#}"));
        }
        Ok(())
    }

    /// Re-derive, then drop held entries whose author is known and whose signature fails, so
    /// a good copy with the same hash can be fetched again.
    fn derive(&mut self) {
        let Some(id) = self.group_id().cloned() else {
            self.state = GroupState::default();
            return;
        };
        let certificates = certificates(&self.entries);
        let held = self.entries.len();
        self.entries.retain(|_, entry| {
            certificates
                .get(&entry.body.author)
                .is_none_or(|certificate| entry.verify(certificate))
        });
        if self.entries.len() != held {
            super::log::line(&format!(
                "dropped {} entries with a bad signature",
                held - self.entries.len()
            ));
        }
        self.state = derive(&id, &self.entries);
        if let Some(info) = self.file.group.as_mut() {
            info.name = self.state.name.clone();
        }
        let members: BTreeSet<DeviceId> = self.state.members.keys().cloned().collect();
        let hinted = self.hints.devices.len();
        self.hints.retain_members(&members);
        if self.hints.devices.len() != hinted
            && let Err(error) = self.hints.save(&self.directory)
        {
            super::log::line(&format!("reach hints not saved: {error:#}"));
        }
    }

    fn save(&mut self) -> Result<()> {
        self.file.entries = self.entries.values().cloned().collect();
        self.unsaved = true;
        self.file.save(&self.directory)?;
        self.unsaved = false;
        Ok(())
    }

    /// Where `id` answered last.
    pub fn record_hint(&mut self, id: &DeviceId, address: std::net::SocketAddr) -> Result<()> {
        if !self.is_member(id) {
            return Ok(());
        }
        let mut hints = self.hints.devices.get(id).cloned().unwrap_or_default();
        let address = address.to_string();
        // Every contact ends here, almost always at the same address: no write then.
        if hints.addresses.first() == Some(&address) {
            return Ok(());
        }
        hints.addresses.retain(|a| *a != address);
        hints.addresses.insert(0, address);
        hints.addresses.truncate(4);
        self.hints.record(id, hints);
        self.hints.save(&self.directory)
    }
}

impl GroupOwner {
    /// What member `id` reported of itself (its Tailscale names, network card addresses for
    /// Wake and every address it can be reached at), kept beside the addresses it answered on.
    pub fn record_reported(&mut self, id: &DeviceId, reported: Reported) -> Result<()> {
        if !self.is_member(id) {
            return Ok(());
        }
        let mut hints = self.hints.devices.get(id).cloned().unwrap_or_default();
        let Reported {
            names,
            wake,
            addresses,
        } = reported;
        if hints.names == names && hints.wake == wake && hints.reported == addresses {
            return Ok(());
        }
        (hints.names, hints.wake, hints.reported) = (names, wake, addresses);
        self.hints.record(id, hints);
        self.hints.save(&self.directory)
    }
}

/// The capped kinds of entry (R12): renames, adds and removes, each up to `MAX_RENAMES` held
/// per author.
fn kind(e: &Entry) -> Option<u8> {
    match e.body.payload {
        Payload::RenameGroup { .. } | Payload::RenameDevice { .. } => Some(0),
        Payload::Add { .. } => Some(1),
        Payload::Remove => Some(2),
        _ => None,
    }
}

/// Every entry of `entries` in `entry`'s past.
pub(super) fn past_of(entries: &BTreeMap<EntryHash, Entry>, entry: &Entry) -> Vec<Entry> {
    let mut seen = BTreeSet::new();
    let mut walk = entry.body.parents.clone();
    let mut past = Vec::new();
    while let Some(hash) = walk.pop() {
        if let Some(parent) = entries.get(&hash)
            && seen.insert(hash)
        {
            walk.extend(parent.body.parents.iter().cloned());
            past.push(parent.clone());
        }
    }
    past
}

/// Every certificate the entries carry, by device id (the id is the certificate's hash).
fn certificates(entries: &BTreeMap<EntryHash, Entry>) -> HashMap<DeviceId, Vec<u8>> {
    let mut found = HashMap::new();
    for entry in entries.values() {
        let cards: &[DeviceCard] = match &entry.body.payload {
            Payload::Create { founders, .. } => founders,
            Payload::Add { device } => std::slice::from_ref(device),
            _ => &[],
        };
        for card in cards {
            found
                .entry(device_id_of(&card.certificate))
                .or_insert_with(|| card.certificate.clone());
        }
    }
    found
}

#[cfg(test)]
mod cap_tests {
    use super::*;
    use crate::group::{DeviceKind, MAX_ENTRIES};

    fn device() -> (tempfile::TempDir, GroupOwner) {
        let dir = tempfile::tempdir().unwrap();
        let identity = ServerIdentity::load_or_create(dir.path().join("identity")).unwrap();
        let owner = GroupOwner::open(dir.path(), &identity).unwrap();
        (dir, owner)
    }

    fn card() -> DeviceCard {
        let identity = ServerIdentity::generate().unwrap();
        DeviceKey::from_identity(&identity)
            .unwrap()
            .card("T", DeviceKind::Computer)
    }

    /// `author` signs on `parents` with its own key, outside its store.
    fn signed(
        author: &GroupOwner,
        parents: Vec<EntryHash>,
        subject: Option<DeviceId>,
        payload: Payload,
        at: u64,
    ) -> Entry {
        let body = EntryBody {
            group: author.group_id().unwrap().clone(),
            subject,
            payload,
            author: author.me(),
            parents,
            at,
        };
        Entry::sign(body, &author.key).unwrap()
    }

    /// A member that adds and removes throwaway keys is capped at `MAX_RENAMES` of each, and
    /// once the store is full another member still removes it and the remove spreads.
    #[test]
    fn a_full_store_still_takes_a_remove_of_a_capped_author() {
        let ((_a_dir, mut a), (_b_dir, mut b), (_x_dir, mut x)) = (device(), device(), device());
        let founders = [
            a.card("A", DeviceKind::Computer),
            b.card("B", DeviceKind::Computer),
        ];
        a.sign(
            None,
            Payload::Create {
                founders,
                group_name: "Home".into(),
            },
            1,
        )
        .unwrap();
        let xid = x.me();
        a.sign(
            Some(xid.clone()),
            Payload::Add {
                device: x.card("X", DeviceKind::Phone),
            },
            2,
        )
        .unwrap();
        b.adopt(a.missing(&[])).unwrap();
        x.adopt(a.missing(&[])).unwrap();

        // X adds then removes throwaway keys past its cap.
        let mut parents = x.state().heads.clone();
        let mut churn = Vec::new();
        for i in 0..(MAX_RENAMES as u64 + 5) {
            let device = card();
            let id = device_id_of(&device.certificate);
            let add = signed(
                &x,
                parents.clone(),
                Some(id.clone()),
                Payload::Add { device },
                10 + 2 * i,
            );
            let remove = signed(&x, vec![add.hash()], Some(id), Payload::Remove, 11 + 2 * i);
            parents = vec![remove.hash()];
            churn.extend([add, remove]);
        }
        for owner in [&mut a, &mut b] {
            owner.accept(churn.clone()).unwrap();
            let by_x = |p: fn(&Payload) -> bool| {
                owner
                    .entries
                    .values()
                    .filter(|e| e.body.author == xid && p(&e.body.payload))
                    .count()
            };
            assert!(by_x(|p| matches!(p, Payload::Add { .. })) <= MAX_RENAMES);
            assert!(by_x(|p| matches!(p, Payload::Remove)) <= MAX_RENAMES);
        }

        // Fill both stores to `MAX_ENTRIES` with entries from a key nobody knows.
        let stranger = device().1;
        let junk: Vec<Entry> = (0..MAX_ENTRIES as u64)
            .map(|at| {
                let body = EntryBody {
                    group: a.group_id().unwrap().clone(),
                    subject: None,
                    payload: Payload::RenameGroup { name: "N".into() },
                    author: stranger.me(),
                    parents: Vec::new(),
                    at,
                };
                Entry::sign(body, &stranger.key).unwrap()
            })
            .collect();
        for owner in [&mut a, &mut b] {
            let _ = merge(&mut owner.entries, junk.clone());
            assert_eq!(owner.entries.len(), MAX_ENTRIES);
            owner.derive();
        }
        assert!(
            b.sign(None, Payload::RenameGroup { name: "Den".into() }, 9_000)
                .is_err(),
            "a full store takes no more renames"
        );

        let remove = b.sign(Some(xid.clone()), Payload::Remove, 9_001).unwrap();
        assert!(!b.is_member(&xid));
        let changed = a.accept(vec![remove]).unwrap();
        assert!(!a.is_member(&xid), "the remove spread");
        assert_eq!(changed.removed_now, vec![xid]);
    }

    /// A member another device added reaches this one as a change, so the worker's device
    /// records (feature requests, sessions) include it.
    #[test]
    fn an_add_from_another_member_is_a_change() {
        let ((_a_dir, mut a), (_b_dir, mut b), (_x_dir, x)) = (device(), device(), device());
        let founders = [
            a.card("A", DeviceKind::Computer),
            b.card("B", DeviceKind::Computer),
        ];
        a.sign(
            None,
            Payload::Create {
                founders,
                group_name: "Home".into(),
            },
            1,
        )
        .unwrap();
        b.adopt(a.missing(&[])).unwrap();
        let add = a
            .sign(
                Some(x.me()),
                Payload::Add {
                    device: x.card("TV", DeviceKind::Tv),
                },
                2,
            )
            .unwrap();
        let changed = b.accept(vec![add]).unwrap();
        assert!(b.is_member(&x.me()));
        assert_ne!(changed, Changed::default());
    }

    /// A rename signed under a fast clock does not beat the renames that follow it, neither
    /// on this device nor on another member, for the group's name and a device's own.
    #[test]
    fn a_later_rename_wins_over_a_fast_clock() {
        let ((_a_dir, mut a), (_b_dir, mut b)) = (device(), device());
        found(&mut a, &mut b);
        let rename = |name: &str| Payload::RenameGroup { name: name.into() };
        let fast = a.sign(None, rename("Fast"), 1_000_000).unwrap();
        b.accept(vec![fast]).unwrap();
        let later = b.sign(None, rename("Later"), 10).unwrap();
        a.accept(vec![later]).unwrap();
        assert_eq!((&*a.state().name, &*b.state().name), ("Later", "Later"));
        let me = a.me();
        for (name, at) in [("One", 1_000_000), ("Two", 10)] {
            let payload = Payload::RenameDevice { name: name.into() };
            a.sign(Some(me.clone()), payload, at).unwrap();
        }
        assert_eq!(a.member(&me).unwrap().name, "Two");
    }

    /// A merge that could not be written still counts here, says so, and is written by the next.
    #[test]
    fn a_failed_save_is_known_and_made_up_for() {
        let ((dir, mut a), (_b_dir, mut b)) = (device(), device());
        found(&mut a, &mut b);
        let rename = |name: &str| Payload::RenameGroup { name: name.into() };
        let entry = b.sign(None, rename("Den"), 2).unwrap();
        // A folder where the file belongs: the rename over it fails.
        let file = dir.path().join(DIRECTORY).join("group.json");
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();
        assert!(a.accept(vec![entry.clone()]).unwrap().members || a.state().name == "Den");
        assert!(!a.settle());
        // A removal that arrives while the disk still fails counts at once.
        let x = card();
        let id = device_id_of(&x.certificate);
        let add = b
            .sign(Some(id.clone()), Payload::Add { device: x }, 3)
            .unwrap();
        a.accept(vec![add]).unwrap();
        assert!(a.is_member(&id));
        let remove = b.sign(Some(id.clone()), Payload::Remove, 4).unwrap();
        let changed = a.accept(vec![remove]).unwrap();
        assert_eq!(changed.removed_now, vec![id.clone()]);
        assert!(!a.is_member(&id));
        std::fs::remove_dir(&file).unwrap();
        assert!(a.settle());
        let saved = GroupFile::load(&dir.path().join(DIRECTORY), &a.me()).unwrap();
        assert_eq!(saved.entries.len(), 4);
    }

    /// A join that cannot be written still counts, since the others already list this device.
    #[test]
    fn a_join_that_cannot_be_saved_still_counts() {
        let ((_a_dir, mut a), (dir, mut b)) = (device(), device());
        // A folder where the file belongs: the rename over it fails.
        let file = dir.path().join(DIRECTORY).join("group.json");
        let _ = std::fs::remove_file(&file);
        std::fs::create_dir_all(&file).unwrap();
        found(&mut a, &mut b);
        assert_eq!(b.group_id(), a.group_id());
        assert!(!b.settle());
        std::fs::remove_dir(&file).unwrap();
        assert!(b.settle());
        let saved = GroupFile::load(&dir.path().join(DIRECTORY), &b.me()).unwrap();
        assert_eq!(saved.entries.len(), a.hashes().len());
    }

    /// A device that could not become alone when it was removed hears of it at every contact.
    #[test]
    fn this_devices_own_removal_is_reported_until_it_is_alone() {
        let ((_a_dir, mut a), (_b_dir, mut b)) = (device(), device());
        found(&mut a, &mut b);
        let remove = b.sign(Some(a.me()), Payload::Remove, 2).unwrap();
        for _ in 0..2 {
            let changed = a.accept(vec![remove.clone()]).unwrap();
            assert_eq!(changed.me_removed.as_ref(), Some(&remove));
        }
        a.become_alone(true).unwrap();
        assert_eq!(a.accept(vec![remove]).unwrap(), Changed::default());
    }

    /// A contact at the address already first in the hints writes nothing.
    #[test]
    fn the_same_address_is_saved_once() {
        use std::os::unix::fs::MetadataExt;
        let ((dir, mut a), (_b_dir, mut b)) = (device(), device());
        found(&mut a, &mut b);
        let file = dir.path().join(DIRECTORY).join("reach-hints.json");
        let (one, two) = (
            "192.168.7.3:1".parse().unwrap(),
            "192.168.7.4:1".parse().unwrap(),
        );
        a.record_hint(&b.me(), one).unwrap();
        let inode = std::fs::metadata(&file).unwrap().ino();
        a.record_hint(&b.me(), one).unwrap();
        assert_eq!(std::fs::metadata(&file).unwrap().ino(), inode);
        a.record_hint(&b.me(), two).unwrap();
        let saved = ReachHints::load(&dir.path().join(DIRECTORY)).unwrap();
        assert_eq!(
            saved.devices[&b.me()].addresses,
            ["192.168.7.4:1", "192.168.7.3:1"]
        );
    }

    fn found(a: &mut GroupOwner, b: &mut GroupOwner) {
        let founders = [
            a.card("A", DeviceKind::Computer),
            b.card("B", DeviceKind::Computer),
        ];
        let group_name = "Home".into();
        let create = Payload::Create {
            founders,
            group_name,
        };
        a.sign(None, create, 1).unwrap();
        b.adopt(a.missing(&[])).unwrap();
    }
}
