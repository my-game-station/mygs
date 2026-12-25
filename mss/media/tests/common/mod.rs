use std::io::Write;
use std::process::{Command, Stdio};

/// Decode `bytes` with an independent FFmpeg into raw RGB24 frames.
pub fn decode_rgb24(bytes: Vec<u8>, output_args: &[&str]) -> Vec<u8> {
    let mut decode = Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-i", "pipe:0"])
        .args(output_args)
        .args(["-f", "rawvideo", "-pix_fmt", "rgb24", "pipe:1"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = decode.stdin.take().unwrap();
    let writer = std::thread::spawn(move || stdin.write_all(&bytes));
    let decoded = decode.wait_with_output().unwrap();
    writer.join().unwrap().unwrap();
    assert!(
        decoded.status.success(),
        "{}",
        String::from_utf8_lossy(&decoded.stderr)
    );
    decoded.stdout
}
