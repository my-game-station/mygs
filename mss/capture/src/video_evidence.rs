//! Pixel evidence at the actual post-rate/scale encoder boundary.
use anyhow::{Context, Result, ensure};
use gst_video::prelude::*;

pub(crate) fn raw_sample(
    trace: &mss_media::diagnostics::Recorder,
    buffer: &gst::BufferRef,
    caps: &gst::CapsRef,
) -> Result<()> {
    let pts = buffer.pts().context("raw sample PTS")?.nseconds();
    let vi = gst_video::VideoInfo::from_caps(caps)?;
    let (format, row_bytes) = match vi.format() {
        gst_video::VideoFormat::Nv12 => ("nv12", vi.width() as usize),
        gst_video::VideoFormat::P01010le => ("p010le", vi.width() as usize * 2),
        _ => anyhow::bail!("raw sample requires NV12 or P010"),
    };
    let size = row_bytes
        .checked_mul(vi.height() as usize)
        .and_then(|n| n.checked_mul(3))
        .map(|n| n / 2)
        .context("sample size overflow")?;
    ensure!(
        size <= mss_media::diagnostics::MAX_PIXEL_BYTES,
        "raw diagnostic sample exceeds pixel bound"
    );
    let f = gst_video::VideoFrameRef::from_buffer_ref_readable(buffer, &vi)?;
    let mut data = Vec::with_capacity(size);
    for plane in 0..2 {
        let stride = usize::try_from(f.plane_stride()[plane])?;
        let rows = vi.height() as usize / if plane == 0 { 1 } else { 2 };
        let bytes = f.plane_data(plane as u32)?;
        for row in 0..rows {
            data.extend_from_slice(
                bytes
                    .get(row * stride..row * stride + row_bytes)
                    .context("raw sample row bounds")?,
            );
        }
    }
    let offsets = buffer
        .meta::<gst_video::VideoMeta>()
        .map(|m| m.offset().to_vec())
        .unwrap_or_else(|| vi.offset().to_vec());
    trace.record(serde_json::json!({"stage":"raw_sample","pts_ns":pts,"format":format,"width":vi.width(),"height":vi.height(),"source_strides":f.plane_stride(),"source_offsets":offsets,"stored_strides":[row_bytes,row_bytes],"caps":caps.to_string()}),Some(&data));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn encoder_input_sample_removes_padding_without_changing_source_pts_or_pixels() {
        gst::init().unwrap();
        let root = tempfile::tempdir().unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let trace =
            mss_media::diagnostics::Recorder::open(root.path(), Default::default()).unwrap();
        let vi = gst_video::VideoInfo::builder(gst_video::VideoFormat::Nv12, 66, 4)
            .build()
            .unwrap();
        assert!(
            vi.stride()[0] > 66,
            "fixture must exercise actual row padding"
        );
        let mut data = vec![0xff; vi.size()];
        for plane in 0..2 {
            for row in 0..if plane == 0 { 4 } else { 2 } {
                let start = vi.offset()[plane] + row * vi.stride()[plane] as usize;
                data[start..start + 66].fill(if plane == 0 { 91 } else { 128 });
            }
        }
        let mut buffer = gst::Buffer::from_mut_slice(data);
        buffer
            .get_mut()
            .unwrap()
            .set_pts(gst::ClockTime::from_nseconds(987_654_321));
        raw_sample(&trace, &buffer, &vi.to_caps().unwrap()).unwrap();
        trace.finish(std::time::Duration::from_secs(2));
        let events = std::fs::read_to_string(trace.directory().join("events.jsonl")).unwrap();
        let event: serde_json::Value =
            serde_json::from_str(events.lines().next().unwrap()).unwrap();
        assert_eq!(event["pts_ns"], 987_654_321);
        assert_eq!(event["source_strides"][0], 68);
        let actual =
            std::fs::read(trace.directory().join(event["payload"].as_str().unwrap())).unwrap();
        assert_eq!(actual, [vec![91; 66 * 4], vec![128; 66 * 2]].concat());
    }
}
