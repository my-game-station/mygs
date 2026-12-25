//! The keys a client of this host (`myclient`) gets on stdin, never argv or a file: the
//! certificate of the device it connects to and this device's key, as lowercase hex.
use crate::StreamGrant;
use anyhow::{Context, Result, ensure};
use mss_transport::ServerIdentity;
use mss_transport::cursor::{hex, unhex};
use serde::{Deserialize, Serialize};
use std::io::Read;

/// One stdin document, at most this long.
pub const LIMIT: usize = 64 * 1024;

/// This device's key: its certificate and private key (DER, hex).
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceKey {
    pub certificate: String,
    pub key: String,
}

impl DeviceKey {
    pub fn of(identity: &ServerIdentity) -> Self {
        Self {
            certificate: hex(identity.certificate_der()),
            key: hex(identity.private_key_der()),
        }
    }
    pub fn identity(&self) -> Result<ServerIdentity> {
        ServerIdentity::from_parts(unhex(&self.certificate)?, unhex(&self.key)?)
    }
}

/// A certificate as hex DER, checked not empty.
pub fn certificate(text: &str) -> Result<Vec<u8>> {
    let der = unhex(text).context("invalid certificate")?;
    ensure!(!der.is_empty(), "invalid certificate");
    Ok(der)
}

/// What `myclient HOST:PORT <command>` reads: the certificate it pins, this device's key and,
/// for a self-stream, its one-time grant.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Keys {
    pub certificate: String,
    pub identity: DeviceKey,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grant: Option<StreamGrant>,
}

/// One JSON document of at most [`LIMIT`] bytes.
pub fn read<T: serde::de::DeserializeOwned>(reader: impl Read) -> Result<T> {
    let mut bytes = Vec::new();
    reader.take(LIMIT as u64 + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= LIMIT, "stdin keys are too large");
    serde_json::from_slice(&bytes).context("invalid stdin keys")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_round_trip_and_refuse_extra_fields() {
        let me = ServerIdentity::generate().unwrap();
        let keys = Keys {
            certificate: hex(me.certificate_der()),
            identity: DeviceKey::of(&me),
            grant: None,
        };
        let bytes = serde_json::to_vec(&keys).unwrap();
        let keys: Keys = read(bytes.as_slice()).unwrap();
        assert_eq!(
            certificate(&keys.certificate).unwrap(),
            me.certificate_der()
        );
        assert_eq!(
            keys.identity.identity().unwrap().fingerprint(),
            me.fingerprint()
        );
        assert!(
            read::<Keys>(
                &br#"{"certificate":"00","identity":{"certificate":"","key":""},"x":1}"#[..]
            )
            .is_err()
        );
        assert!(read::<Keys>(vec![b' '; LIMIT + 1].as_slice()).is_err());
    }
}
