//! Self-contained bounded AV1 access units for unreliable transport. Every unit
//! repeats the IVF file header so losing an entire unit cannot shift later framing.
use anyhow::{Context, Result, ensure};
use tokio::io::{AsyncRead, AsyncReadExt};
pub const MAX_IVF_ACCESS_UNIT: usize = 4 * 1024 * 1024;
const FILE_HEADER: usize = 32;
const FRAME_HEADER: usize = 12;
const PREFIX: usize = FILE_HEADER + FRAME_HEADER;
#[derive(Clone, Debug, PartialEq, Eq)]
struct Configuration {
    width: u16,
    height: u16,
    rate: u32,
    scale: u32,
}
fn configuration(header: &[u8]) -> Result<Configuration> {
    ensure!(
        header.len() == FILE_HEADER,
        "IVF file header must be exactly32bytes"
    );
    ensure!(&header[..4] == b"DKIF", "invalid IVF signature");
    ensure!(
        u16::from_le_bytes(header[4..6].try_into()?) == 0,
        "unsupported IVF version"
    );
    ensure!(
        u16::from_le_bytes(header[6..8].try_into()?) as usize == FILE_HEADER,
        "unsupported IVF header length"
    );
    ensure!(&header[8..12] == b"AV01", "IVF stream is not AV1");
    let width = u16::from_le_bytes(header[12..14].try_into()?);
    let height = u16::from_le_bytes(header[14..16].try_into()?);
    let rate = u32::from_le_bytes(header[16..20].try_into()?);
    let scale = u32::from_le_bytes(header[20..24].try_into()?);
    ensure!(
        (16..=8192).contains(&width)
            && (16..=8192).contains(&height)
            && width.is_multiple_of(2)
            && height.is_multiple_of(2),
        "invalid IVF dimensions"
    );
    ensure!(
        (1..=1_000_000).contains(&rate) && (1..=1_000_000).contains(&scale),
        "invalid IVF timebase"
    );
    Ok(Configuration {
        width,
        height,
        rate,
        scale,
    })
}
fn frame_size(header: &[u8]) -> Result<usize> {
    ensure!(header.len() == FRAME_HEADER, "truncated IVF frame header");
    let size = u32::from_le_bytes(header[..4].try_into()?) as usize;
    ensure!(
        size > 0 && size <= MAX_IVF_ACCESS_UNIT - PREFIX,
        "IVF frame exceeds access-unit budget or is empty"
    );
    Ok(size)
}
/// Async pull reader. Caller supplies cancellation/deadline policy for live pipes.
/// EOF between frames is normal; EOF inside either header/payload is an error.
pub struct IvfReader<R> {
    reader: R,
    header: Option<[u8; FILE_HEADER]>,
}
impl<R: AsyncRead + Unpin> IvfReader<R> {
    pub fn new(reader: R) -> Self {
        Self {
            reader,
            header: None,
        }
    }
    pub async fn next_access_unit(&mut self) -> Result<Option<Vec<u8>>> {
        if self.header.is_none() {
            let mut header = [0u8; FILE_HEADER];
            self.reader
                .read_exact(&mut header)
                .await
                .context("truncated IVF file header")?;
            configuration(&header)?;
            self.header = Some(header);
        }
        let mut frame = [0u8; FRAME_HEADER];
        if self.reader.read(&mut frame[..1]).await? == 0 {
            return Ok(None);
        }
        self.reader
            .read_exact(&mut frame[1..])
            .await
            .context("truncated IVF frame header")?;
        let size = frame_size(&frame)?;
        let mut unit = vec![0u8; PREFIX + size];
        unit[..FILE_HEADER].copy_from_slice(self.header.as_ref().unwrap());
        unit[FILE_HEADER..PREFIX].copy_from_slice(&frame);
        self.reader
            .read_exact(&mut unit[PREFIX..])
            .await
            .context("truncated IVF encoded frame")?;
        Ok(Some(unit))
    }
}
/// Reconstruct a decoder IVF byte stream from complete transport access units.
/// Rejects changed codec/dimensions/timebase before emitting any bytes.
#[derive(Default)]
pub struct IvfPlayback {
    configuration: Option<Configuration>,
}
impl IvfPlayback {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn push(&mut self, unit: &[u8]) -> Result<Vec<u8>> {
        ensure!(
            (PREFIX + 1..=MAX_IVF_ACCESS_UNIT).contains(&unit.len()),
            "invalid IVF access-unit size"
        );
        let current = configuration(&unit[..FILE_HEADER])?;
        let size = frame_size(&unit[FILE_HEADER..PREFIX])?;
        ensure!(
            unit.len() == PREFIX + size,
            "IVF access unit length mismatch"
        );
        if let Some(previous) = &self.configuration {
            ensure!(
                previous == &current,
                "IVF codec/dimensions/timebase changed during attachment"
            );
            Ok(unit[FILE_HEADER..].to_vec())
        } else {
            self.configuration = Some(current);
            Ok(unit.to_vec())
        }
    }
}
