/// Physical USB-HID/SDL scancodes to Linux evdev positions. Never uses keysyms.
/// Unsupported extended usages are omitted rather than guessed.
pub fn scancode_to_evdev(scan: u32) -> Option<u16> {
    const LETTERS: [u16; 26] = [
        30, 48, 46, 32, 18, 33, 34, 35, 23, 36, 37, 38, 50, 49, 24, 25, 16, 19, 31, 20, 22, 47, 17,
        45, 21, 44,
    ];
    match scan {
        4..=29 => Some(LETTERS[(scan - 4) as usize]),
        30..=38 => Some((scan - 28) as u16),
        39 => Some(11),
        40 => Some(28),
        41 => Some(1),
        42 => Some(14),
        43 => Some(15),
        44 => Some(57),
        45 => Some(12),
        46 => Some(13),
        47 => Some(26),
        48 => Some(27),
        49 | 50 => Some(43),
        51 => Some(39),
        52 => Some(40),
        53 => Some(41),
        54 => Some(51),
        55 => Some(52),
        56 => Some(53),
        57 => Some(58),
        58..=67 => Some((scan + 1) as u16),
        68 => Some(87),
        69 => Some(88),
        70 => Some(99),
        71 => Some(70),
        72 => Some(119),
        73 => Some(110),
        74 => Some(102),
        75 => Some(104),
        76 => Some(111),
        77 => Some(107),
        78 => Some(109),
        79 => Some(106),
        80 => Some(105),
        81 => Some(108),
        82 => Some(103),
        83 => Some(69),
        84 => Some(98),
        85 => Some(55),
        86 => Some(74),
        87 => Some(78),
        88 => Some(96),
        89 => Some(79),
        90 => Some(80),
        91 => Some(81),
        92 => Some(75),
        93 => Some(76),
        94 => Some(77),
        95 => Some(71),
        96 => Some(72),
        97 => Some(73),
        98 => Some(82),
        99 => Some(83),
        100 => Some(86),
        101 => Some(127),
        102 => Some(116),
        103 => Some(117),
        104..=115 => Some((scan + 79) as u16),
        127 => Some(113),
        128 => Some(115),
        129 => Some(114),
        224 => Some(29),
        225 => Some(42),
        226 => Some(56),
        227 => Some(125),
        228 => Some(97),
        229 => Some(54),
        230 => Some(100),
        231 => Some(126),
        _ => None,
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn positions_not_keysyms() {
        assert_eq!(scancode_to_evdev(4), Some(30));
        assert_eq!(scancode_to_evdev(20), Some(16));
        assert_eq!(scancode_to_evdev(29), Some(44));
        assert_eq!(scancode_to_evdev(228), Some(97));
        assert_eq!(scancode_to_evdev(9999), None);
    }
}
