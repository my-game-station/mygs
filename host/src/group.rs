//! The host's copy of the trusted group: `group/group.json` and `group/reach-hints.json` in the
//! streaming profile, owned by `mss_transport::group::owner` (shared with the Android app).
//! Here: read-only views for the daemon and the device records sessions read.

pub use mss_transport::group::link;
pub use mss_transport::group::owner::{Changed, GroupOwner, MAX_RENAMES, lock};

use anyhow::{Result, ensure};
use mss_transport::ServerIdentity;
use mss_transport::group::owner::DIRECTORY;
use mss_transport::group::{
    DeviceId, DeviceKey, Entry, EntryHash, GroupFile, GroupInfo, GroupState, derive, reach_key,
    refuse_link,
};
use mss_transport::reach_hints::ReachHints;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// The worker tells the daemon this device was removed (it posts the notification).
pub const REMOVED_ROUTE: &str = "/mygs/internal/group-removed";

/// Ask the daemon (`api_socket`) to tell the owner this device left `group` by removal.
pub async fn announce_removed(
    api_socket: &Path,
    me: &crate::feature::TrustedClient,
    group: &str,
) -> Result<()> {
    let request = mss_transport::feature::FeatureRequest {
        request_id: 0,
        method: "POST".into(),
        path: REMOVED_ROUTE.into(),
        body: Some(serde_json::json!({ "group": group })),
        if_none_match: None,
    };
    let response = crate::feature::forward_owner(api_socket, me, &request).await?;
    ensure!(
        response.header.status == 200,
        "status {}",
        response.header.status
    );
    Ok(())
}

/// The worker gives the daemon the members' now playing records.
pub const NOW_PLAYING_ROUTE: &str = "/mygs/internal/now-playing";

/// Post to the daemon (`api_socket`) one member's record (`Some((host, None))` drops it),
/// or with `None` that it should forget them all. One record a request, so each stays
/// within the daemon's body limit.
pub async fn post_now_playing(
    api_socket: &Path,
    me: &crate::feature::TrustedClient,
    member: Option<(&str, Option<&mss_transport::group::now_playing::NowPlaying>)>,
) -> Result<()> {
    let body = match member {
        Some((host, record)) => serde_json::json!({ "host": host, "record": record }),
        None => serde_json::json!({ "reset": true }),
    };
    let request = mss_transport::feature::FeatureRequest {
        request_id: 0,
        method: "POST".into(),
        path: NOW_PLAYING_ROUTE.into(),
        body: Some(body),
        if_none_match: None,
    };
    let response = crate::feature::forward_owner(api_socket, me, &request).await?;
    ensure!(
        response.header.status == 200,
        "status {}",
        response.header.status
    );
    Ok(())
}

/// This device's id, its group and the derived state, read from the files under `profile`
/// without writing anything. For the daemon (the worker owns the files).
pub fn read_only(profile: &Path) -> Result<(DeviceId, Option<GroupInfo>, GroupState)> {
    let stored = stored(profile)?;
    Ok((
        stored.me.clone(),
        stored.group.clone(),
        stored.state.clone(),
    ))
}

/// What the key and group files under one profile hold, every signature verified.
struct Stored {
    me: DeviceId,
    group: Option<GroupInfo>,
    state: GroupState,
    reach_key: Option<[u8; 32]>,
}

/// Which file a path names now: device, inode, size, mode, and the times of its last write and
/// last change. Both files are replaced by rename, so any write gives another stamp.
type Stamp = (u64, u64, u64, u32, (i64, i64), (i64, i64));

/// The stamps of `identity.json` and `group.json` (none: this device is alone). `None` when
/// something is not as it should be; the full read then finds and reports it.
fn stamps(profile: &Path) -> Option<(Stamp, Option<Stamp>)> {
    use std::os::unix::fs::MetadataExt;
    let stamp = |path: PathBuf| match std::fs::symlink_metadata(path) {
        Ok(m) if m.is_file() => Some(Some((
            m.dev(),
            m.ino(),
            m.len(),
            m.mode(),
            (m.mtime(), m.mtime_nsec()),
            (m.ctime(), m.ctime_nsec()),
        ))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(None),
        _ => None,
    };
    let (identity, group) = (profile.join("identity"), profile.join(DIRECTORY));
    refuse_link(&identity).ok()?;
    refuse_link(&group).ok()?;
    Some((
        stamp(identity.join("identity.json"))??,
        stamp(group.join("group.json"))?,
    ))
}

/// The files under `profile`, read and verified once for each change of them: the daemon asks
/// several times a second. A failed read is never kept.
fn stored(profile: &Path) -> Result<Arc<Stored>> {
    type Kept = (PathBuf, (Stamp, Option<Stamp>), Arc<Stored>);
    static KEPT: Mutex<Option<Kept>> = Mutex::new(None);
    let kept = || KEPT.lock().unwrap_or_else(|e| e.into_inner());
    // Taken before the read: a file replaced meanwhile is read again next time.
    let now = stamps(profile);
    if let (Some(now), Some((path, then, stored))) = (&now, &*kept())
        && path == profile
        && then == now
    {
        return Ok(stored.clone());
    }
    let read = Arc::new(read(profile)?);
    if let Some(now) = now {
        *kept() = Some((profile.to_owned(), now, read.clone()));
    }
    Ok(read)
}

fn read(profile: &Path) -> Result<Stored> {
    let identity = ServerIdentity::load_or_create(profile.join("identity"))?;
    let me = DeviceKey::from_identity(&identity)?.device_id();
    let file = GroupFile::load(&profile.join(DIRECTORY), &me)?;
    let entries: BTreeMap<EntryHash, Entry> =
        file.entries.into_iter().map(|e| (e.hash(), e)).collect();
    let (state, reach_key) = match &file.group {
        Some(info) => (derive(&info.id, &entries), reach_key(&info.id, &entries)),
        None => Default::default(),
    };
    Ok(Stored {
        me,
        group: file.group,
        state,
        reach_key,
    })
}

/// Another current member as a client of this host reaches it: its certificate, the hints
/// this host keeps for it and the group's reach key.
#[derive(Clone, Debug, PartialEq)]
pub struct Peer {
    pub id: DeviceId,
    pub name: String,
    pub certificate: Vec<u8>,
    pub hints: mss_transport::reach_hints::Hints,
    pub reach_key: Option<[u8; 32]>,
}

impl Peer {
    /// The search for this member: its last addresses and names, and the LAN when `lan`.
    pub fn reach(&self, lan: bool) -> mss_transport::reach::Hints {
        mss_transport::reach::Hints {
            saved: None,
            reach: self
                .hints
                .every_address()
                .iter()
                .filter_map(|a| a.parse().ok())
                .collect(),
            names: self.hints.names.clone(),
            lan: lan.then(|| {
                (
                    mygs_discovery::find::MDNS_GROUP,
                    mygs_discovery::find::MDNS_PORT,
                )
                    .into()
            }),
            reach_key: self.reach_key,
        }
    }

    /// `group.peer`'s reply: `{"certificate","hints","reach_key"}`, hex.
    pub fn json(&self) -> serde_json::Value {
        let hex = mss_transport::cursor::hex;
        serde_json::json!({
            "certificate": hex(&self.certificate),
            "hints": self.hints,
            "reach_key": self.reach_key.map(|key| hex(&key)),
        })
    }
}

/// Every other current member of the group stored under `profile`. Read-only, for the daemon.
pub fn peers(profile: &Path) -> Result<Vec<Peer>> {
    let stored = stored(profile)?;
    if stored.group.is_none() {
        return Ok(Vec::new());
    }
    let mut hints = ReachHints::load(&profile.join(DIRECTORY))?.devices;
    Ok(stored
        .state
        .members
        .iter()
        .filter(|(id, _)| **id != stored.me)
        .map(|(id, member)| Peer {
            hints: hints.remove(id).unwrap_or_default(),
            id: id.clone(),
            name: member.name.clone(),
            certificate: member.certificate.clone(),
            reach_key: stored.reach_key,
        })
        .collect())
}

/// [`peers`]' entry for `device`, or `None` when it is not another current member.
pub fn peer(profile: &Path, device: &DeviceId) -> Result<Option<Peer>> {
    Ok(peers(profile)?.into_iter().find(|peer| peer.id == *device))
}

/// The kinds of this device and the current members of the group stored under `profile`,
/// by client id. Read-only, for the daemon (the worker owns the file).
pub fn member_kinds(profile: &Path) -> Result<BTreeMap<String, mss_transport::group::DeviceKind>> {
    let (me, _, state) = read_only(profile)?;
    let mut kinds: BTreeMap<String, _> = state
        .members
        .into_iter()
        .map(|(id, member)| (client_id(&id), member.kind))
        .collect();
    kinds
        .entry(client_id(&me))
        .or_insert(mss_transport::group::DeviceKind::Computer);
    Ok(kinds)
}

/// Every member and this device (`me`, named `my_name` when not a member) as the records
/// sessions and routes read, keyed by device id.
pub fn clients(
    me: &DeviceId,
    my_name: &str,
    state: &GroupState,
) -> BTreeMap<DeviceId, crate::feature::TrustedClient> {
    let client = |id: &str, name: &str, kind| crate::feature::TrustedClient {
        id: client_id(id),
        name: name.chars().take(128).collect(),
        paired_at: None,
        last_seen: None,
        console: false,
        kind: Some(kind),
        method: None,
        approved_by: None,
    };
    let mut clients: BTreeMap<DeviceId, _> = state
        .members
        .iter()
        .map(|(id, member)| (id.clone(), client(id, &member.name, member.kind)))
        .collect();
    clients
        .entry(me.clone())
        .or_insert_with(|| client(me, my_name, crate::feature::DeviceKind::Computer));
    clients
}

/// `clients` of the group stored under `profile`. Read-only, for the daemon.
pub fn read_clients(profile: &Path) -> Result<Vec<crate::feature::TrustedClient>> {
    let (me, _, state) = read_only(profile)?;
    Ok(clients(&me, "", &state).into_values().collect())
}

/// The client id the library and settings key a device by: its device id shaped as a UUID.
pub fn client_id(device: &str) -> String {
    let d = device
        .get(..32)
        .unwrap_or("00000000000000000000000000000000");
    format!(
        "{}-{}-{}-{}-{}",
        &d[..8],
        &d[8..12],
        &d[12..16],
        &d[16..20],
        &d[20..32]
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use mss_transport::group::{DeviceKind, Payload};

    fn owner(profile: &Path) -> GroupOwner {
        let identity = ServerIdentity::load_or_create(profile.join("identity")).unwrap();
        GroupOwner::open(profile, &identity).unwrap()
    }

    fn join(owner: &mut GroupOwner, name: &str, at: u64) -> DeviceId {
        let identity = ServerIdentity::generate().unwrap();
        let card = DeviceKey::from_identity(&identity)
            .unwrap()
            .card(name, DeviceKind::Tv);
        if owner.group_id().is_none() {
            let founders = [owner.card("PC", DeviceKind::Computer), card];
            let group_name = "Home".into();
            let create = Payload::Create {
                founders,
                group_name,
            };
            owner.sign(None, create, at).unwrap();
        } else {
            let add = Payload::Add { device: card };
            owner.sign(Some(identity.fingerprint()), add, at).unwrap();
        }
        identity.fingerprint()
    }

    /// Unchanged files are verified once; a member that joins, one that is removed, a new key
    /// and a file that others can read are each seen by the very next read.
    #[test]
    fn the_group_is_read_again_only_after_a_change() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path();
        let mut owner = owner(profile);
        // Other tests share the one kept value, so equality is tried a few times.
        let read_once =
            || (0..100).any(|_| Arc::ptr_eq(&stored(profile).unwrap(), &stored(profile).unwrap()));
        assert!(read_only(profile).unwrap().1.is_none());
        assert!(read_once(), "alone");
        let tv = join(&mut owner, "TV", 1);
        assert!(peer(profile, &tv).unwrap().is_some());
        assert!(read_once(), "in a group");
        let phone = join(&mut owner, "Phone", 2);
        assert_eq!(read_only(profile).unwrap().2.members.len(), 3);
        owner.sign(Some(tv.clone()), Payload::Remove, 3).unwrap();
        assert!(peer(profile, &tv).unwrap().is_none());
        assert!(peer(profile, &phone).unwrap().is_some());
        let file = profile.join(DIRECTORY).join("group.json");
        let mode = |m| std::fs::set_permissions(&file, std::fs::Permissions::from_mode(m));
        mode(0o644).unwrap();
        assert!(read_only(profile).is_err(), "readable by others");
        mode(0o600).unwrap();
        let old = read_only(profile).unwrap().0;
        owner.become_alone(true).unwrap();
        let (me, group, _) = read_only(profile).unwrap();
        assert_ne!(me, old);
        assert!(group.is_none());
    }

    #[test]
    #[ignore = "timing"]
    fn read_cost() {
        let dir = tempfile::tempdir().unwrap();
        let mut owner = owner(dir.path());
        for at in 1..5 {
            join(&mut owner, "D", at);
        }
        let time = |name: &str, f: &dyn Fn()| {
            let start = std::time::Instant::now();
            (0..200).for_each(|_| f());
            println!("{name}: {:?} a call", start.elapsed() / 200);
        };
        time("full read", &|| drop(read(dir.path()).unwrap()));
        time("unchanged", &|| drop(read_only(dir.path()).unwrap()));
    }
}
