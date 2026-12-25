//! recorded samples per codec and profile, decoded through the live pipeline.
//! The cargo tests run them through the transport, the recovery gates and the software
//! decoders; `myclient --codec-self-test` runs them through every installed decoder.
//! The samples come from `tests/samples/generate.py`.
use super::decoder_policy::{DecoderChoice, order};
use anyhow::{Context, Result, bail, ensure};
use gstreamer::{self as gst, prelude::*};
use mss_media::VideoCodec;
use std::time::{Duration, Instant};

pub const WIDTH: u32 = 384;
pub const HEIGHT: u32 = 216;
pub const FRAMES: usize = 16;
/// The frames that restart the reference chain (a full random access picture).
pub const RESTARTS: [usize; 2] = [0, 8];
const FPS: u64 = 60;

pub struct Sample {
    pub name: &'static str,
    pub codec: VideoCodec,
    /// Ten-bit PQ with HDR10 metadata; decodes to P010 like an HDR stream.
    pub hdr: bool,
    pub data: &'static [u8],
}

macro_rules! sample {
    ($name:literal, $codec:ident, $hdr:literal) => {
        Sample {
            name: $name,
            codec: VideoCodec::$codec,
            hdr: $hdr,
            data: include_bytes!(concat!("../tests/samples/", $name, ".au")),
        }
    };
}

pub const SAMPLES: [Sample; 7] = [
    sample!("h264-main", H264, false),
    sample!("h264-444", H264, false),
    sample!("hevc-main", Hevc, false),
    sample!("hevc-main10-hdr10", Hevc, true),
    sample!("hevc-444", Hevc, false),
    sample!("av1-8", Av1, false),
    sample!("av1-10-hdr10", Av1, true),
];

impl Sample {
    /// The access units (AV1 temporal units) in decode order.
    pub fn units(&self) -> Result<Vec<&'static [u8]>> {
        let mut data = self.data;
        let mut units = Vec::with_capacity(FRAMES);
        while !data.is_empty() {
            let (len, tail) = data.split_at_checked(4).context("invalid sample unit")?;
            let size = u32::from_le_bytes(len.try_into()?) as usize;
            let (unit, rest) = tail.split_at_checked(size).context("truncated sample")?;
            ensure!(size > 0, "empty sample unit");
            units.push(unit);
            data = rest;
        }
        ensure!(
            units.len() == FRAMES,
            "{}: {} units",
            self.name,
            units.len()
        );
        Ok(units)
    }
}

/// The installed decoders `choice` allows for `codec`, in MyGS's order.
pub fn decoders(codec: VideoCodec, choice: DecoderChoice) -> Vec<&'static str> {
    if gst::init().is_err() {
        return Vec::new();
    }
    order(codec, choice)
        .into_iter()
        .filter(|name| gst::ElementFactory::find(name).is_some())
        .collect()
}

/// Decode `units` of `sample` with `decoder` (None: decodebin) and return the pictures
/// that came out, each checked for the sample's dimensions.
pub fn decode<U: AsRef<[u8]>>(
    sample: &Sample,
    units: &[U],
    decoder: Option<&str>,
) -> Result<usize> {
    gst::init()?;
    let (pipeline, source, sink) =
        super::live::decode_pipeline(sample.codec, sample.hdr, decoder, false)?;
    let result = (|| -> Result<usize> {
        pipeline.set_state(gst::State::Playing)?;
        for (index, unit) in units.iter().enumerate() {
            let mut buffer = gst::Buffer::from_slice(unit.as_ref().to_vec());
            buffer
                .get_mut()
                .context("sample buffer")?
                .set_pts(gst::ClockTime::from_nseconds(
                    index as u64 * 1_000_000_000 / FPS,
                ));
            source.push_buffer(buffer)?;
        }
        source.end_of_stream()?;
        let bus = pipeline.bus().context("sample bus missing")?;
        let deadline = Instant::now() + Duration::from_secs(6);
        let mut count = 0;
        while count < units.len() {
            if let Some(picture) = sink.try_pull_sample(gst::ClockTime::from_mseconds(40)) {
                let info = gstreamer_video::VideoInfo::from_caps(
                    picture.caps().context("decoded caps missing")?,
                )?;
                ensure!(
                    (info.width(), info.height()) == (WIDTH, HEIGHT),
                    "decoded {}x{}",
                    info.width(),
                    info.height()
                );
                count += 1;
            } else {
                if let Some(message) = bus.pop_filtered(&[gst::MessageType::Error])
                    && let gst::MessageView::Error(error) = message.view()
                {
                    bail!("{}", error.error());
                }
                if sink.is_eos() {
                    break;
                }
            }
            ensure!(
                Instant::now() < deadline,
                "timed out after {count} pictures"
            );
        }
        Ok(count)
    })();
    let stopped = pipeline.set_state(gst::State::Null);
    let count = result?;
    stopped?;
    Ok(count)
}

/// The GStreamer build the decoders come from, for the report header.
pub fn gstreamer_version() -> String {
    gst::version_string().to_string()
}

pub struct Row {
    pub sample: &'static str,
    pub decoder: &'static str,
    pub hardware: bool,
    pub result: Result<(), String>,
}

/// Every sample through every installed decoder MyGS would try, hardware first.
pub fn run() -> Vec<Row> {
    let mut rows = Vec::new();
    for sample in &SAMPLES {
        let hardware = decoders(sample.codec, DecoderChoice::Hardware);
        for decoder in decoders(sample.codec, DecoderChoice::Auto) {
            let result = sample
                .units()
                .and_then(|units| {
                    let count = decode(sample, &units, Some(decoder))?;
                    ensure!(count == FRAMES, "{count} of {FRAMES} pictures");
                    Ok(())
                })
                .map_err(|error| format!("{error:#}"));
            rows.push(Row {
                sample: sample.name,
                decoder,
                hardware: hardware.contains(&decoder),
                result,
            });
        }
    }
    rows
}

/// The samples no installed decoder played.
pub fn unplayable(rows: &[Row]) -> Vec<&'static str> {
    SAMPLES
        .iter()
        .map(|s| s.name)
        .filter(|name| !rows.iter().any(|r| r.sample == *name && r.result.is_ok()))
        .collect()
}

/// A plain text table a friend can paste back, one row per sample and decoder.
pub fn table(rows: &[Row]) -> String {
    let mut out = format!("{:<20} {:<16} {:<9} result\n", "sample", "decoder", "kind");
    for row in rows {
        let result = match &row.result {
            Ok(()) => "pass".to_owned(),
            Err(error) => format!("FAIL {}", error.replace('\n', " ")),
        };
        let kind = if row.hardware { "hardware" } else { "software" };
        out += &format!(
            "{:<20} {:<16} {kind:<9} {result}\n",
            row.sample, row.decoder
        );
    }
    for name in unplayable(rows) {
        out += &format!(
            "{name:<20} {:<16} {:<9} FAIL no decoder played it\n",
            "none", "-"
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_sample_has_sixteen_units() -> Result<()> {
        for sample in &SAMPLES {
            assert_eq!(sample.units()?.len(), FRAMES, "{}", sample.name);
        }
        Ok(())
    }

    #[test]
    fn the_table_names_each_failure_and_each_unplayed_sample() {
        let rows = vec![
            Row {
                sample: "h264-main",
                decoder: "vah264dec",
                hardware: true,
                result: Err("not-negotiated\nmore".into()),
            },
            Row {
                sample: "h264-main",
                decoder: "avdec_h264",
                hardware: false,
                result: Ok(()),
            },
        ];
        let text = table(&rows);
        assert!(text.contains("vah264dec        hardware  FAIL not-negotiated more\n"));
        assert!(text.contains("avdec_h264       software  pass\n"));
        assert!(!text.contains("h264-main            none"));
        assert!(text.contains("av1-8                none"));
        assert_eq!(unplayable(&rows).len(), SAMPLES.len() - 1);
    }
}
