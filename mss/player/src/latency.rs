//! Frame-time figures for the stream stats.
/// Frames needed before a 1% low means anything.
pub const LOW_MIN_FRAMES: usize = 30;
/// From frame times in nanoseconds: the 1% low as frames per second (the frame time 99% of
/// frames are at or under, nearest rank) and the worst frame time in ms. None below
/// [`LOW_MIN_FRAMES`] frames. The same maths as the Android receiver's FrameTimeWindow.
pub fn one_percent_low(frame_ns: &[u64]) -> Option<(f64, f64)> {
    if frame_ns.len() < LOW_MIN_FRAMES {
        return None;
    }
    let mut sorted = frame_ns.to_vec();
    sorted.sort_unstable();
    let rank = (sorted.len() * 99).div_ceil(100) - 1;
    let worst = *sorted.last()?;
    (sorted[rank] > 0).then(|| (1e9 / sorted[rank] as f64, worst as f64 / 1e6))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn one_percent_low_is_the_nearest_rank_frame_time() {
        assert_eq!(one_percent_low(&[16_000_000; 29]), None);
        let (low, worst) = one_percent_low(&[16_000_000; 100]).unwrap();
        assert!((low - 62.5).abs() < 1e-9 && worst == 16.0);
        let mut one_slow = vec![16_000_000; 99];
        one_slow.push(50_000_000);
        let (low, worst) = one_percent_low(&one_slow).unwrap();
        assert!((low - 62.5).abs() < 1e-9 && worst == 50.0);
        let mut two_slow = vec![16_000_000; 98];
        two_slow.extend([50_000_000, 40_000_000]);
        assert!((one_percent_low(&two_slow).unwrap().0 - 25.0).abs() < 1e-9);
    }
}
