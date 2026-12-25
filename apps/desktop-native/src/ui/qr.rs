//! Byte-mode QR with medium error correction. Match the mask selection of
//! the desktop's qrcode-generator, while retaining UTF-8 for device names.
//! Scores only affect the choice among eight valid QR encodings.
use iced::widget::image;
use qrcode::{
    Color, EcLevel, Version,
    bits::Bits,
    canvas::{Canvas, MaskPattern},
    ec,
};

const MASKS: [MaskPattern; 8] = {
    use MaskPattern::*;
    [
        Checkerboard,
        HorizontalLines,
        VerticalLines,
        DiagonalLines,
        LargeCheckerboard,
        Fields,
        Diamonds,
        Meadow,
    ]
};

fn matrix(bytes: &[u8]) -> Option<(usize, Vec<Color>)> {
    if bytes.is_empty() || bytes.len() > 2331 {
        return None;
    }
    let bits = (1..=40).find_map(|v| {
        let mut bits = Bits::new(Version::Normal(v));
        bits.push_byte_data(bytes).ok()?;
        bits.push_terminator(EcLevel::M).ok()?;
        Some(bits)
    })?;
    let version = bits.version();
    let width = version.width() as usize;
    let (data, check) = ec::construct_codewords(&bits.into_bytes(), version, EcLevel::M).ok()?;
    let mut canvas = Canvas::new(version, EcLevel::M);
    canvas.draw_all_functional_patterns();
    canvas.draw_data(&data, &check);
    let best = MASKS
        .into_iter()
        .map(|mask| {
            let mut choice = canvas.clone();
            choice.apply_mask(mask);
            choice.into_colors()
        })
        .min_by_key(|cells| cost(width, cells))?;
    Some((width, best))
}

// The web encoder compares trial symbols before filling the format and
// version strips. Keep these blanks out of the returned production symbol.
fn cost(n: usize, cells: &[Color]) -> usize {
    let mut bits: Vec<_> = cells.iter().map(|v| *v == Color::Dark).collect();
    for i in (0..9).filter(|i| *i != 6).chain(n - 8..n) {
        bits[8 * n + i] = false;
        bits[i * n + 8] = false;
    }
    if n >= 45 {
        for i in 0..6 {
            for j in n - 11..n - 8 {
                bits[i * n + j] = false;
                bits[j * n + i] = false;
            }
        }
    }
    let mut penalty = 0;
    let mut dark = 0usize;
    for (at, &value) in bits.iter().enumerate() {
        let (x, y) = (at % n, at / n);
        dark += usize::from(value);
        let mut neighbors = 0;
        for row in y.saturating_sub(1)..=(y + 1).min(n - 1) {
            for col in x.saturating_sub(1)..=(x + 1).min(n - 1) {
                neighbors += usize::from(bits[row * n + col] == value);
            }
        }
        if neighbors >= 7 {
            penalty += neighbors - 3;
        }
        if x > 0
            && y > 0
            && [at - 1, at - n, at - n - 1]
                .iter()
                .all(|&i| bits[i] == value)
        {
            penalty += 3;
        }
        for (left, stride) in [(n - x, 1), (n - y, n)] {
            if left >= 7
                && (0..7).fold(0u8, |a, i| (a << 1) | u8::from(bits[at + i * stride])) == 0b1011101
            {
                penalty += 40;
            }
        }
    }
    // Multiply by the module count to retain the exact dark-balance penalty.
    penalty * n * n + 100 * (dark * 2).abs_diff(n * n)
}

fn render(value: &str, cell: usize, margin: usize) -> Option<image::Handle> {
    let (width, bits) = matrix(value.as_bytes())?;
    let edge = width * cell + 2 * margin;
    let mut pixels = vec![255; edge * edge * 4];
    for (i, c) in bits.into_iter().enumerate() {
        if c == Color::Dark {
            let offset = (margin + i / width * cell) * edge + margin + i % width * cell;
            for y in 0..cell {
                for x in 0..cell {
                    let start = (offset + y * edge + x) * 4;
                    pixels[start..start + 3].fill(0);
                }
            }
        }
    }
    Some(image::Handle::from_rgba(edge as u32, edge as u32, pixels))
}

pub fn sign_in(value: &str) -> Option<image::Handle> {
    if value.starts_with("data:image/") {
        return match super::cover::Art::from_data_url(value)? {
            super::cover::Art::Image(image) => Some(image),
            _ => None,
        };
    }
    render(value, 6, 24)
}

#[test]
fn matches_browser_byte_mode_across_versions_and_digit_only_input() {
    // FNV-1a of the source module booleans, from qrcode-generator 2.0.4.
    for (input, size, hash) in [
        ("Hello".to_owned(), 21, 1151192689u32),
        ("12345678901234567890".to_owned(), 25, 1903317319),
        ("abc".repeat(45), 49, 1021849579),
        ("abcdef".repeat(48), 69, 1470662601),
    ] {
        let (n, bits) = matrix(input.as_bytes()).unwrap();
        let digest = bits.iter().fold(2166136261u32, |h, c| {
            (h ^ u32::from(*c == Color::Dark)).wrapping_mul(16777619)
        });
        assert_eq!((n, digest), (size, hash));
    }
    assert!(matrix(&[0; 2332]).is_none());
}
