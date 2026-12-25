//! Adapter messages: a 4-byte big-endian length followed by that many bytes of JSON.
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub const MAX_MESSAGE: usize = 1 << 20;

fn encode(v: &Value) -> Result<Vec<u8>> {
    let body = serde_json::to_vec(v)?;
    ensure!(body.len() <= MAX_MESSAGE, "message larger than 1 MiB");
    let mut out = (body.len() as u32).to_be_bytes().to_vec();
    out.extend_from_slice(&body);
    Ok(out)
}

fn length(header: [u8; 4]) -> Result<usize> {
    let n = u32::from_be_bytes(header) as usize;
    ensure!(n <= MAX_MESSAGE, "message larger than 1 MiB");
    Ok(n)
}

pub async fn write<W: AsyncWrite + Unpin>(w: &mut W, v: &Value) -> Result<()> {
    w.write_all(&encode(v)?).await?;
    w.flush().await?;
    Ok(())
}

pub async fn read<R: AsyncRead + Unpin>(r: &mut R) -> Result<Value> {
    let mut header = [0; 4];
    r.read_exact(&mut header)
        .await
        .context("adapter closed the connection")?;
    let mut body = vec![0; length(header)?];
    r.read_exact(&mut body).await.context("truncated message")?;
    Ok(serde_json::from_slice(&body)?)
}

pub fn write_blocking<W: std::io::Write>(w: &mut W, v: &Value) -> Result<()> {
    w.write_all(&encode(v)?)?;
    w.flush()?;
    Ok(())
}

pub fn read_blocking<R: std::io::Read>(r: &mut R) -> Result<Value> {
    let mut header = [0; 4];
    r.read_exact(&mut header).context("connection closed")?;
    let mut body = vec![0; length(header)?];
    r.read_exact(&mut body).context("truncated message")?;
    Ok(serde_json::from_slice(&body)?)
}
