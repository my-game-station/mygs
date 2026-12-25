use anyhow::{Result, ensure};
use mss_transport::quinn;
use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::UnixStream,
    sync::watch,
};
const BUFFER: usize = 32 * 1024;
/// The blocking endpoint goes to the kernel (`import` or `export`), the other to `relay`.
pub fn local_socket_pair() -> Result<(std::os::unix::net::UnixStream, UnixStream)> {
    let (kernel, relay) = std::os::unix::net::UnixStream::pair()?;
    relay.set_nonblocking(true)?;
    Ok((kernel, UnixStream::from_std(relay)?))
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RelayEnd {
    LocalEof,
    PeerEof,
    Cancelled,
}
#[derive(Debug)]
pub struct RelayStats {
    pub to_peer: u64,
    pub from_peer: u64,
    pub ended: RelayEnd,
}
async fn pump<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    reader: &mut R,
    writer: &mut W,
    count: Arc<AtomicU64>,
) -> Result<()> {
    let mut buffer = [0u8; BUFFER];
    loop {
        let size = reader.read(&mut buffer).await?;
        if size == 0 {
            return Ok(());
        }
        tokio::time::timeout(Duration::from_secs(5), writer.write_all(&buffer[..size]))
            .await
            .map_err(|_| anyhow::anyhow!("USB relay write stalled"))??;
        count.fetch_add(size as u64, Ordering::Relaxed);
    }
}
/// Opaque full-duplex bytes over an already authenticated, owner-allowed QUIC stream, until
/// either side closes, the stream fails, or `cancel` turns true or loses its sender.
pub async fn relay(
    local: UnixStream,
    mut send: quinn::SendStream,
    mut recv: quinn::RecvStream,
    mut cancel: watch::Receiver<bool>,
) -> Result<RelayStats> {
    ensure!(!*cancel.borrow(), "relay already cancelled");
    let (mut local_read, mut local_write) = local.into_split();
    let to_peer = Arc::new(AtomicU64::new(0));
    let from_peer = Arc::new(AtomicU64::new(0));
    let ended = {
        let upstream = pump(&mut local_read, &mut send, to_peer.clone());
        let downstream = pump(&mut recv, &mut local_write, from_peer.clone());
        tokio::pin!(upstream, downstream);
        loop {
            tokio::select! {
             biased;
             changed=cancel.changed()=>{if changed.is_err()||*cancel.borrow(){break RelayEnd::Cancelled;}},
             result=&mut upstream=>{result?;break RelayEnd::LocalEof;},
             result=&mut downstream=>{result?;break RelayEnd::PeerEof;},
            }
        }
    };
    // Deliver bytes already accepted before a clean local EOF. Resetting an
    // unacknowledged FIN immediately can discard the tail of an opaque URB.
    // Cancellation still preempts this bounded graceful drain.
    let mut drained = false;
    if ended == RelayEnd::LocalEof && send.finish().is_ok() {
        let stopped = send.stopped();
        tokio::pin!(stopped);
        let drain = async {
            loop {
                tokio::select! {
                    biased;
                    changed=cancel.changed()=>{if changed.is_err()||*cancel.borrow(){return false;}},
                    result=&mut stopped=>return matches!(result, Ok(None)),
                }
            }
        };
        drained = tokio::time::timeout(Duration::from_secs(1), drain)
            .await
            .unwrap_or(false);
    }
    // No half-closed USB session: the kernel endpoint gets EOF and ends its side.
    if !drained {
        let _ = send.reset(0u32.into());
    }
    let _ = recv.stop(0u32.into());
    let _ = local_write.shutdown().await;
    Ok(RelayStats {
        to_peer: to_peer.load(Ordering::Relaxed),
        from_peer: from_peer.load(Ordering::Relaxed),
        ended,
    })
}
