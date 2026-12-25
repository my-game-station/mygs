// Adapted from Xalia Win32, Copyright (c) 2022 Esme Povirk. MIT, see ../../../LICENSE-Xalia.
//! Common control messages >= WM_USER are not marshalled across processes.
//! Encode the recipient's ABI explicitly, including padding, without casting local pointers.
use super::Rect;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Layout {
    Tab,
    Header,
    Tree,
    List,
}
use Layout::*;
pub(super) fn put(b: &mut [u8], at: usize, n: i32) {
    b[at..at + 4].copy_from_slice(&n.to_le_bytes())
}
pub(super) fn get(b: &[u8], at: usize) -> i32 {
    i32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}
fn pointer(b: &mut [u8], at: usize, n: usize, wide: bool) {
    let len = if wide { 8 } else { 4 };
    b[at..at + len].copy_from_slice(&(n as u64).to_le_bytes()[..len])
}
pub(super) fn item(kind: Layout, wide: bool, address: usize, id: usize) -> Vec<u8> {
    // size, pszText, cchTextMax
    let (size, text, count) = match (kind, wide) {
        (Tab, false) => (28, 12, 16),
        (Tab, true) => (40, 16, 24),
        (Header, false) => (48, 8, 16),
        (Header, true) => (72, 8, 24),
        (Tree, false) => (60, 16, 20),
        (Tree, true) => (80, 24, 32),
        (List, false) => (60, 20, 24),
        (List, true) => (88, 24, 32),
    };
    let mut b = vec![0; size + 512];
    put(
        &mut b,
        0,
        match kind {
            Header => 2,
            Tree => 0x49,
            _ => 1,
        },
    );
    pointer(&mut b, text, address + size, wide);
    put(&mut b, count, 256);
    match kind {
        Tree => {
            pointer(&mut b, if wide { 8 } else { 4 }, id, wide);
            put(&mut b, if wide { 20 } else { 12 }, 65535)
        }
        List => put(&mut b, 4, id as i32),
        _ => (),
    }
    b
}
pub(super) fn toggle(wide: bool, old: i32) -> Vec<u8> {
    let mut b = vec![0; if wide { 88 } else { 60 }];
    put(
        &mut b,
        12,
        if old & 0xf000 == 0x2000 {
            0x1000
        } else {
            0x2000
        },
    );
    put(&mut b, 16, 0xf000);
    b
}
pub(super) fn string(bytes: &[u8]) -> String {
    String::from_utf16_lossy(
        &bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .take_while(|&c| c != 0)
            .collect::<Vec<_>>(),
    )
}
pub(super) fn rect(bytes: &[u8]) -> Rect {
    let x = get(bytes, 0);
    let y = get(bytes, 4);
    Rect {
        x,
        y,
        width: get(bytes, 8).saturating_sub(x),
        height: get(bytes, 12).saturating_sub(y),
    }
}
#[cfg(windows)]
mod memory;
#[cfg(windows)]
pub(super) use memory::Remote;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_and_wow64() {
        for (k, len32, len64, ptr32, ptr64) in [
            (Tab, 28, 40, 12, 16),
            (Header, 48, 72, 8, 8),
            (Tree, 60, 80, 16, 24),
            (List, 60, 88, 20, 24),
        ] {
            let a = item(k, false, 0x81000000, 12);
            let b = item(k, true, 0x100000000, 12);
            assert_eq!((a.len(), b.len()), (len32 + 512, len64 + 512));
            assert_eq!(get(&a, ptr32) as usize & 0xffffffff, 0x81000000 + len32);
            assert_eq!(get(&b, ptr64), len64 as i32);
            assert_eq!(get(&b, ptr64 + 4), 1);
            if k == Tree {
                assert_eq!(get(&a, 4), 12);
                assert_eq!(get(&b, 20), 65535)
            }
        }
        assert_eq!(get(&toggle(true, 0x2004), 12), 4096);
        assert_eq!(get(&toggle(false, 4096), 12), 8192);
        assert_eq!(string(&[65, 0, 0, 0, 66, 0]), "A");
        let mut bytes = [0; 16];
        put(&mut bytes, 0, -4);
        assert_eq!(rect(&bytes).width, 4)
    }
}
