//! CPU reference-chain regressions. Codec fixture is explicit libx264 testsrc2.
use super::*;
use mss_transport::{AccessUnitEncoder, MediaFrame, MediaKind};

const IDR: &[u8] = &[
    0, 0, 0, 1, 0x67, 66, 0, 30, 0x80, 0, 0, 1, 0x68, 0xc0, 0, 0, 1, 0x65, 0xb8,
];
const P: &[u8] = &[0, 0, 1, 0x41, 0xe0];
fn feed(
    rx: &mut SessionMedia,
    tx: &mut AccessUnitEncoder,
    epoch: u64,
    pts: u64,
    data: &[u8],
    now: Instant,
) {
    for frame in tx.encode(epoch, pts, data).unwrap() {
        rx.accept(frame, now).unwrap();
    }
}
#[test]
fn missing_reference_gates_dependents_and_resumes_with_exact_pts_and_cached_headers() {
    let start = Instant::now();
    let mut tx = AccessUnitEncoder::default();
    let mut rx =
        SessionMedia::for_codec(7, mss_media::VideoCodec::H264).require_source_timestamps();
    feed(&mut rx, &mut tx, 7, 100, IDR, start);
    assert_eq!(rx.drain_timed(start).unwrap()[0][0].payload, IDR);
    tx.encode(7, 200, P).unwrap(); // Deliberately missing reference AU1.
    feed(&mut rx, &mut tx, 7, 300, P, start);
    rx.accept(
        MediaFrame {
            kind: MediaKind::Audio,
            epoch: 7,
            frame_id: 0,
            pts_ns: Some(95),
            payload: vec![0; 960],
        },
        start,
    )
    .unwrap();
    let [video, audio] = rx.drain_timed(start + Duration::from_millis(26)).unwrap();
    assert!(
        video.is_empty(),
        "dependent AU after a gap must not reach the decoder"
    );
    assert_eq!(audio.len(), 1);
    assert_eq!(audio[0].pts_ns, Some(95));
    feed(
        &mut rx,
        &mut tx,
        7,
        400,
        &[0, 0, 1, 0x65, 0xb8],
        start + Duration::from_millis(30),
    );
    let [video, _] = rx.drain_timed(start + Duration::from_millis(30)).unwrap();
    assert_eq!(video.len(), 1);
    assert_eq!(video[0].pts_ns, Some(400));
    assert!(video[0].payload.windows(5).any(|n| n == [0, 0, 0, 1, 0x67]));
    assert!(video[0].payload.windows(5).any(|n| n == [0, 0, 0, 1, 0x68]));
}
#[test]
fn an_old_epoch_cannot_seed_the_new_h264_recovery_cache() {
    let now = Instant::now();
    let mut old = AccessUnitEncoder::default();
    let mut current = AccessUnitEncoder::default();
    let mut rx =
        SessionMedia::for_codec(8, mss_media::VideoCodec::H264).require_source_timestamps();
    feed(&mut rx, &mut old, 7, 100, IDR, now);
    feed(&mut rx, &mut current, 8, 200, &[0, 0, 1, 0x65, 0xb8], now);
    assert!(
        rx.drain_timed(now).unwrap()[0].is_empty(),
        "unvalidated IDR cannot use another epoch's SPS/PPS"
    );
    feed(&mut rx, &mut current, 8, 300, IDR, now);
    assert_eq!(rx.drain_timed(now).unwrap()[0][0].pts_ns, Some(300));
}
#[test]
fn a_missing_real_idr_never_produces_damaged_reference_pixels_after_recovery() {
    let encoded = std::process::Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=160x96:rate=30",
            "-frames:v",
            "12",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-tune",
            "zerolatency",
            "-g",
            "4",
            "-bf",
            "0",
            "-x264-params",
            "aud=1:scenecut=0:repeat-headers=1",
            "-f",
            "h264",
            "pipe:1",
        ])
        .output()
        .unwrap();
    assert!(encoded.status.success());
    let bytes = encoded.stdout;
    let mut starts = bytes
        .windows(5)
        .enumerate()
        .filter_map(|(i, w)| (w[..4] == [0, 0, 0, 1] && w[4] & 31 == 9).then_some(i))
        .collect::<Vec<_>>();
    assert_eq!(starts.len(), 12);
    starts.push(bytes.len());
    let now = Instant::now();
    let mut tx = AccessUnitEncoder::default();
    let mut rx =
        SessionMedia::for_codec(7, mss_media::VideoCodec::H264).require_source_timestamps();
    let mut delivered = Vec::new();
    for id in 0..12 {
        let at = now + Duration::from_millis(id as u64 * 34);
        let pts = 123_456_789 + id as u64 * 33_333_333;
        let frames = tx
            .encode(7, pts, &bytes[starts[id]..starts[id + 1]])
            .unwrap();
        if id != 4 {
            for frame in frames {
                rx.accept(frame, at).unwrap();
            }
        }
        delivered.extend(rx.drain_timed(at).unwrap()[0].clone());
    }
    let ids = [0, 1, 2, 3, 8, 9, 10, 11];
    assert_eq!(
        delivered
            .iter()
            .map(|b| b.pts_ns.unwrap())
            .collect::<Vec<_>>(),
        ids.map(|id| 123_456_789 + id * 33_333_333)
    );
    // This generator has exactly one non-reordered frame per AUD-delimited AU.
    // Identity comes from the asserted source PTS above, not an inferred real trace order.
    let decode = |data: &[u8]| -> Vec<String> {
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), data).unwrap();
        let result = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-f", "h264", "-i"])
            .arg(file.path())
            .args(["-f", "framemd5", "pipe:1"])
            .output()
            .unwrap();
        assert!(result.status.success());
        String::from_utf8(result.stdout)
            .unwrap()
            .lines()
            .filter(|l| !l.starts_with('#'))
            .map(|l| l.rsplit(',').next().unwrap().trim().to_string())
            .collect()
    };
    let original = decode(&bytes);
    assert_eq!(original.len(), 12);
    let actual = decode(
        &delivered
            .into_iter()
            .flat_map(|b| b.payload)
            .collect::<Vec<_>>(),
    );
    assert_eq!(actual, ids.map(|id| original[id as usize].clone()));
}
