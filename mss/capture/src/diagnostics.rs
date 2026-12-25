//! Optional bounded boundary logs for clock investigation; disabled by default.
use anyhow::Result;
use gst::prelude::*;
use std::{
    io::Write,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};
struct Log {
    file: Mutex<std::fs::File>,
    bytes: AtomicUsize,
}
impl Log {
    fn write(&self, value: serde_json::Value) {
        let mut line = value.to_string();
        line.push('\n');
        if self.bytes.fetch_add(line.len(), Ordering::Relaxed) < 8 * 1024 * 1024 {
            let _ = self.file.lock().unwrap().write_all(line.as_bytes());
        }
    }
}
pub fn install(pipeline: &gst::Pipeline, video: &gst::Element, audio: &gst::Element) -> Result<()> {
    let Some(path) = std::env::var_os("MYGS_CAPTURE_BOUNDARY_LOG") else {
        return Ok(());
    };
    use std::os::unix::fs::OpenOptionsExt;
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)?;
    let log = Arc::new(Log {
        file: Mutex::new(file),
        bytes: AtomicUsize::new(0),
    });
    for (element, label) in [(video, "video_source"), (audio, "audio_source")] {
        let recorder = log.clone();
        let weak = pipeline.downgrade();
        element.static_pad("src").unwrap().add_probe(gst::PadProbeType::BUFFER,move|_,probe|{
            if let Some(buffer)=probe.buffer(){let mono=gst::SystemClock::obtain().time().nseconds();let base=weak.upgrade().and_then(|pipeline|pipeline.base_time()).map(|t|t.nseconds());recorder.write(serde_json::json!({"event":"source_buffer","element":label,"pts_ns":buffer.pts().map(|t|t.nseconds()),"base_ns":base,"monotonic_ns":mono,"buffer_offset":buffer.offset(),"bytes":buffer.size()}));}gst::PadProbeReturn::Ok
        });
    }
    let weak = pipeline.downgrade();
    pipeline.bus().unwrap().set_sync_handler(move|_,message|{
        if let gst::MessageView::StateChanged(state)=message.view(){let name=message.src().map(|s|s.name().to_string()).unwrap_or_default();if name=="audio_source"||name=="video_source"{log.write(serde_json::json!({"event":"state","element":name,"old":format!("{:?}",state.old()),"new":format!("{:?}",state.current()),"monotonic_ns":gst::SystemClock::obtain().time().nseconds(),"base_ns":weak.upgrade().and_then(|p|p.base_time()).map(|t|t.nseconds())}));}}gst::BusSyncReply::Pass
    });
    Ok(())
}
