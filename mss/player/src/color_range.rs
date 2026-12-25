//! H264 range metadata repair. The hardware-decoded pixels are untouched.
use anyhow::{Context, Result};
use gst::prelude::*;
use gstreamer as gst;
use gstreamer_video::{VideoColorRange, VideoColorimetry};
use std::{
    collections::BTreeMap,
    ffi::c_void,
    ptr::NonNull,
    sync::{Arc, Mutex},
};

unsafe extern "C" {
    fn mygs_h264_range_new() -> *mut c_void;
    fn mygs_h264_range_free(parser: *mut c_void);
    fn mygs_h264_range_read(parser: *mut c_void, data: *const u8, size: usize) -> i32;
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Observation {
    range: VideoColorRange,
    inferred: bool,
}
struct Reader(NonNull<c_void>);
// SAFETY: the C parser is private heap state with no thread affinity; every use
// goes through &mut self (callers serialize access behind a Mutex).
unsafe impl Send for Reader {}
impl Reader {
    fn new() -> Result<Self> {
        NonNull::new(unsafe { mygs_h264_range_new() })
            .map(Self)
            .context("H264 metadata parser headers/runtime minor version mismatch")
    }
    fn read(&mut self, data: &[u8]) -> Option<Observation> {
        let value = unsafe { mygs_h264_range_read(self.0.as_ptr(), data.as_ptr(), data.len()) };
        match value {
            1 => Some(Observation {
                range: VideoColorRange::Range0_255,
                inferred: false,
            }),
            2 | 3 => Some(Observation {
                range: VideoColorRange::Range16_235,
                inferred: value == 3,
            }),
            _ => None,
        }
    }
}
impl Drop for Reader {
    fn drop(&mut self) {
        unsafe { mygs_h264_range_free(self.0.as_ptr()) };
    }
}

fn repair_caps(base: &gst::CapsRef, observation: Option<Observation>) -> Option<gst::Caps> {
    let observation = observation?;
    let structure = base.structure(0)?;
    if base.size() != 1
        || structure.name() != "video/x-raw"
        // DMA_DRM: the zero-copy path's NV12 in dmabuf memory.
        || !matches!(structure.get::<&str>("format").ok()?, "NV12" | "DMA_DRM")
    {
        return None;
    }
    let original: VideoColorimetry = structure.get::<&str>("colorimetry").ok()?.parse().ok()?;
    if original.range() != VideoColorRange::Unknown {
        return None;
    }
    let corrected = VideoColorimetry::new(
        observation.range,
        original.matrix(),
        original.transfer(),
        original.primaries(),
    );
    let mut caps = base.to_owned();
    caps.make_mut()
        .structure_mut(0)?
        .set("colorimetry", corrected.to_string());
    Some(caps)
}
#[derive(Default)]
struct State {
    frames: BTreeMap<u64, Observation>,
    base: Option<gst::Caps>,
    forwarded: Option<gst::Caps>,
    injecting: Option<gst::Seqnum>,
}
pub(crate) struct Repair {
    reader: Reader,
    state: Arc<Mutex<State>>,
    last_pts: Option<u64>,
}
impl Repair {
    pub fn new(pipeline: &gst::Pipeline) -> Result<Self> {
        let reader = Reader::new()?;
        let state = Arc::new(Mutex::new(State::default()));
        let shared = state.clone();
        pipeline.by_name("vconvert").context("video converter missing")?.static_pad("sink").context("video converter pad missing")?.add_probe(
            gst::PadProbeType::BUFFER|gst::PadProbeType::EVENT_DOWNSTREAM,
            move |pad,info| {
                if let Some(event)=info.event() {
                    let mut state=shared.lock().unwrap();
                    if state.injecting==Some(event.seqnum()){return gst::PadProbeReturn::Ok;}
                    match event.view() {
                        gst::EventView::Caps(caps)=>{state.base=Some(caps.caps_owned());state.forwarded=state.base.clone();},
                        gst::EventView::StreamStart(_)=>{state.base=None;state.forwarded=None;},
                        _=>{}
                    }
                    return gst::PadProbeReturn::Ok;
                }
                let Some(buffer)=info.buffer() else{return gst::PadProbeReturn::Ok;};
                let pts=buffer.pts().map(|p|p.nseconds());
                let update={
                    let mut state=shared.lock().unwrap();
                    let observation=pts.and_then(|pts|state.frames.remove(&pts));
                    let Some(base)=state.base.as_ref() else{return gst::PadProbeReturn::Ok;};
                    let desired=repair_caps(base,observation).unwrap_or_else(||base.clone());
                    if state.forwarded.as_ref()==Some(&desired){None}else{let seq=gst::Seqnum::next();state.injecting=Some(seq);Some((desired,seq,observation))}
                };
                if let Some((caps,seq,observation))=update {
                    // Re-entering CAPS probes is intentional; never hold the state lock
                    // while the converter processes the serialized replacement event.
                    let accepted=pad.send_event(gst::event::Caps::builder(&caps).seqnum(seq).build());
                    {let mut state=shared.lock().unwrap();state.injecting=None;if accepted{state.forwarded=Some(caps.clone());}}
                    mss_media::diagnostics::event(||serde_json::json!({"stage":"color_range_metadata","pts_ns":pts,"applied":accepted,"range":observation.map(|o|format!("{:?}",o.range)),"source":observation.map(|o|if o.inferred{"validated_h264_default"}else{"validated_sps_vui"}),"caps":caps.to_string()}),None);
                }
                gst::PadProbeReturn::Ok
            });
        Ok(Self {
            reader,
            state,
            last_pts: None,
        })
    }
    pub fn input(&mut self, data: &[u8], pts: u64) {
        let observation = self.reader.read(data);
        let ambiguous = self.last_pts.is_some_and(|last| pts <= last);
        self.last_pts = Some(self.last_pts.map_or(pts, |last| last.max(pts)));
        let observation = if ambiguous { None } else { observation };
        let mut state = self.state.lock().unwrap();
        if let Some(observation) = observation {
            state.frames.insert(pts, observation);
        } else {
            state.frames.remove(&pts);
        }
        while state.frames.len() > 128 {
            state.frames.pop_first();
        }
    }
}

#[cfg(test)]
mod tests;
