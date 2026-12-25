use mygs_android::demux::TsDemux;
fn ts(pid: u16, start: bool, cc: u8, data: &[u8]) -> Vec<u8> {
    let mut p = vec![0xff; 188];
    p[0] = 0x47;
    p[1] = ((pid >> 8) as u8) & 0x1f;
    if start {
        p[1] |= 0x40
    }
    p[2] = pid as u8;
    // Adaptation stuffing keeps PES bytes exact.
    let adaptation = 183 - data.len();
    p[3] = 0x30 | cc;
    p[4] = adaptation as u8;
    if adaptation > 0 {
        p[5] = 0
    }
    p[5 + adaptation..].copy_from_slice(data);
    p
}
fn pes(payload: &[u8]) -> Vec<u8> {
    let mut p = vec![0, 0, 1, 0xe0, 0, 0, 0x80, 0, 0];
    p.extend(payload);
    p
}
#[test]
fn accepts_chunks_split_inside_transport_packet() {
    let mut d = TsDemux::new();
    let mut bytes = ts(256, true, 0, &pes(&[0, 0, 0, 1, 0x65, 3]));
    bytes.extend(ts(256, true, 1, &pes(&[0, 0, 0, 1, 0x41, 4])));
    assert!(d.push(&bytes[..95]).unwrap().is_empty());
    let out = d.push(&bytes[95..]).unwrap();
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].data, vec![0, 0, 0, 1, 0x65, 3]);
    assert!(out[0].keyframe);
}
#[test]
fn drops_incomplete_pes_after_continuity_gap() {
    let mut d = TsDemux::new();
    assert!(
        d.push(&ts(256, true, 0, &pes(&[0, 0, 0, 1, 0x65, 1])))
            .unwrap()
            .is_empty()
    );
    assert!(d.push(&ts(256, false, 2, &[2, 3])).unwrap().is_empty());
    assert!(
        d.push(&ts(256, true, 3, &pes(&[0, 0, 0, 1, 0x41, 4])))
            .unwrap()
            .is_empty()
    );
    let out = d
        .push(&ts(256, true, 4, &pes(&[0, 0, 0, 1, 0x41, 5])))
        .unwrap();
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].data, vec![0, 0, 0, 1, 0x41, 4]);
}
#[test]
fn parser_memory_is_bounded_for_non_ts_input() {
    let mut d = TsDemux::new();
    for _ in 0..100 {
        assert!(d.push(&[8; 4096]).is_ok());
        assert!(d.buffered_bytes() < 188);
    }
    assert!(d.push(&vec![0; 5 * 1024 * 1024]).is_err());
}

#[test]
fn actual_ffmpeg_transport_stream_demuxes_to_decodable_h264() -> anyhow::Result<()> {
    use std::{
        io::Write,
        process::{Command, Stdio},
    };
    let fixture = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=160x90:rate=30",
            "-t",
            "0.5",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-tune",
            "zerolatency",
            "-f",
            "mpegts",
            "pipe:1",
        ])
        .output()?;
    assert!(
        fixture.status.success(),
        "{}",
        String::from_utf8_lossy(&fixture.stderr)
    );
    let mut demux = TsDemux::new();
    let mut video = Vec::new();
    let mut frames = 0;
    for chunk in fixture.stdout.chunks(137) {
        for unit in demux.push(chunk)? {
            video.extend(unit.data);
            frames += 1;
        }
    }
    assert!(frames >= 10);
    let mut decode = Command::new("ffmpeg")
        .args([
            "-v", "error", "-f", "h264", "-i", "pipe:0", "-f", "null", "-",
        ])
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    decode.stdin.take().unwrap().write_all(&video)?;
    let output = decode.wait_with_output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}
#[test]
fn patches_the_sps_only_when_asked() {
    let sps = [
        0x67, 0x64, 0x00, 0x20, 0xac, 0xd9, 0x40, 0x50, 0x05, 0xbb, 0x01, 0x10, 0x00, 0x00, 0x03,
        0x00, 0x10, 0x00, 0x00, 0x03, 0x07, 0x80, 0xf1, 0x83, 0x19, 0x60,
    ];
    let mut payload = vec![0, 0, 0, 1];
    payload.extend(sps);
    payload.extend([0, 0, 0, 1, 0x65, 0x88]);
    for patch in [false, true] {
        let mut d = TsDemux::new();
        d.patch_sps = patch;
        d.push(&ts(256, true, 0, &pes(&payload))).unwrap();
        let out = d
            .push(&ts(256, true, 1, &pes(&[0, 0, 0, 1, 0x41, 4])))
            .unwrap();
        // High (0x64) becomes Constrained High (constraint flags 0x0c) only when asked.
        assert_eq!(out[0].data[6], if patch { 0x0c } else { 0 });
        assert!(out[0].keyframe);
    }
}
