mod common;
use mss_media::{IvfPlayback, IvfReader, MAX_IVF_ACCESS_UNIT};
use tokio::io::{AsyncWriteExt, duplex};
fn header() -> Vec<u8> {
    let mut v = vec![0; 32];
    v[..4].copy_from_slice(b"DKIF");
    v[6..8].copy_from_slice(&32u16.to_le_bytes());
    v[8..12].copy_from_slice(b"AV01");
    v[12..14].copy_from_slice(&160u16.to_le_bytes());
    v[14..16].copy_from_slice(&96u16.to_le_bytes());
    v[16..20].copy_from_slice(&30u32.to_le_bytes());
    v[20..24].copy_from_slice(&1u32.to_le_bytes());
    v
}
fn frame(timestamp: u64, data: &[u8]) -> Vec<u8> {
    let mut v = (data.len() as u32).to_le_bytes().to_vec();
    v.extend(timestamp.to_le_bytes());
    v.extend(data);
    v
}
#[tokio::test]
async fn reconstructs_independent_units_and_preserves_timestamps() {
    let mut source = header();
    source.extend(frame(20, &[1, 2]));
    source.extend(frame(25, &[3, 4, 5]));
    let mut reader = IvfReader::new(std::io::Cursor::new(source.clone()));
    let first = reader.next_access_unit().await.unwrap().unwrap();
    let second = reader.next_access_unit().await.unwrap().unwrap();
    assert_eq!(&second[36..44], &25u64.to_le_bytes());
    assert!(reader.next_access_unit().await.unwrap().is_none());
    let mut playback = IvfPlayback::new();
    let mut output = playback.push(&first).unwrap();
    output.extend(playback.push(&second).unwrap());
    assert_eq!(output, source);
}
#[tokio::test]
async fn rejects_malformed_and_truncated_inputs_before_large_allocation() {
    for offset in [0, 4, 6, 8, 12, 16, 20] {
        let mut h = header();
        if offset >= 12 {
            h[offset..offset + 4].fill(0);
        } else {
            h[offset] ^= 255;
        }
        let mut r = IvfReader::new(std::io::Cursor::new(h));
        assert!(
            r.next_access_unit().await.is_err(),
            "header offset {offset}"
        );
    }
    let mut h = header();
    h.extend((MAX_IVF_ACCESS_UNIT as u32).to_le_bytes());
    h.extend(0u64.to_le_bytes());
    assert!(
        IvfReader::new(std::io::Cursor::new(h))
            .next_access_unit()
            .await
            .is_err()
    );
    for extra in [vec![0; 3], frame(0, &[1, 2])[..13].to_vec()] {
        let mut h = header();
        h.extend(extra);
        assert!(
            IvfReader::new(std::io::Cursor::new(h))
                .next_access_unit()
                .await
                .is_err()
        );
    }
}
#[tokio::test]
async fn slow_declared_payload_does_not_accept_an_incomplete_access_unit() {
    let (mut tx, rx) = duplex(128);
    let mut h = header();
    h.extend(100u32.to_le_bytes());
    h.extend(10u64.to_le_bytes());
    tx.write_all(&h).await.unwrap();
    drop(tx);
    let mut reader = IvfReader::new(rx);
    assert!(reader.next_access_unit().await.is_err());
}
#[test]
fn playback_rejects_changed_configuration_and_trailing_data() {
    let mut unit = header();
    unit.extend(frame(1, &[8]));
    let mut playback = IvfPlayback::new();
    playback.push(&unit).unwrap();
    let mut changed = unit.clone();
    changed[12..14].copy_from_slice(&320u16.to_le_bytes());
    assert!(playback.push(&changed).is_err());
    unit.push(9);
    assert!(IvfPlayback::new().push(&unit).is_err());
}
#[tokio::test]
async fn losing_one_whole_access_unit_keeps_next_real_av1_keyframe_decodable() {
    use mss_media::*;
    let cfg = VideoConfig {
        width: 160,
        height: 96,
        fps: 10,
        bitrate_kbps: 500,
        encoder: Encoder::Software,
        codec: VideoCodec::Av1,
        container: VideoContainer::Ivf,
        ..Default::default()
    };
    let mut plan = build_video_plan(&VideoSource::TestPattern, &cfg, Some(6)).unwrap();
    let g = plan.args.iter().position(|x| x == "-g").unwrap();
    plan.args[g + 1] = "1".into();
    let encoded = plan.command().unwrap().output().unwrap();
    assert!(
        encoded.status.success(),
        "{}",
        String::from_utf8_lossy(&encoded.stderr)
    );
    let mut reader = IvfReader::new(std::io::Cursor::new(encoded.stdout));
    let mut units = vec![];
    while let Some(unit) = reader.next_access_unit().await.unwrap() {
        units.push(unit);
    }
    assert_eq!(units.len(), 6);
    let mut playback = IvfPlayback::new();
    let mut repaired = vec![];
    for (i, unit) in units.iter().enumerate() {
        if i != 2 {
            repaired.extend(playback.push(unit).unwrap());
        }
    }
    let decoded = common::decode_rgb24(repaired, &["-fps_mode", "passthrough"]);
    assert_eq!(decoded.len(), 160 * 96 * 3 * 5);
}
