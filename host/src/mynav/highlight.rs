use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::path::Path;
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader},
    net::UnixStream,
    sync::watch,
    time::{Duration, sleep, timeout},
};

#[derive(Clone, Default, Deserialize, Serialize, PartialEq)]
struct Window {
    title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    client: Option<Rect>,
    width: u32,
    height: u32,
}
#[derive(Clone, Deserialize, Serialize, PartialEq)]
struct Rect {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}
impl Rect {
    fn valid(&self) -> bool {
        self.x.unsigned_abs() <= 1_000_000
            && self.y.unsigned_abs() <= 1_000_000
            && (1..=1_000_000).contains(&self.width)
            && (1..=1_000_000).contains(&self.height)
    }
}
#[derive(Clone, Deserialize, Serialize, PartialEq)]
struct Highlight {
    kind: String,
    #[serde(flatten)]
    rect: Rect,
}
#[derive(Deserialize)]
struct Item {
    kind: String,
    rect: Rect,
}
#[derive(Deserialize)]
struct Message {
    version: u32,
    #[serde(flatten)]
    event: Event,
}
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Event {
    Hello {
        helper: String,
    },
    Window {
        hwnd: u64,
        #[serde(flatten)]
        window: Window,
    },
    Highlight {
        boxes: Vec<serde_json::Value>,
    },
    Log {},
}

#[derive(Default)]
struct Frame {
    window: Option<(u64, Window)>,
    boxes: Vec<Highlight>,
}
impl Frame {
    fn line(&self) -> Option<Vec<u8>> {
        let (_, window) = self.window.as_ref()?;
        let mut bytes = serde_json::to_vec(
            &serde_json::json!({"version":1,"window":window,"boxes":self.boxes}),
        )
        .ok()?;
        bytes.push(b'\n');
        Some(bytes)
    }
    fn update(&mut self, event: Event) -> bool {
        match event {
            Event::Window { hwnd, window } => {
                if self.window.as_ref().is_none_or(|(id, _)| *id != hwnd) {
                    self.boxes.clear();
                }
                self.window = Some((hwnd, window));
            }
            Event::Highlight { boxes } => {
                self.boxes = boxes
                    .into_iter()
                    .filter_map(|v| serde_json::from_value::<Item>(v).ok())
                    .filter(|item| item.rect.valid() && item.kind.len() <= 64)
                    .take(32)
                    .map(|Item { kind, rect }| Highlight { kind, rect })
                    .collect()
            }
            _ => return false,
        }
        true
    }
}

async fn forward(path: &Path, mut rx: watch::Receiver<Vec<u8>>) {
    if path.as_os_str().is_empty() {
        return std::future::pending().await;
    }
    'changes: loop {
        if rx.changed().await.is_err() {
            return;
        }
        let mut attempts = 0;
        let mut socket = loop {
            if let Ok(Ok(socket)) =
                timeout(Duration::from_millis(250), UnixStream::connect(path)).await
            {
                break socket;
            }
            attempts += 1;
            if attempts == 20 {
                // Gave up: the next selection change tries again, so a listener that comes back
                // later (a restarted compositor) gets highlights again.
                continue 'changes;
            }
            sleep(Duration::from_millis(100)).await;
        };
        loop {
            let bytes = rx.borrow_and_update().clone();
            if !matches!(
                timeout(Duration::from_millis(250), socket.write_all(&bytes)).await,
                Ok(Ok(()))
            ) {
                rx.mark_changed();
                sleep(Duration::from_millis(100)).await;
                break;
            }
            // Send only the latest complete state per display interval.
            sleep(Duration::from_millis(16)).await;
            // The socket is one-way. Notice EOF even on an idle launcher,
            // otherwise an unchanged selection never reaches a new listener.
            tokio::select! {
                changed = rx.changed() => {
                    if changed.is_err() {
                        return;
                    }
                }
                _ = socket.read_u8() => {
                    rx.mark_changed();
                    sleep(Duration::from_millis(100)).await;
                    break;
                }
            }
        }
    }
}

pub(super) async fn read(
    input: impl AsyncRead + Unpin,
    path: &Path,
    hello: &impl Fn(),
) -> Result<()> {
    let (tx, rx) = watch::channel(Vec::new());
    let receive = async {
        let mut input = BufReader::new(input);
        let mut line = Vec::new();
        let mut frame = Frame::default();
        let mut greeted = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
        loop {
            let chunk = if greeted {
                input.fill_buf().await?
            } else {
                tokio::time::timeout_at(deadline, input.fill_buf()).await??
            };
            if chunk.is_empty() {
                return Ok(());
            }
            let count = chunk
                .iter()
                .position(|&b| b == b'\n')
                .map_or(chunk.len(), |i| i + 1);
            ensure!(line.len() + count <= 65536);
            line.extend_from_slice(&chunk[..count]);
            input.consume(count);
            if line.last() != Some(&b'\n') {
                continue;
            }
            match serde_json::from_slice::<Message>(&line) {
                Ok(Message {
                    version: 2,
                    event: Event::Hello { helper },
                }) if helper == "mynav" && !greeted => {
                    greeted = true;
                    hello()
                }
                // Informational; never logged (helper text) and never a failure.
                Ok(Message {
                    version: 2,
                    event: Event::Log { .. },
                }) => {}
                Ok(Message { version: 2, event }) if greeted => {
                    if frame.update(event)
                        && let Some(bytes) = frame.line()
                    {
                        tx.send_if_modified(|last| {
                            if *last == bytes {
                                false
                            } else {
                                *last = bytes;
                                true
                            }
                        });
                    }
                }
                _ => anyhow::bail!("invalid helper line"),
            }
            line.clear();
        }
    };
    tokio::select! {result=receive=>result,()=forward(path,rx)=>anyhow::bail!("highlight channel closed")}
}

#[test]
fn skip_bad_boxes_before_applying_the_limit() {
    let mut frame = Frame::default();
    let item = |x, width| serde_json::json!({"kind":"target","rect":{"x":x,"y":2,"width":width,"height":1}});
    let mut boxes = vec![
        item(0, -2),
        item(0, 0),
        item(-1_000_001, 2),
        serde_json::Value::Null,
    ];
    boxes.extend((1..=40).map(|x| item(x, 2)));
    frame.update(Event::Highlight { boxes });
    assert_eq!(frame.boxes.len(), 32);
    assert_eq!(frame.boxes[31].rect.x, 32);
    frame.update(Event::Highlight {
        boxes: vec![item(0, 0)],
    });
    assert!(frame.boxes.is_empty());
}

#[tokio::test(start_paused = true)]
async fn burst_sends_only_the_latest_change_in_the_next_frame() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("socket");
    let server = tokio::net::UnixListener::bind(&path).unwrap();
    let (tx, rx) = watch::channel(vec![]);
    let task = tokio::spawn(async move { forward(&path, rx).await });
    tx.send(vec![1]).unwrap();
    let mut socket = server.accept().await.unwrap().0;
    assert_eq!(socket.read_u8().await.unwrap(), 1);
    tx.send(vec![2]).unwrap();
    tokio::time::advance(Duration::from_millis(8)).await;
    tokio::task::yield_now().await;
    tx.send(vec![3]).unwrap();
    assert_eq!(socket.read_u8().await.unwrap(), 3);
    task.abort();
}

#[tokio::test(start_paused = true)]
async fn missing_compositor_stops_connecting_without_ending_navigation() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("absent");
    let (tx, rx) = watch::channel(vec![]);
    let mut send = Box::pin(forward(&path, rx));
    tx.send(vec![1]).unwrap();
    assert!(timeout(Duration::from_secs(10), &mut send).await.is_err());
    let listener = tokio::net::UnixListener::bind(&path).unwrap();
    tokio::select! { _=&mut send=>panic!(), _=listener.accept()=>panic!(), _=sleep(Duration::from_secs(1))=>{} }
}

#[tokio::test(start_paused = true)]
async fn a_listener_back_after_the_give_up_gets_the_next_change() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("late");
    let (tx, rx) = watch::channel(vec![]);
    let task = tokio::spawn({
        let path = path.clone();
        async move { forward(&path, rx).await }
    });
    tx.send(vec![1]).unwrap();
    sleep(Duration::from_secs(10)).await;
    let listener = tokio::net::UnixListener::bind(&path).unwrap();
    tx.send(vec![2]).unwrap();
    let mut socket = timeout(Duration::from_secs(1), listener.accept())
        .await
        .expect("reconnects after the give-up")
        .unwrap()
        .0;
    assert_eq!(socket.read_u8().await.unwrap(), 2);
    task.abort();
}

#[tokio::test(start_paused = true)]
async fn malformed_and_pre_hello_output_end_the_observer() {
    for line in [
        r#"{"version":2,"type":"hello","helper":"other"}"#,
        r#"{"version":2,"type":"highlight","boxes":[]}"#,
        &"x".repeat(65537),
    ] {
        let bytes = format!("{line}\n");
        assert!(
            read(bytes.as_bytes(), Path::new(""), &|| panic!("invalid hello"))
                .await
                .is_err()
        );
    }
}
#[test]
fn changing_hwnd_drops_old_boxes() {
    let mut frame = Frame::default();
    for hwnd in [1, 2] {
        frame.update(Event::Window {
            hwnd,
            window: Window::default(),
        });
        assert!(frame.boxes.is_empty());
        frame.update(Event::Highlight {
            boxes: vec![
                serde_json::json!({"kind":"target","rect":{"x":4,"y":7,"width":6,"height":9}}),
            ],
        });
        assert_eq!(frame.boxes.len(), 1);
    }
}
