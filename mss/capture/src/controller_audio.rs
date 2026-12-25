//! Capture of the session's virtual DualSense audio sink (speaker + haptics).
use anyhow::{Context, Result};
use gst::prelude::*;
use tokio::sync::mpsc;

/// 5 ms of S16LE, 4 channels, 48 kHz.
pub const CONTROLLER_AUDIO_BYTES: usize = 240 * 4 * 2;

pub struct ControllerAudioCapture {
    pipeline: gst::Pipeline,
    packets: mpsc::Receiver<Vec<u8>>,
}
impl ControllerAudioCapture {
    pub fn start(server: &str, sink: &str) -> Result<Self> {
        gst::init()?;
        let pipeline = gst::Pipeline::new();
        let source = gst::ElementFactory::make("pulsesrc")
            .property("server", server)
            .property("device", format!("{sink}.monitor"))
            .property("provide-clock", false)
            // Haptics are felt: keep the capture buffer short.
            .property("latency-time", 5000i64)
            .property("buffer-time", 20000i64)
            .build()?;
        let caps = gst::ElementFactory::make("capsfilter")
            .property(
                "caps",
                gst::Caps::builder("audio/x-raw")
                    .field("format", "S16LE")
                    .field("rate", 48000i32)
                    .field("channels", 4i32)
                    // FL FR RL RR, matching the DualSense's USB audio. Without an
                    // explicit mask GStreamer asks for FL FR FC LFE and the sound
                    // server remixes both actuators into one channel.
                    .field("channel-mask", gst::Bitmask::new(0x33))
                    .field("layout", "interleaved")
                    .build(),
            )
            .build()?;
        let split = gst::ElementFactory::make("audiobuffersplit")
            .property("output-buffer-size", CONTROLLER_AUDIO_BYTES as u32)
            .property("strict-buffer-size", true)
            .build()?;
        let sink_element = gst_app::AppSink::builder()
            .sync(false)
            .max_buffers(8)
            .drop(true)
            .build();
        let (send, packets) = mpsc::channel(64);
        sink_element.set_callbacks(
            gst_app::AppSinkCallbacks::builder()
                .new_sample(move |sink| {
                    let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                    if let Some(buffer) = sample.buffer()
                        && let Ok(map) = buffer.map_readable()
                    {
                        // Most of the time the pad is silent; send only real signal.
                        if map.iter().any(|&b| b != 0) {
                            let _ = send.try_send(map.to_vec());
                        }
                    }
                    Ok(gst::FlowSuccess::Ok)
                })
                .build(),
        );
        let elements = [&source, &caps, &split, sink_element.upcast_ref()];
        pipeline.add_many(elements)?;
        gst::Element::link_many(elements)?;
        pipeline
            .set_state(gst::State::Playing)
            .context("start controller audio capture")?;
        Ok(Self { pipeline, packets })
    }
    pub async fn recv(&mut self) -> Option<Vec<u8>> {
        self.packets.recv().await
    }
}
impl Drop for ControllerAudioCapture {
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}
