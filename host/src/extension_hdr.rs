//! HDR for an extension's own output (STANDARD 6.1, build list row 56).
//!
//! The `launch.plan` request still says `display.hdr: false` for a stream, so adapters that
//! do not know this keep rendering SDR. An adapter that answers `hdr: true` renders HDR10 when
//! the game's environment carries `MSS_STREAM_HDR=1`, which MyGS sets only for an HDR stream.

/// The variable an HDR-asking extension reads at start; adapters cannot set `MYGS_*` themselves.
pub const STREAM_HDR_ENV: &str = "MSS_STREAM_HDR";

/// Whether this streamed launch lets the extension render HDR10: it asked, the receiver offered
/// HDR, and the resolved `display.hdr` setting is on.
pub fn source_hdr(asks: bool, receiver_hdr: bool, setting: bool) -> bool {
    asks && receiver_hdr && setting
}

/// The game environment entry for a session whose stream really runs in HDR.
pub fn environment(source_hdr: bool, stream_hdr: bool) -> Option<(String, String)> {
    (source_hdr && stream_hdr).then(|| (STREAM_HDR_ENV.into(), "1".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hdr_needs_the_ask_the_receiver_the_setting() {
        let mut hdr = Vec::new();
        for bits in 0..8u8 {
            let [a, r, s] = [0, 1, 2].map(|i| bits & (1 << i) != 0);
            if source_hdr(a, r, s) {
                hdr.push((a, r, s));
            }
        }
        assert_eq!(hdr, [(true, true, true)]);
    }

    #[test]
    fn sdr_path_sets_no_environment() {
        assert_eq!(environment(false, true), None);
        assert_eq!(environment(true, false), None);
        assert_eq!(
            environment(true, true),
            Some(("MSS_STREAM_HDR".into(), "1".into()))
        );
    }
}
