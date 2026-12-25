//! The trusted group: signed entries linked by parent hashes, and the rules every device
//! applies to derive the same members, names and removals from the same set of entries.
pub mod codes;
mod derive;
pub mod digits;
mod ended;
mod entry;
pub mod gate;
pub mod joins;
pub mod link;
pub mod log;
pub mod now_playing;
pub mod outbox;
pub mod owner;
pub mod station;
pub(crate) mod store;
mod sync;
#[cfg(test)]
mod tests;

pub use derive::{derive, reach_key};
pub use store::{GroupFile, GroupInfo, load_private, refuse_link, save_private};
pub use sync::{digest, merge, missing};

use crate::ServerIdentity;
use crate::cursor::hex as to_hex;
use anyhow::Result;
use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// Lowercase hex SHA-256 of the device certificate DER.
pub type DeviceId = String;
/// Lowercase hex SHA-256 of an entry's body (not its signature).
pub type EntryHash = String;
/// The `EntryHash` of the group's `create`, whose own `group` field is empty.
pub type GroupId = String;

pub const MAX_MEMBERS: usize = 32;
pub const MAX_ENTRIES: usize = 4096;
/// Room past `MAX_ENTRIES` that only `remove` and `leave` entries may use, so a group a
/// member filled can still remove that member.
pub const REMOVAL_HEADROOM: usize = 512;
/// The most entries a device holds or a sync frame carries.
pub const MAX_HELD: usize = MAX_ENTRIES + REMOVAL_HEADROOM;
pub const MAX_NAME: usize = 40;

/// The closed set of device kinds a device may report (`device_kind`).
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DeviceKind {
    Phone,
    Tablet,
    Tv,
    Computer,
    Gamepad,
}
impl DeviceKind {
    /// A reported `device_kind`; anything outside the closed set is `None`.
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "phone" => Self::Phone,
            "tablet" => Self::Tablet,
            "tv" => Self::Tv,
            "computer" => Self::Computer,
            "gamepad" => Self::Gamepad,
            _ => return None,
        })
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Phone => "phone",
            Self::Tablet => "tablet",
            Self::Tv => "tv",
            Self::Computer => "computer",
            Self::Gamepad => "gamepad",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct DeviceCard {
    #[serde(with = "hex")]
    pub certificate: Vec<u8>,
    pub name: String,
    pub kind: DeviceKind,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Payload {
    Create {
        founders: [DeviceCard; 2],
        group_name: String,
    },
    Add {
        device: DeviceCard,
    },
    Remove,
    Leave,
    RenameGroup {
        name: String,
    },
    RenameDevice {
        name: String,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct EntryBody {
    pub group: GroupId,
    pub subject: Option<DeviceId>,
    pub payload: Payload,
    pub author: DeviceId,
    pub parents: Vec<EntryHash>,
    pub at: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Entry {
    pub body: EntryBody,
    #[serde(with = "hex")]
    pub sig: Vec<u8>,
}

/// The device identity key that signs entries.
#[derive(Clone)]
pub struct DeviceKey {
    key: Arc<dyn rustls::sign::SigningKey>,
    certificate: Vec<u8>,
}
impl std::fmt::Debug for DeviceKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("DeviceKey").field(&self.device_id()).finish()
    }
}
impl DeviceKey {
    pub fn from_identity(identity: &ServerIdentity) -> Result<DeviceKey> {
        let der = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(
            identity.private_key_der().to_vec(),
        ));
        Ok(DeviceKey {
            key: rustls::crypto::ring::sign::any_supported_type(&der)?,
            certificate: identity.certificate_der().to_vec(),
        })
    }
    pub fn device_id(&self) -> DeviceId {
        device_id_of(&self.certificate)
    }
    pub fn card(&self, name: &str, kind: DeviceKind) -> DeviceCard {
        DeviceCard {
            certificate: self.certificate.clone(),
            name: name.to_owned(),
            kind,
        }
    }
}

/// A device or group name: 1 to `MAX_NAME` characters, with no control or bidi override
/// characters.
pub fn valid_name(name: &str) -> bool {
    (1..=MAX_NAME).contains(&name.chars().count())
        && !name.chars().any(|c| {
            c.is_control()
                || ('\u{202A}'..='\u{202E}').contains(&c)
                || ('\u{2066}'..='\u{2069}').contains(&c)
        })
}

/// The device id of a certificate, the same as `ServerIdentity::fingerprint`.
pub fn device_id_of(certificate: &[u8]) -> DeviceId {
    to_hex(&Sha256::digest(certificate))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Member {
    pub certificate: Vec<u8>,
    pub name: String,
    pub kind: DeviceKind,
    /// Which of its kind it is: the lowest number that was free when it joined. It keeps it.
    pub slot: usize,
}

/// The colours that tell devices of one kind apart, by `Member::slot`.
pub const DEVICE_COLORS: [&str; 8] = [
    "#ff6b6b", "#4c8dff", "#ffc53d", "#3ecf8e", "#a78bfa", "#22d3ee", "#f472b6", "#fb923c",
];

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GroupState {
    pub name: String,
    pub members: BTreeMap<DeviceId, Member>,
    pub removed: BTreeSet<DeviceId>,
    /// Devices whose `add` was dropped because the group was full.
    pub full: BTreeSet<DeviceId>,
    pub heads: Vec<EntryHash>,
    pub counted: BTreeSet<EntryHash>,
}

impl GroupState {
    /// The member's colour, the same on every device of the group since it comes from the
    /// record alone. `None` while it is the only one of its kind.
    pub fn color(&self, id: &DeviceId) -> Option<&'static str> {
        let member = self.members.get(id)?;
        let alike = self.members.values().filter(|m| m.kind == member.kind);
        (alike.count() > 1).then(|| DEVICE_COLORS[member.slot % DEVICE_COLORS.len()])
    }
}

mod hex {
    use serde::{Deserialize, Deserializer, Serializer, de::Error};
    pub fn serialize<S: Serializer>(bytes: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&super::to_hex(bytes))
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let text = String::deserialize(d)?;
        crate::cursor::unhex(&text).map_err(D::Error::custom)
    }
}
