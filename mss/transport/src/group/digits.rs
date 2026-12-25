//! The two-digit check of a join: the picking side commits to its nonce, the side that shows
//! the digits sends its own, then the picking side reveals. Order as in `pair_request.rs`.
use rand::RngCore;
use sha2::{Digest, Sha256};

#[derive(Clone, PartialEq, Eq)]
pub struct Nonce(pub [u8; 32]);

impl Nonce {
    pub fn random() -> Nonce {
        let mut bytes = [0u8; 32];
        rand::rngs::OsRng.fill_bytes(&mut bytes);
        Nonce(bytes)
    }
    pub fn commitment(&self) -> [u8; 32] {
        Sha256::new()
            .chain_update(b"mygs-join-commit-v1\0")
            .chain_update(self.0)
            .finalize()
            .into()
    }
}

/// The digits the asking side shows: both certificates and both nonces, each length-prefixed.
pub fn digits(
    asking_certificate: &[u8],
    asked_certificate: &[u8],
    asking_nonce: &[u8; 32],
    asked_nonce: &[u8; 32],
) -> u8 {
    let mut hash = Sha256::new().chain_update(b"mygs-join-digits-v1\0");
    for field in [
        asking_certificate,
        asked_certificate,
        asking_nonce,
        asked_nonce,
    ] {
        hash = hash
            .chain_update((field.len() as u32).to_be_bytes())
            .chain_update(field);
    }
    let sum = hash.finalize();
    (u16::from_be_bytes([sum[0], sum[1]]) % 100) as u8
}

/// The right value and two other distinct values below 100, in random order.
pub fn choices(right: u8, rng: &mut impl RngCore) -> [u8; 3] {
    let mut out = [right; 3];
    for i in 1..3 {
        out[i] = loop {
            let value = (rng.next_u32() % 100) as u8;
            if !out[..i].contains(&value) {
                break value;
            }
        };
    }
    for i in (1..3).rev() {
        out.swap(i, rng.next_u32() as usize % (i + 1));
    }
    out
}

/// `choices` with the system's random source.
pub fn random_choices(right: u8) -> [u8; 3] {
    choices(right, &mut rand::rngs::OsRng)
}

pub fn check_reveal(commitment: &[u8; 32], revealed: &Nonce) -> bool {
    revealed.commitment() == *commitment
}

#[cfg(test)]
mod tests {
    use super::*;

    /// xorshift64*, enough for seeded draws.
    struct Seeded(u64);
    impl RngCore for Seeded {
        fn next_u64(&mut self) -> u64 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545F4914F6CDD1D)
        }
        fn next_u32(&mut self) -> u32 {
            (self.next_u64() >> 32) as u32
        }
        fn fill_bytes(&mut self, dest: &mut [u8]) {
            for byte in dest {
                *byte = self.next_u32() as u8;
            }
        }
        fn try_fill_bytes(&mut self, dest: &mut [u8]) -> Result<(), rand::Error> {
            self.fill_bytes(dest);
            Ok(())
        }
    }

    #[test]
    fn digits_are_symmetric_inputs_but_ordered() {
        let (a, b, na, nb) = (b"cert-a", b"cert-b", [1u8; 32], [2u8; 32]);
        assert_eq!(digits(a, b, &na, &nb), digits(a, b, &na, &nb));
        assert_ne!(digits(a, b, &na, &nb), digits(b, a, &na, &nb));
        assert_ne!(digits(a, b, &na, &nb), digits(a, b, &nb, &na));
    }

    #[test]
    fn digits_are_below_100() {
        let mut rng = Seeded(7);
        for _ in 0..2000 {
            let mut nonce = [0u8; 32];
            rng.fill_bytes(&mut nonce);
            assert!(digits(b"a", b"b", &nonce, &nonce) < 100);
        }
    }

    #[test]
    fn choices_hold_the_right_one_and_three_distinct() {
        let mut rng = Seeded(0x9E3779B97F4A7C15);
        let mut seen = [false; 3];
        for n in 0..10_000u32 {
            let right = (n % 100) as u8;
            let picks = choices(right, &mut rng);
            assert!(picks.iter().all(|v| *v < 100));
            assert!(picks[0] != picks[1] && picks[0] != picks[2] && picks[1] != picks[2]);
            seen[picks
                .iter()
                .position(|v| *v == right)
                .expect("right present")] = true;
        }
        assert_eq!(seen, [true; 3]);
    }

    #[test]
    fn reveal_must_match_commitment() {
        let nonce = Nonce::random();
        let commitment = nonce.commitment();
        assert!(check_reveal(&commitment, &nonce));
        assert!(!check_reveal(&commitment, &Nonce::random()));
    }
}
