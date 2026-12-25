//! The few lines of protobuf reading the stores' own file lists need.

pub enum Field<'a> {
    Number(u64),
    Bytes(&'a [u8]),
}

impl<'a> Field<'a> {
    pub fn number(&self) -> Option<u64> {
        match self {
            Self::Number(n) => Some(*n),
            Self::Bytes(_) => None,
        }
    }
    pub fn bytes(&self) -> Option<&'a [u8]> {
        match self {
            Self::Bytes(b) => Some(b),
            Self::Number(_) => None,
        }
    }
}

fn varint(bytes: &mut &[u8]) -> Option<u64> {
    let mut value = 0u64;
    for shift in (0..64).step_by(7) {
        let (byte, rest) = bytes.split_first()?;
        *bytes = rest;
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Some(value);
        }
    }
    None
}

/// A message's fields in order, or `None` when it is not one whole message.
pub fn fields(mut bytes: &[u8]) -> Option<Vec<(u64, Field<'_>)>> {
    let mut out = Vec::new();
    while !bytes.is_empty() {
        let key = varint(&mut bytes)?;
        let length = match key & 7 {
            0 => {
                out.push((key >> 3, Field::Number(varint(&mut bytes)?)));
                continue;
            }
            1 => 8,
            2 => usize::try_from(varint(&mut bytes)?).ok()?,
            5 => 4,
            _ => return None,
        };
        let (taken, rest) = bytes.split_at_checked(length)?;
        bytes = rest;
        out.push((key >> 3, Field::Bytes(taken)));
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_reads_whole_or_not_at_all() {
        let message = [0x08, 0x96, 0x01, 0x12, 0x02, b'h', b'i', 0x1d, 1, 2, 3, 4];
        let read = fields(&message).unwrap();
        assert_eq!(read[0].1.number(), Some(150));
        assert_eq!((read[1].0, read[1].1.bytes()), (2, Some(&b"hi"[..])));
        assert_eq!(read[2].1.bytes().unwrap().len(), 4);
        for cut in [1, 2, 4, 6, 9] {
            assert!(fields(&message[..cut]).is_none(), "{cut}");
        }
        assert!(fields(&[0xff; 12]).is_none());
        assert!(fields(&[0x12, 0xff, 0xff, 0xff, 0xff, 0x0f]).is_none());
    }
}
