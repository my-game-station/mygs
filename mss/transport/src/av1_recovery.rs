//! AV1 restart detection on low-overhead (OBU) temporal units.

const SEQUENCE_HEADER: u8 = 1;
const FRAME_HEADER: u8 = 3;
const FRAME: u8 = 6;

/// OBUs of a temporal unit as (type, payload); None when the framing is broken.
fn obus(mut data: &[u8]) -> Option<Vec<(u8, &[u8])>> {
    let mut out = Vec::new();
    while let Some(&header) = data.first() {
        if header & 0x80 != 0 {
            return None;
        }
        let mut at = 1 + usize::from(header & 0x04 != 0);
        let size = if header & 0x02 == 0 {
            // Without a size field the OBU runs to the end of the unit.
            data.len().checked_sub(at)?
        } else {
            let mut size = 0u64;
            for shift in (0..56).step_by(7) {
                let byte = *data.get(at)?;
                at += 1;
                size |= u64::from(byte & 0x7f) << shift;
                if byte & 0x80 == 0 {
                    break;
                }
                if shift == 49 {
                    return None;
                }
            }
            usize::try_from(size).ok()?
        };
        let payload = data.get(at..at.checked_add(size)?)?;
        out.push(((header >> 3) & 0x0f, payload));
        data = &data[at + size..];
    }
    Some(out)
}

/// True when a temporal unit carries a sequence header and every frame header in it is a key
/// frame, at least one of them shown. Such a unit decodes with no earlier picture.
pub fn is_restart(data: &[u8]) -> bool {
    let Some(obus) = obus(data) else {
        return false;
    };
    // seq_profile(3) still_picture(1) reduced_still_picture_header(1)
    let mut reduced = None;
    let mut shown_key = false;
    for (kind, payload) in obus {
        match kind {
            SEQUENCE_HEADER => match payload.first() {
                Some(byte) => reduced = Some(byte & 0x08 != 0),
                None => return false,
            },
            FRAME_HEADER | FRAME => {
                let Some(reduced) = reduced else {
                    return false;
                };
                if reduced {
                    // A reduced still picture header is always a shown key frame.
                    shown_key = true;
                    continue;
                }
                // show_existing_frame(1) frame_type(2) show_frame(1); KEY_FRAME is 0.
                let Some(&byte) = payload.first() else {
                    return false;
                };
                if byte & 0x80 != 0 || (byte >> 5) & 0x03 != 0 {
                    return false;
                }
                shown_key |= byte & 0x10 != 0;
            }
            _ => {}
        }
    }
    shown_key
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn libaom_fixture_restarts_only_at_its_key_frames() {
        // libaom realtime 16x16, keyframe every 2: KEY, INTER, KEY, INTER.
        let stream = include_bytes!("../tests/fixtures/av1_key_every_2.obu");
        let mut starts = Vec::new();
        let mut at = 0;
        for (kind, payload) in obus(stream).unwrap() {
            let offset = payload.as_ptr() as usize - stream.as_ptr() as usize;
            if kind == 2 {
                starts.push(at);
            }
            at = offset + payload.len();
        }
        assert_eq!(starts.len(), 4);
        starts.push(stream.len());
        let restarts = starts
            .windows(2)
            .map(|w| is_restart(&stream[w[0]..w[1]]))
            .collect::<Vec<_>>();
        assert_eq!(restarts, [true, false, true, false]);
    }

    #[test]
    fn a_sequence_header_alone_is_not_a_restart() {
        // temporal delimiter, sequence header, then a frame OBU.
        let unit = |frame: u8| [0x12, 0x00, 0x0a, 0x01, 0x00, 0x32, 0x01, frame];
        assert!(is_restart(&unit(0x10)), "shown key frame");
        assert!(!is_restart(&unit(0x30)), "inter frame");
        assert!(!is_restart(&unit(0x00)), "hidden key frame");
        assert!(!is_restart(&unit(0x80)), "show existing frame");
        assert!(
            !is_restart(&[0x12, 0x00, 0x32, 0x01, 0x10]),
            "key frame without its sequence header"
        );
        let mut still = unit(0xff);
        still[4] = 0x08;
        assert!(is_restart(&still), "reduced still picture header");
        assert!(!is_restart(&unit(0x10)[..7]), "truncated unit");
        assert!(!is_restart(&[0x92, 0x00]), "forbidden bit");
        assert!(!is_restart(&[
            0x0a, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80
        ]));
    }

    #[test]
    fn gate_drops_inter_frames_until_a_key_frame() {
        let mut gate = crate::hevc_recovery::KeyframeGate::av1();
        let inter = [0x12, 0x00, 0x32, 0x01, 0x30];
        let key = [0x12, 0x00, 0x0a, 0x01, 0x00, 0x32, 0x01, 0x10];
        assert!(!gate.accept(&inter));
        assert!(gate.accept(&key));
        assert!(gate.accept(&inter));
        gate.discontinuity();
        assert!(!gate.accept(&inter));
        assert!(gate.accept(&key));
        assert_eq!((gate.gated, gate.recovered), (2, 2));
    }
}
