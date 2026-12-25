//! Matched synthetic producer: one clock schedules video and audio to the owned
//! Wayland compositor and explicit private Pulse sink. Never a physical speaker.
use anyhow::{Context, Result};
use gst::prelude::*;
use std::time::{Duration, Instant};
fn active(t: f64) -> bool {
    [
        (0.4, 0.08),
        (1.3, 0.12),
        (2.9, 0.10),
        (4.7, 0.16),
        (6.8, 0.09),
    ]
    .iter()
    .any(|(start, length)| t >= *start && t <= start + length)
}
fn main() -> Result<()> {
    gst::init()?;
    let server = std::env::var("PULSE_SERVER").context("private PULSE_SERVER required")?;
    let sink = std::env::var("PULSE_SINK").context("private PULSE_SINK required")?;
    let pipeline = gst::Pipeline::new();
    let video = gst_app::AppSrc::builder()
        .caps(
            &gst::Caps::builder("video/x-raw")
                .field("format", "RGBx")
                .field("width", 320i32)
                .field("height", 180i32)
                .field("framerate", gst::Fraction::new(30, 1))
                .build(),
        )
        .format(gst::Format::Time)
        .is_live(true)
        .block(true)
        .max_bytes(1024 * 1024)
        .build();
    let cv = gst::ElementFactory::make("videoconvert").build()?;
    let screen = gst::ElementFactory::make("ximagesink")
        .property("sync", true)
        .property("async", false)
        .build()?;
    pipeline.add_many([video.upcast_ref(), &cv, &screen])?;
    gst::Element::link_many([video.upcast_ref(), &cv, &screen])?;
    let audio = gst_app::AppSrc::builder()
        .caps(
            &gst::Caps::builder("audio/x-raw")
                .field("format", "S16LE")
                .field("rate", 48000i32)
                .field("channels", 2i32)
                .field("layout", "interleaved")
                .build(),
        )
        .format(gst::Format::Time)
        .is_live(true)
        .block(true)
        .max_bytes(19200)
        .build();
    let output = gst::ElementFactory::make("pulsesink")
        .property("server", server)
        .property("device", sink)
        .property("provide-clock", false)
        .property("latency-time", 5000i64)
        .property("buffer-time", 20000i64)
        .property("sync", true)
        .build()?;
    pipeline.add_many([audio.upcast_ref(), &output])?;
    audio.link(&output)?;
    pipeline.use_clock(Some(&gst::SystemClock::obtain()));
    if let Err(error) = pipeline.set_state(gst::State::Playing) {
        if let Some(bus) = pipeline.bus() {
            while let Some(message) = bus.pop() {
                if let gst::MessageView::Error(problem) = message.view() {
                    anyhow::bail!("producer: {} {:?}", problem.error(), problem.debug());
                }
            }
        }
        return Err(error.into());
    }
    let nonperiodic = std::env::var("MYGS_PROBE_NONPERIODIC").ok().as_deref() == Some("true");
    let begin = Instant::now();
    let mut video_id = 0u64;
    let mut audio_id = 0u64;
    loop {
        let audio_time = audio_id * 5_000_000;
        while video_id * 1_000_000_000 / 30 <= audio_time {
            let pts = video_id * 1_000_000_000 / 30;
            let value = if if nonperiodic {
                active(pts as f64 / 1e9)
            } else {
                video_id % 30 < 3
            } {
                255u8
            } else {
                0
            };
            let mut pixels = vec![value; 320 * 180 * 4];
            for pixel in pixels.as_chunks_mut::<4>().0 {
                pixel[3] = 255;
            }
            let mut buffer = gst::Buffer::from_mut_slice(pixels);
            {
                let buffer = buffer.make_mut();
                buffer.set_pts(gst::ClockTime::from_nseconds(pts));
                buffer.set_duration(gst::ClockTime::from_nseconds(1_000_000_000 / 30));
            }
            video.push_buffer(buffer)?;
            video_id += 1;
        }
        let mut pcm = Vec::with_capacity(960);
        for n in 0..240 {
            let at = audio_id * 240 + n;
            let value = if if nonperiodic {
                active(at as f64 / 48000.0)
            } else {
                audio_id % 200 < 20
            } {
                ((at as f64 * 440.0 * std::f64::consts::TAU / 48000.0).sin() * 12000.0) as i16
            } else {
                0
            };
            pcm.extend(value.to_le_bytes());
            pcm.extend(value.to_le_bytes());
        }
        let mut buffer = gst::Buffer::from_mut_slice(pcm);
        {
            let buffer = buffer.make_mut();
            buffer.set_pts(gst::ClockTime::from_nseconds(audio_time));
            buffer.set_duration(gst::ClockTime::from_mseconds(5));
        }
        audio.push_buffer(buffer)?;
        audio_id += 1;
        if let Some(bus) = pipeline.bus() {
            while let Some(msg) = bus.pop() {
                match msg.view() {
                    gst::MessageView::Error(error) => {
                        anyhow::bail!("producer pipeline: {} {:?}", error.error(), error.debug())
                    }
                    gst::MessageView::Latency(_) => {
                        let _ = pipeline.recalculate_latency();
                    }
                    _ => {}
                }
            }
        }
        let next = Duration::from_nanos(audio_id * 5_000_000);
        if let Some(wait) = next.checked_sub(begin.elapsed()) {
            std::thread::sleep(wait);
        }
    }
}
