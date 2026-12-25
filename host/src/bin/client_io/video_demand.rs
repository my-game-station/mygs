//! Size of an ordered picture for bitrate adaptation. Decoder input and wire
//! goodput retain the original bytes. Unknown framing gets the full byte count.
use mss_media::VideoCodec;

const MAX_UNITS: usize = 4096;

pub(super) fn image_bytes(codec: VideoCodec, payload: &[u8]) -> usize {
    if payload.len() > mss_transport::MAX_FRAME {
        return payload.len();
    }
    match codec {
        VideoCodec::Av1 => obu_bytes(payload),
        VideoCodec::H264 | VideoCodec::Hevc => annex_b_bytes(codec, payload),
    }
    .unwrap_or(payload.len())
}

/// Return (start, end) of the next three- or four-byte start code.
fn start_code(bytes: &[u8]) -> Option<(usize, usize)> {
    let mut i = 2;
    while i < bytes.len() {
        // Search for 1, which skips the long zero runs produced by Intel CBR.
        i += bytes[i..].iter().position(|&b| b == 1)?;
        if bytes[i - 2..i] == [0, 0] {
            let prefix = if i >= 3 && bytes[i - 3] == 0 { 4 } else { 3 };
            return Some((i + 1 - prefix, i + 1));
        }
        i += 1;
    }
    None
}

fn without_trailing_zeros(mut bytes: &[u8]) -> &[u8] {
    // Skip frame-sized CBR tails in blocks before searching for start codes.
    while bytes.last_chunk::<32>() == Some(&[0; 32]) {
        bytes = &bytes[..bytes.len() - 32];
    }
    &bytes[..bytes.iter().rposition(|&b| b != 0).map_or(0, |i| i + 1)]
}

fn annex_b_bytes(codec: VideoCodec, bytes: &[u8]) -> Option<usize> {
    let bytes = without_trailing_zeros(bytes);
    let (start, end) = start_code(bytes)?;
    if bytes[..start].iter().any(|&b| b != 0) {
        return None;
    }
    let mut prefix = end - start;
    let mut rest = &bytes[end..];
    let mut total = 0;
    for _ in 0..MAX_UNITS {
        let next = start_code(rest);
        let ebsp = &rest[..next.map_or(rest.len(), |(start, _)| start)];
        // An RBSP ends with its stop bit. Annex B permits trailing_zero_8bits
        // after the NAL; in particular VA CBR can append nearly a whole frame
        // of zeros after a short coded slice without emitting a filler NAL.
        let nal = without_trailing_zeros(ebsp);
        let header = *nal.first()?;
        if header & 0x80 != 0 {
            return None;
        }
        let (header_len, filler) = match codec {
            VideoCodec::H264 if header & 31 != 0 => (1, header == 12),
            VideoCodec::Hevc if nal.get(1).is_some_and(|b| b & 7 != 0) => (2, header >> 1 == 38),
            _ => return None,
        };
        let body = &nal[header_len..];
        if body.is_empty() {
            return None;
        }
        // filler_data_rbsp is ff_byte[] followed by rbsp_trailing_bits.
        let is_filler = filler
            && body
                .split_last()
                .is_some_and(|(&stop, fill)| stop == 0x80 && fill.iter().all(|&b| b == 0xff));
        if !is_filler {
            total += prefix + nal.len();
        }
        let Some((start, end)) = next else {
            return Some(total);
        };
        prefix = end - start;
        rest = &rest[end..];
    }
    None
}

fn obu_bytes(mut bytes: &[u8]) -> Option<usize> {
    let mut total = 0;
    for _ in 0..MAX_UNITS {
        let unit_start = bytes.len();
        let (&header, rest) = bytes.split_first()?;
        // The negotiated low-overhead OBU stream has explicit sizes; check
        // the forbidden/reserved bits before interpreting a padding header.
        if header & 0x83 != 2 {
            return None;
        }
        bytes = rest;
        if header & 4 != 0 {
            let (&extension, rest) = bytes.split_first()?;
            if extension & 7 != 0 {
                return None;
            }
            bytes = rest;
        }
        let end = bytes.iter().take(8).position(|b| b & 0x80 == 0)?;
        let mut size = 0u64;
        for (i, b) in bytes[..=end].iter().enumerate() {
            size |= u64::from(b & 0x7f) << (7 * i);
        }
        let size = usize::try_from(size).ok()?;
        bytes = bytes[end + 1..].get(size..)?;
        if (header >> 3) & 15 != 15 {
            total += unit_start - bytes.len();
        }
        if bytes.is_empty() {
            return Some(total);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use VideoCodec::*;

    #[test]
    fn annex_b_subtracts_filler_and_trailing_zero_bytes_per_nal() {
        for (codec, slice, fill) in [
            (H264, &b"\x61"[..], &b"\x0c"[..]),
            (Hevc, &b"\x02\x01"[..], &b"\x4c\x01"[..]),
        ] {
            let coded = [b"\x00\x00\x00\x01", slice, b"\x14\x00\x00\x03\x00\x80"].concat();
            let padding = [b"\x00\x00\x01", fill, b"\xff\xff\x80"].concat();
            let mut frame = coded.clone();
            frame.extend_from_slice(&padding);
            frame.extend_from_slice(&coded);
            frame.resize(42_000, 0);
            assert_eq!(image_bytes(codec, &frame), 2 * coded.len());
            assert_eq!(image_bytes(codec, &padding), 0);
        }
    }

    #[test]
    fn obu_sizes_exclude_only_padding_including_extension_and_multibyte_lengths() {
        let picture = b"\x32\x04\x7a\x00\x00\x00";
        let mut tu = picture.to_vec();
        tu.extend([0x7e, 0x20, 0x84, 1]);
        tu.extend([0; 132]);
        tu.extend_from_slice(picture);
        assert_eq!(image_bytes(Av1, &tu), 2 * picture.len());
        assert_eq!(image_bytes(Av1, &[0x7a, 0]), 0);
    }

    #[test]
    fn malformed_or_over_budget_units_keep_the_full_byte_count() {
        for (codec, bytes) in [
            (Av1, &b"\x7a\x08\x00"[..]),
            (Av1, b"\x7e\x01\x00"),
            (Av1, b"\x7a\xff\xff\xff\xff\xff\xff\xff\xff\x00"),
            (Av1, b"\x78"),
            (H264, b"\x00\x00\x01\x0cBAD\x80"),
            (Hevc, b"\x00\x00\x01\x4c"),
            (Hevc, b"\x00\x00\x01\x4c\x00\x80"),
        ] {
            assert_eq!(image_bytes(codec, bytes), bytes.len());
        }
        let pathological = [0x7a, 0].repeat(MAX_UNITS + 1);
        assert_eq!(image_bytes(Av1, &pathological), pathological.len());
    }
}
