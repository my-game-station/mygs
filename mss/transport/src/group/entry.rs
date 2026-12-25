use super::*;
use anyhow::Context;
use rustls::SignatureScheme;
use rustls::pki_types::CertificateDer;

const CONTEXT: &[u8] = b"mygs-group-entry-v1\0";
const SCHEMES: [SignatureScheme; 2] = [
    SignatureScheme::ECDSA_NISTP256_SHA256,
    SignatureScheme::ED25519,
];
const MAX_SIG: usize = 512;

fn body_bytes(body: &EntryBody) -> Vec<u8> {
    // No maps and no non-string keys: serialization cannot fail.
    serde_json::to_vec(body).expect("entry body serializes")
}

impl Entry {
    pub fn sign(body: EntryBody, key: &DeviceKey) -> Result<Entry> {
        let signer = key
            .key
            .choose_scheme(&SCHEMES)
            .context("device key cannot sign group entries")?;
        let sig = signer.sign(&[CONTEXT, &body_bytes(&body)].concat())?;
        Ok(Entry { body, sig })
    }
    /// SHA-256 of the body alone, so a second valid signature over the same body (ECDSA is
    /// malleable) is the same entry, not a new one.
    pub fn hash(&self) -> EntryHash {
        to_hex(&Sha256::digest(body_bytes(&self.body)))
    }
    pub fn verify(&self, certificate: &[u8]) -> bool {
        if self.sig.is_empty() || self.sig.len() > MAX_SIG {
            return false;
        }
        let certificate = CertificateDer::from(certificate);
        let Ok(certificate) = webpki::EndEntityCert::try_from(&certificate) else {
            return false;
        };
        let message = [CONTEXT, &body_bytes(&self.body)].concat();
        [webpki::ring::ECDSA_P256_SHA256, webpki::ring::ED25519]
            .into_iter()
            .any(|algorithm| {
                certificate
                    .verify_signature(algorithm, &message, &self.sig)
                    .is_ok()
            })
    }
    /// Names are 1 to `MAX_NAME` characters, with no control or bidi override characters.
    pub(super) fn names_ok(&self) -> bool {
        let ok = valid_name;
        match &self.body.payload {
            Payload::Create {
                founders,
                group_name,
            } => ok(group_name) && founders.iter().all(|card| ok(&card.name)),
            Payload::Add { device } => ok(&device.name),
            Payload::RenameGroup { name } | Payload::RenameDevice { name } => ok(name),
            Payload::Remove | Payload::Leave => true,
        }
    }
    /// What `merge` accepts: valid names, a signature of a plausible size, and a group id
    /// only outside `create` (a group's id is the hash of its `create`).
    pub(super) fn well_formed(&self) -> bool {
        let create = matches!(self.body.payload, Payload::Create { .. });
        self.names_ok()
            && !self.sig.is_empty()
            && self.sig.len() <= MAX_SIG
            && create == self.body.group.is_empty()
    }
}
