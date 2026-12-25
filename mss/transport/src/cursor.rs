//! The cursor apart from the picture, on its own reliable stream (`session.cursor`).
//!
//! A screen listing [`CURSOR_APART_CAPABILITY`] can send [`CursorDraw`] frames.
//! The compositor excludes the cursor only while every screen says `draw: true`.
//! Each stream carries the image once per change and coalesces positions to the newest.
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

pub const CURSOR_APART_CAPABILITY: &str = "cursor-apart-v1";

/// One event frame: a 128 x 128 image in hex is 128 KiB.
pub const MAX_CURSOR_EVENT: usize = 160 * 1024;

/// Host to device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum CursorEvent {
    /// Separate drawing ended because the cursor is back in the shared picture.
    #[serde(rename = "cursor.in-picture")]
    InPicture,
    /// The image `id`: straight-alpha RGBA rows in lowercase hex.
    #[serde(rename = "cursor.image")]
    Image {
        id: u64,
        width: u16,
        height: u16,
        hot_x: u16,
        hot_y: u16,
        rgba: String,
    },
    /// Where the image `id`'s hotspot is, in pixels of a `width` x `height` picture; `id` 0
    /// and `visible: false` while the game hides the cursor. `t_ns` is the host's
    /// CLOCK_MONOTONIC when the compositor read the position.
    #[serde(rename = "cursor.state")]
    State {
        id: u64,
        visible: bool,
        x: i32,
        y: i32,
        width: u32,
        height: u32,
        t_ns: u64,
    },
}

/// Device to host: whether this device draws the cursor now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CursorDraw {
    pub draw: bool,
}

/// Larger cursors stay in the picture (Streamscope `k_nMaxSide`; mss-media's reader has
/// its own copy, as neither crate depends on the other).
pub const MAX_CURSOR_SIDE: u16 = 128;

pub fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut text = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        text.push(DIGITS[usize::from(b >> 4)] as char);
        text.push(DIGITS[usize::from(b & 0xf)] as char);
    }
    text
}

pub fn unhex(text: &str) -> Result<Vec<u8>> {
    ensure!(text.len().is_multiple_of(2), "odd hex length");
    text.as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| {
            let digits = std::str::from_utf8(pair)?;
            Ok(u8::from_str_radix(digits, 16)?)
        })
        .collect()
}

impl CursorEvent {
    /// The RGBA bytes of an image event, checked against its size and hotspot.
    pub fn image_rgba(&self) -> Result<Vec<u8>> {
        let CursorEvent::Image {
            width,
            height,
            hot_x,
            hot_y,
            rgba,
            ..
        } = self
        else {
            anyhow::bail!("not a cursor image");
        };
        ensure!(
            (1..=MAX_CURSOR_SIDE).contains(width) && (1..=MAX_CURSOR_SIDE).contains(height),
            "cursor image size out of range"
        );
        ensure!(
            hot_x < width && hot_y < height,
            "cursor hotspot outside its image"
        );
        let bytes = unhex(rgba)?;
        ensure!(
            bytes.len() == *width as usize * *height as usize * 4,
            "cursor image length mismatch"
        );
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_round_trip_with_their_wire_names() {
        let image = CursorEvent::Image {
            id: 4,
            width: 1,
            height: 1,
            hot_x: 0,
            hot_y: 0,
            rgba: hex(&[1, 2, 0xfe, 0xff]),
        };
        let text = serde_json::to_string(&image).unwrap();
        assert!(text.contains(r#""type":"cursor.image""#) && text.contains(r#""rgba":"0102feff""#));
        let back: CursorEvent = serde_json::from_str(&text).unwrap();
        assert_eq!(back, image);
        assert_eq!(back.image_rgba().unwrap(), vec![1, 2, 0xfe, 0xff]);

        let state: CursorEvent = serde_json::from_str(
            r#"{"type":"cursor.state","id":0,"visible":false,"x":1,"y":2,"width":1920,"height":1080,"t_ns":5}"#,
        )
        .unwrap();
        assert!(matches!(
            state,
            CursorEvent::State {
                visible: false,
                x: 1,
                ..
            }
        ));
        let draw: CursorDraw = serde_json::from_str(r#"{"draw":true}"#).unwrap();
        assert!(draw.draw);
    }

    #[test]
    fn a_bad_image_is_refused() {
        let image = |width, rgba: &str| CursorEvent::Image {
            id: 1,
            width,
            height: 1,
            hot_x: 0,
            hot_y: 0,
            rgba: rgba.into(),
        };
        assert!(image(2, "00000000").image_rgba().is_err());
        assert!(image(1, "0000000").image_rgba().is_err());
        assert!(image(1, "zz000000").image_rgba().is_err());
        assert!(image(129, "").image_rgba().is_err());
    }
}
