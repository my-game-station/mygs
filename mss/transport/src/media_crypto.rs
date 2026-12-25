//! Authenticated encryption for UDP media. Keys come from the QUIC session's TLS
//! exporter, one per direction, so only the two ends of that session can read or forge a
//! datagram. Each datagram's nonce is its 64-bit send counter, of which the wire carries the
//! low 32 bits as today's sequence; the receiver rebuilds the rest and refuses replays.
use anyhow::{Result, anyhow};
use ring::aead::{AES_256_GCM, Aad, CHACHA20_POLY1305, LessSafeKey, Nonce, UnboundKey};
use serde::{Deserialize, Serialize};
use std::sync::Mutex;

/// Host: encrypts UDP media for a receiver that lists this in `receiver_capabilities`.
/// Receiver listing it: it opens sealed media and sends sealed hellos. Under Auto the host
/// encrypts only off a LAN route.
pub const MEDIA_AEAD_CAPABILITY: &str = "media-aead-v1";
/// Receiver: `streaming.media_encryption` is On, so encrypt on every route, LAN included.
pub const MEDIA_AEAD_ON: &str = "media-aead-on";
/// Receiver: its CPU lacks AES instructions, so ChaCha20-Poly1305 is cheaper for it.
pub const MEDIA_AEAD_CHACHA: &str = "media-aead-chacha";
/// Bytes a sealed datagram adds after its payload.
pub const TAG_LEN: usize = 16;

const HOST_LABEL: &[u8] = b"EXPORTER-MyGS-media-aead-v1-host";
const RECEIVER_LABEL: &[u8] = b"EXPORTER-MyGS-media-aead-v1-receiver";
// Datagrams held for reordering; older ones are refused as possible replays.
const WINDOW: u64 = 2048;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MediaCipher {
    Aes256Gcm,
    Chacha20Poly1305,
}

impl MediaCipher {
    /// AES-GCM unless this machine or the receiver (`media-aead-chacha`) lacks AES
    /// instructions.
    pub fn pick(receiver_listed: &[String]) -> Self {
        if has_aes() && !receiver_listed.iter().any(|c| c == MEDIA_AEAD_CHACHA) {
            Self::Aes256Gcm
        } else {
            Self::Chacha20Poly1305
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Aes256Gcm => "aes-256-gcm",
            Self::Chacha20Poly1305 => "chacha20-poly1305",
        }
    }

    fn key(self, secret: &[u8; 32]) -> LessSafeKey {
        let algorithm = match self {
            Self::Aes256Gcm => &AES_256_GCM,
            Self::Chacha20Poly1305 => &CHACHA20_POLY1305,
        };
        LessSafeKey::new(UnboundKey::new(algorithm, secret).expect("32-byte AEAD key"))
    }
}

/// Whether this CPU has AES and carry-less multiply instructions for fast AES-GCM.
pub fn has_aes() -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        std::arch::is_x86_feature_detected!("aes")
            && std::arch::is_x86_feature_detected!("pclmulqdq")
    }
    // std's "aes" on aarch64 is FEAT_AES together with FEAT_PMULL.
    #[cfg(target_arch = "aarch64")]
    {
        std::arch::is_aarch64_feature_detected!("aes")
    }
    // 32-bit ARM TVs and anything else: ChaCha20-Poly1305.
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    {
        false
    }
}

/// The `receiver_capabilities` entries for `streaming.media_encryption` (`auto`, `on`,
/// `off`; absent is Auto).
pub fn receiver_entries(setting: Option<&str>) -> Vec<String> {
    let mut listed = match setting {
        Some("off") => return Vec::new(),
        Some("on") => vec![MEDIA_AEAD_CAPABILITY.to_owned(), MEDIA_AEAD_ON.to_owned()],
        _ => vec![MEDIA_AEAD_CAPABILITY.to_owned()],
    };
    if !has_aes() {
        listed.push(MEDIA_AEAD_CHACHA.to_owned());
    }
    listed
}

fn nonce(counter: u64) -> Nonce {
    let mut nonce = [0; 12];
    nonce[4..].copy_from_slice(&counter.to_be_bytes());
    Nonce::assume_unique_for_key(nonce)
}

/// Seals one direction. Every counter must be used once only, which the callers' send
/// counters guarantee.
pub struct Sealer(LessSafeKey);

impl Sealer {
    /// Encrypts `payload` in place and returns the tag to append; `header` is authenticated.
    pub fn seal(&self, counter: u64, header: &[u8], payload: &mut [u8]) -> [u8; TAG_LEN] {
        let tag = self
            .0
            .seal_in_place_separate_tag(nonce(counter), Aad::from(header), payload)
            .expect("UDP media datagrams are far below the AEAD length limit");
        tag.as_ref().try_into().unwrap()
    }
}

/// Opens one direction and refuses a counter it already took or one too old to tell.
pub struct Opener {
    key: LessSafeKey,
    replay: Mutex<Replay>,
}

impl Opener {
    fn new(key: LessSafeKey) -> Self {
        Self {
            key,
            replay: Mutex::default(),
        }
    }

    /// The full counter for a wire sequence that carries its low 32 bits.
    pub fn counter_for(&self, sequence: u32) -> u64 {
        self.replay.lock().unwrap().extend(sequence)
    }

    /// Decrypts `sealed` (ciphertext then tag) in place and returns the plaintext length,
    /// or None for a forged, damaged or replayed datagram.
    pub fn open(&self, counter: u64, header: &[u8], sealed: &mut [u8]) -> Option<usize> {
        if sealed.len() < TAG_LEN || !self.replay.lock().unwrap().fresh(counter) {
            return None;
        }
        let plain = self
            .key
            .open_in_place(nonce(counter), Aad::from(header), sealed)
            .ok()?
            .len();
        // Marked only once authentic, so a forgery never blocks the real datagram.
        self.replay.lock().unwrap().mark(counter).then_some(plain)
    }
}

#[derive(Default)]
struct Replay {
    /// One past the highest counter taken; 0 before the first.
    next: u64,
    /// Bit i set: counter `next - 1 - i` was taken.
    seen: [u64; (WINDOW / 64) as usize],
}

impl Replay {
    fn extend(&self, sequence: u32) -> u64 {
        let high = self.next.saturating_sub(1);
        let candidate = (high & !0xffff_ffff) | u64::from(sequence);
        // The candidate nearest the highest counter seen, across a 32-bit wrap either way.
        if candidate + (1 << 31) < high {
            candidate + (1 << 32)
        } else if candidate > high + (1 << 31) && candidate >= 1 << 32 {
            candidate - (1 << 32)
        } else {
            candidate
        }
    }

    fn bit(&self, counter: u64) -> Option<(usize, u64)> {
        let age = self.next.checked_sub(counter + 1)?;
        (age < WINDOW).then(|| ((age / 64) as usize, 1 << (age % 64)))
    }

    fn fresh(&self, counter: u64) -> bool {
        if counter >= self.next {
            return true;
        }
        self.bit(counter)
            .is_some_and(|(word, mask)| self.seen[word] & mask == 0)
    }

    fn mark(&mut self, counter: u64) -> bool {
        if counter >= self.next {
            self.shift(counter + 1 - self.next);
            self.next = counter + 1;
        }
        let Some((word, mask)) = self.bit(counter) else {
            return false;
        };
        let fresh = self.seen[word] & mask == 0;
        self.seen[word] |= mask;
        fresh
    }

    fn shift(&mut self, by: u64) {
        if by >= WINDOW {
            self.seen = Default::default();
            return;
        }
        let (words, bits) = ((by / 64) as usize, by % 64);
        let old = self.seen;
        for (i, word) in self.seen.iter_mut().enumerate() {
            let from = |j: usize| i.checked_sub(j).map_or(0, |k| old[k]);
            *word = if bits == 0 {
                from(words)
            } else {
                (from(words) << bits) | (from(words + 1) >> (64 - bits))
            };
        }
    }
}

/// The host's keys: it seals media and opens the receiver's hellos.
pub struct HostKeys {
    pub cipher: MediaCipher,
    pub media: Sealer,
    pub hellos: Opener,
}

/// The receiver's keys: it opens media and seals its hellos.
pub struct ReceiverKeys {
    pub media: Opener,
    pub hellos: Sealer,
}

fn export(connection: &quinn::Connection, label: &[u8], token: u64) -> Result<[u8; 32]> {
    let mut secret = [0; 32];
    connection
        .export_keying_material(&mut secret, label, &token.to_be_bytes())
        .map_err(|_| anyhow!("TLS exporter unavailable for media keys"))?;
    Ok(secret)
}

impl HostKeys {
    /// Keys for the UDP media attachment `token` of this QUIC session.
    pub fn derive(connection: &quinn::Connection, cipher: MediaCipher, token: u64) -> Result<Self> {
        Ok(Self::from_secrets(
            cipher,
            &export(connection, HOST_LABEL, token)?,
            &export(connection, RECEIVER_LABEL, token)?,
        ))
    }

    pub fn from_secrets(cipher: MediaCipher, host: &[u8; 32], receiver: &[u8; 32]) -> Self {
        Self {
            cipher,
            media: Sealer(cipher.key(host)),
            hellos: Opener::new(cipher.key(receiver)),
        }
    }
}

impl ReceiverKeys {
    pub fn derive(connection: &quinn::Connection, cipher: MediaCipher, token: u64) -> Result<Self> {
        Ok(Self::from_secrets(
            cipher,
            &export(connection, HOST_LABEL, token)?,
            &export(connection, RECEIVER_LABEL, token)?,
        ))
    }

    pub fn from_secrets(cipher: MediaCipher, host: &[u8; 32], receiver: &[u8; 32]) -> Self {
        Self {
            media: Opener::new(cipher.key(host)),
            hellos: Sealer(cipher.key(receiver)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CIPHERS: [MediaCipher; 2] = [MediaCipher::Aes256Gcm, MediaCipher::Chacha20Poly1305];

    fn pair(cipher: MediaCipher) -> (HostKeys, ReceiverKeys) {
        (
            HostKeys::from_secrets(cipher, &[1; 32], &[2; 32]),
            ReceiverKeys::from_secrets(cipher, &[1; 32], &[2; 32]),
        )
    }

    fn sealed(host: &HostKeys, counter: u64, payload: &[u8]) -> Vec<u8> {
        let mut out = payload.to_vec();
        let tag = host.media.seal(counter, b"head", &mut out);
        out.extend_from_slice(&tag);
        out
    }

    #[test]
    fn seal_and_open_round_trip_in_both_directions() {
        for cipher in CIPHERS {
            let (host, receiver) = pair(cipher);
            let mut packet = sealed(&host, 7, b"frame shard");
            assert_ne!(&packet[..11], b"frame shard");
            assert_eq!(packet.len(), 11 + TAG_LEN);
            assert_eq!(receiver.media.open(7, b"head", &mut packet), Some(11));
            assert_eq!(&packet[..11], b"frame shard");

            let mut hello = [0; TAG_LEN];
            let tag = receiver.hellos.seal(3, b"hello", &mut []);
            hello.copy_from_slice(&tag);
            assert_eq!(host.hellos.open(3, b"hello", &mut hello), Some(0));
            // The two directions never share a key.
            let mut wrong = sealed(&host, 9, b"x");
            assert_eq!(host.hellos.open(9, b"head", &mut wrong), None);
        }
    }

    #[test]
    fn tampered_or_replayed_datagrams_are_refused() {
        for cipher in CIPHERS {
            let (host, receiver) = pair(cipher);
            let good = sealed(&host, 100, b"payload");
            for byte in 0..good.len() {
                let mut bad = good.clone();
                bad[byte] ^= 0x20;
                assert_eq!(receiver.media.open(100, b"head", &mut bad), None, "{byte}");
            }
            assert_eq!(receiver.media.open(100, b"Head", &mut good.clone()), None);
            assert_eq!(receiver.media.open(101, b"head", &mut good.clone()), None);
            assert_eq!(
                receiver.media.open(100, b"head", &mut good.clone()),
                Some(7)
            );
            assert_eq!(receiver.media.open(100, b"head", &mut good.clone()), None);
            // Reordering inside the window is fine; far behind it is refused.
            assert_eq!(
                receiver
                    .media
                    .open(99, b"head", &mut sealed(&host, 99, b"a")),
                Some(1)
            );
            let far = 100 + WINDOW + 5;
            assert_eq!(
                receiver
                    .media
                    .open(far, b"head", &mut sealed(&host, far, b"b")),
                Some(1)
            );
            assert_eq!(
                receiver
                    .media
                    .open(98, b"head", &mut sealed(&host, 98, b"c")),
                None
            );
            assert_eq!(
                receiver
                    .media
                    .open(far - 1, b"head", &mut sealed(&host, far - 1, b"d")),
                Some(1)
            );
            assert_eq!(
                receiver
                    .media
                    .open(far - 1, b"head", &mut sealed(&host, far - 1, b"d")),
                None
            );
            let mut short = [0; TAG_LEN - 1];
            assert_eq!(receiver.media.open(far + 1, b"head", &mut short), None);
        }
    }

    #[test]
    fn wire_sequences_extend_to_the_counter_across_a_wrap() {
        let mut replay = Replay::default();
        assert_eq!(replay.extend(5), 5);
        replay.mark(u64::from(u32::MAX) - 2);
        assert_eq!(replay.extend(u32::MAX), u64::from(u32::MAX));
        assert_eq!(replay.extend(3), (1 << 32) + 3);
        replay.mark((1 << 32) + 3);
        assert_eq!(replay.extend(u32::MAX - 1), u64::from(u32::MAX) - 1);
        assert_eq!(replay.extend(10), (1 << 32) + 10);
    }

    #[test]
    fn the_setting_lists_entries_and_the_host_picks_a_cipher() {
        assert!(receiver_entries(Some("off")).is_empty());
        assert_eq!(receiver_entries(None)[0], MEDIA_AEAD_CAPABILITY);
        assert_eq!(receiver_entries(Some("auto"))[0], MEDIA_AEAD_CAPABILITY);
        assert_eq!(receiver_entries(Some("on"))[1], MEDIA_AEAD_ON);
        assert_eq!(
            MediaCipher::pick(&[MEDIA_AEAD_CHACHA.into()]),
            MediaCipher::Chacha20Poly1305
        );
        let default = MediaCipher::pick(&[]);
        assert_eq!(default == MediaCipher::Aes256Gcm, has_aes());
        assert_eq!(
            serde_json::to_value(MediaCipher::Chacha20Poly1305).unwrap(),
            "chacha20-poly1305"
        );
    }

    /// Cost per 4K frame: a 1 MB key frame of 1176-byte shards, sealed and opened. Prints
    /// the figure; the bound only catches a broken build (it is far above real cost).
    #[test]
    fn sealing_a_4k_key_frame_stays_cheap() {
        const SHARD: usize = 1200 - 12 - TAG_LEN;
        const SHARDS: usize = 1024 * 1024 / SHARD;
        for cipher in CIPHERS {
            let (host, receiver) = pair(cipher);
            let mut shard = vec![0x5a; SHARD + TAG_LEN];
            let start = std::time::Instant::now();
            let frames = 5;
            for frame in 0..frames {
                for i in 0..SHARDS {
                    let counter = (frame * SHARDS + i) as u64;
                    let tag = host.media.seal(counter, b"head", &mut shard[..SHARD]);
                    shard[SHARD..].copy_from_slice(&tag);
                    assert!(receiver.media.open(counter, b"head", &mut shard).is_some());
                }
            }
            let per_frame = start.elapsed() / frames as u32;
            eprintln!(
                "media aead {} seal+open per 1 MB frame: {per_frame:?}",
                cipher.name()
            );
            assert!(per_frame < std::time::Duration::from_millis(250));
        }
    }

    #[tokio::test]
    async fn both_ends_of_a_quic_session_derive_the_same_keys() -> Result<()> {
        let identity = crate::ServerIdentity::generate()?;
        let server = crate::bind_server("127.0.0.1:0".parse()?, &identity)?;
        let address = server.local_addr()?;
        let accept = tokio::spawn(async move {
            let connection = server.accept().await.unwrap().await.unwrap();
            (server, connection)
        });
        let (_endpoint, client) = crate::connect(address, identity.certificate_der()).await?;
        let (_server, host_side) = accept.await?;
        let cipher = MediaCipher::Aes256Gcm;
        let host = HostKeys::derive(&host_side, cipher, 42)?;
        let receiver = ReceiverKeys::derive(&client, cipher, 42)?;
        let mut packet = sealed(&host, 1, b"shared");
        assert_eq!(receiver.media.open(1, b"head", &mut packet), Some(6));
        // Another attachment's token gives other keys.
        let other = ReceiverKeys::derive(&client, cipher, 43)?;
        assert_eq!(
            other.media.open(2, b"head", &mut sealed(&host, 2, b"x")),
            None
        );
        Ok(())
    }
}
