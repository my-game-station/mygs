//! The group's now playing: control `{"type":"play.watch"}` answers one snapshot line
//! `{"playing":[..]}` at once and one per change while the connection stays open.
use super::*;
use futures_util::Stream;
use tokio::io::{AsyncBufReadExt, BufReader, Lines};
use tokio::net::UnixStream;

const RECONNECT: Duration = Duration::from_secs(1);

/// Every full snapshot as the host sends it. While the host is unreachable nothing is
/// yielded; the connection is made again after 1 s and its first snapshot replaces the old.
pub fn watch() -> impl Stream<Item = Value> + Send + 'static {
    watch_at(|| Ok(runtime()?.join("control.sock")), RECONNECT)
}

async fn open(path: &Path) -> Result<Lines<BufReader<UnixStream>>> {
    check_socket(path)?;
    let mut stream = UnixStream::connect(path).await?;
    ensure!(
        stream.peer_cred()?.uid() == unsafe { libc::geteuid() },
        "socket peer mismatch"
    );
    // The write side stays open: the host ends the watch when this side closes.
    stream.write_all(b"{\"type\":\"play.watch\"}\n").await?;
    Ok(BufReader::new(stream).lines())
}

fn watch_at(
    socket: impl Fn() -> Result<PathBuf> + Send + 'static,
    retry: Duration,
) -> impl Stream<Item = Value> + Send + 'static {
    futures_util::stream::unfold(
        (socket, None::<Lines<BufReader<UnixStream>>>),
        move |(socket, mut lines)| async move {
            loop {
                let open_lines = match lines.as_mut() {
                    Some(lines) => lines,
                    None => {
                        let opened = match socket() {
                            Ok(path) => open(&path).await,
                            Err(error) => Err(error),
                        };
                        match opened {
                            Ok(opened) => lines.insert(opened),
                            Err(_) => {
                                tokio::time::sleep(retry).await;
                                continue;
                            }
                        }
                    }
                };
                match open_lines.next_line().await {
                    Ok(Some(line)) => {
                        if let Ok(snapshot @ Value::Object(_)) = serde_json::from_str(&line) {
                            return Some((snapshot, (socket, lines)));
                        }
                    }
                    _ => {
                        lines = None;
                        tokio::time::sleep(retry).await;
                    }
                }
            }
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::StreamExt;
    use std::os::unix::fs::PermissionsExt;
    use tokio::net::UnixListener;

    /// One connection of a stand-in host: read the request, send `snapshots`, then close.
    async fn serve_once(listener: &UnixListener, snapshots: &[Value]) {
        let (stream, _) = listener.accept().await.unwrap();
        let (read, mut write) = stream.into_split();
        let mut request = String::new();
        BufReader::new(read).read_line(&mut request).await.unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&request).unwrap(),
            json!({"type": "play.watch"})
        );
        for snapshot in snapshots {
            write
                .write_all(format!("{snapshot}\n").as_bytes())
                .await
                .unwrap();
        }
    }

    #[tokio::test]
    async fn the_watch_yields_snapshots_and_reconnects() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let path = dir.path().join("control.sock");
        let listener = UnixListener::bind(&path).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        let socket = path.clone();
        let mut snapshots = Box::pin(watch_at(
            move || Ok(socket.clone()),
            Duration::from_millis(50),
        ));
        let first = json!({"playing": []});
        let second = json!({"playing": [{"hostId": "local", "gameId": "g"}]});
        let host = tokio::spawn(async move {
            serve_once(&listener, &[first, second]).await;
            // The host went away and came back: the watch connects again.
            serve_once(&listener, &[json!({"playing": []})]).await;
        });
        assert_eq!(snapshots.next().await.unwrap(), json!({"playing": []}));
        assert_eq!(snapshots.next().await.unwrap()["playing"][0]["gameId"], "g");
        let again = tokio::time::timeout(Duration::from_secs(5), snapshots.next())
            .await
            .expect("reconnected")
            .unwrap();
        assert_eq!(again, json!({"playing": []}));
        host.await.unwrap();
    }
}
