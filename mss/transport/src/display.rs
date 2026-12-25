//! The session's automatic display target. Clients supply screen and decoder facts.

/// Pick the supported dimensions nearest to the current display. When the
/// platform only reports the current size, use the nearest valid even dimensions.
pub fn closest_resolution(
    [width, height]: [u32; 2],
    supported: impl IntoIterator<Item = [u32; 2]>,
) -> Option<[u32; 2]> {
    if width == 0 || height == 0 {
        return None;
    }
    supported
        .into_iter()
        .filter(|mode| {
            mode.iter()
                .all(|n| (64..=8192).contains(n) && n.is_multiple_of(2))
        })
        .min_by_key(|&[w, h]| {
            (
                u64::from(w.abs_diff(width))
                    .pow(2)
                    .saturating_add(u64::from(h.abs_diff(height)).pow(2)),
                w,
                h,
            )
        })
        .or_else(|| Some([width, height].map(|n| n.clamp(64, 8192) & !1)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn current_mode_and_closest_supported_mode() {
        let modes = [[1920, 1080], [2560, 1440], [3440, 1440]];
        assert_eq!(closest_resolution([3440, 1440], modes), Some([3440, 1440]));
        assert_eq!(closest_resolution([3000, 1440], modes), Some([2560, 1440]));
        assert_eq!(closest_resolution([1367, 769], []), Some([1366, 768]));
        assert_eq!(closest_resolution([0, 0], []), None);
    }
}
