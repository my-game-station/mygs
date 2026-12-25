//! Closing a game through the session that plays it. The session ends for the player at once; its
//! connection stays until the host has the close, so an app that is swiped away right after loses
//! nothing: a host carries a close out without its caller. It answers only once the game is down.

use serde_json::{Value, json};
use std::sync::{Condvar, Mutex};
use std::time::Duration;

/// How long the host may take to acknowledge the close before another connection is tried.
const RECEIVED: Duration = Duration::from_secs(5);
/// How long the host may take to close the game before its answer is no longer waited for.
const ANSWERED: Duration = Duration::from_secs(15);

#[derive(Clone, Default, PartialEq, Debug)]
enum State {
    #[default]
    Idle,
    /// [`Self::Asked`] with whether anyone waits for the host's answer.
    Asked(bool),
    /// The host's transport acknowledged the whole request.
    Received,
    Answered(Option<String>),
    /// It never reached the host, or the session was over before it was asked.
    Failed,
}
/// One session's close, between the app's thread and the session's worker.
#[derive(Default)]
pub(crate) struct CloseGame {
    state: Mutex<State>,
    changed: Condvar,
}
impl CloseGame {
    /// Leave with a close. `answer`: someone waits for what the host says.
    pub(crate) fn ask(&self, answer: bool) {
        let state = &mut *self.state.lock().unwrap();
        if *state == State::Idle {
            *state = State::Asked(answer);
        }
    }
    pub(crate) fn asked(&self) -> bool {
        matches!(*self.state.lock().unwrap(), State::Asked(_))
    }
    /// The session's worker is done: what was not received by now never will be.
    pub(crate) fn over(&self) {
        let state = &mut *self.state.lock().unwrap();
        *state = match std::mem::take(state) {
            State::Idle | State::Asked(_) => State::Failed,
            State::Received => State::Answered(None),
            kept => kept,
        };
        self.changed.notify_all();
    }
    fn set(&self, state: State) {
        *self.state.lock().unwrap() = state;
        self.changed.notify_all();
    }
    /// Blocks until the host has the close or it is known to have failed.
    pub(crate) fn wait_received(&self) -> bool {
        let state = self.state.lock().unwrap();
        // The worker always ends in `over`; the limit only guards against one that hangs.
        let limit = RECEIVED * 3;
        let waiting = |s: &mut State| matches!(s, State::Asked(_));
        let (state, _) = self
            .changed
            .wait_timeout_while(state, limit, waiting)
            .unwrap();
        matches!(*state, State::Received | State::Answered(_))
    }
    /// Blocks until the host answered a received close; none when it took too long or went away.
    pub(crate) fn wait_answer(&self) -> Option<String> {
        let state = self.state.lock().unwrap();
        let waiting = |s: &mut State| *s == State::Received;
        let (state, _) = self
            .changed
            .wait_timeout_while(state, ANSWERED * 2, waiting)
            .unwrap();
        match &*state {
            State::Answered(answer) => answer.clone(),
            _ => None,
        }
    }
}

/// Sends the close on the live connection and waits until the host has it, then for its answer
/// when someone wants it. The host may get it twice, when the session was left while an earlier
/// one was under way: it finds no game of this device any more.
pub(crate) async fn deliver(conn: &mss_transport::quinn::Connection, close: &CloseGame) {
    let answer = *close.state.lock().unwrap() == State::Asked(true);
    let sent = async {
        let (mut send, recv) = conn.open_bi().await?;
        let request = json!({"version":1,"action":{"type":"close"}});
        mss_transport::write_json(&mut send, &request).await?;
        send.finish()?;
        // None: the host's side acknowledged every byte. A stop means it was dropped unread.
        anyhow::ensure!(send.stopped().await?.is_none(), "close refused");
        Ok::<_, anyhow::Error>(recv)
    };
    let Ok(Ok(mut recv)) = tokio::time::timeout(RECEIVED, sent).await else {
        return close.set(State::Failed);
    };
    close.set(State::Received);
    if answer {
        let reply = mss_transport::read_json::<Value>(&mut recv);
        let reply = tokio::time::timeout(ANSWERED, reply).await;
        close.set(State::Answered(
            reply.ok().and_then(Result::ok).map(|r| r.to_string()),
        ));
    }
}

#[cfg(test)]
mod tests {
    use crate::bridge::{Client, run_client};
    use serde_json::{Value, json};
    use std::sync::{Arc, Mutex, atomic::AtomicBool};
    use std::time::Duration;

    /// A host that takes one request at a time, as the real one does, and keeps what it was asked.
    /// It answers a close only after `closing` and anything else after `busy`; a caller that left
    /// by then does not stop it.
    async fn host(
        server: mss_transport::quinn::Endpoint,
        asked: Arc<Mutex<Vec<String>>>,
        busy: Duration,
        closing: Duration,
    ) {
        let peer = crate::group::testing::accept(&server).await.unwrap();
        while let Ok((mut send, mut recv)) = peer.accept_bi().await {
            let Ok(request) = mss_transport::read_json::<Value>(&mut recv).await else {
                break;
            };
            let kind = request["action"]["type"].as_str().unwrap().to_owned();
            asked.lock().unwrap().push(kind.clone());
            tokio::time::sleep(if kind == "close" { closing } else { busy }).await;
            let reply = json!({"ok":true,"running":"fixture","session_id":"a".repeat(64)});
            let _ = mss_transport::write_json(&mut send, &reply).await;
            let _ = send.finish();
        }
    }
    fn client() -> (Arc<Client>, tokio::sync::mpsc::Receiver<Value>) {
        let (commands, rx) = tokio::sync::mpsc::channel(8);
        let client = Client {
            stopped: AtomicBool::new(false),
            commands,
            input: Mutex::new(None),
            input_wake: tokio::sync::Notify::new(),
            events: Default::default(),
            microphone: Default::default(),
            close: Default::default(),
        };
        (Arc::new(client), rx)
    }
    async fn until(what: &str, mut met: impl FnMut() -> bool) {
        for _ in 0..400 {
            if met() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("never: {what}");
    }

    /// The owner closed the game and swiped the app away: the host heard only that the phone left,
    /// and the game ran on.
    #[tokio::test]
    async fn a_close_given_right_before_the_session_is_left_reaches_the_host() -> anyhow::Result<()>
    {
        let identity = mss_transport::ServerIdentity::generate()?;
        let server = crate::group::testing::bind_host(&identity)?;
        let address = server.local_addr()?;
        let asked = Arc::new(Mutex::new(Vec::new()));
        let serving = tokio::spawn(host(
            server,
            asked.clone(),
            Duration::ZERO,
            Duration::from_secs(30),
        ));
        let (client, mut rx) = client();
        client.commands.send(json!({"type":"stream"})).await?;
        let (c, cert) = (client.clone(), identity.certificate_der().to_vec());
        let worker = tokio::spawn(async move { run_client(address, &cert, c, &mut rx).await });
        until("the stream was asked for", || {
            asked.lock().unwrap().contains(&"stream".into())
        })
        .await;
        client.commands.send(json!({"type":"close"})).await?;
        client.stop();
        tokio::time::timeout(Duration::from_secs(8), worker).await???;
        assert!(
            asked.lock().unwrap().contains(&"close".to_owned()),
            "the host was asked {:?}",
            asked.lock().unwrap()
        );
        serving.abort();
        Ok(())
    }

    /// A session that plays the fixture game on [`host`].
    async fn playing(
        busy: Duration,
        closing: Duration,
    ) -> (
        Arc<Client>,
        Arc<Mutex<Vec<String>>>,
        tokio::task::JoinHandle<()>,
    ) {
        let identity = mss_transport::ServerIdentity::generate().unwrap();
        let server = crate::group::testing::bind_host(&identity).unwrap();
        let address = server.local_addr().unwrap();
        let asked = Arc::new(Mutex::new(Vec::new()));
        tokio::spawn(host(server, asked.clone(), busy, closing));
        let (client, mut rx) = client();
        client
            .commands
            .send(json!({"type":"stream"}))
            .await
            .unwrap();
        let (c, cert) = (client.clone(), identity.certificate_der().to_vec());
        let worker = tokio::spawn(async move {
            let _ = run_client(address, &cert, c.clone(), &mut rx).await;
            c.close.over();
        });
        until("the stream was asked for", || {
            asked.lock().unwrap().contains(&"stream".into())
        })
        .await;
        (client, asked, worker)
    }
    async fn blocking<T: Send + 'static>(
        client: &Arc<Client>,
        f: impl FnOnce(&Client) -> T + Send + 'static,
    ) -> T {
        let client = client.clone();
        tokio::task::spawn_blocking(move || f(&client))
            .await
            .unwrap()
    }

    /// The host has the close long before the game is down, and its answer still comes back.
    #[tokio::test]
    async fn receipt_comes_at_once_and_the_answer_when_the_game_is_down() {
        let (client, asked, worker) = playing(Duration::ZERO, Duration::from_millis(700)).await;
        let from = std::time::Instant::now();
        client.close.ask(true);
        client.stop();
        assert!(blocking(&client, |c| c.close.wait_received()).await);
        assert!(from.elapsed() < Duration::from_millis(500));
        let answer = blocking(&client, |c| c.close.wait_answer()).await.unwrap();
        assert!(from.elapsed() >= Duration::from_millis(700));
        assert_eq!(serde_json::from_str::<Value>(&answer).unwrap()["ok"], true);
        worker.await.unwrap();
        // A close is not also a leave: the host must not start its grace.
        assert!(!asked.lock().unwrap().contains(&"disconnect".into()));
    }

    /// Receipt is the transport's: a host still busy with an earlier request reads the close after
    /// the phone is gone.
    #[tokio::test]
    async fn a_host_that_is_busy_reads_the_close_after_the_phone_has_left() {
        let (client, asked, worker) = playing(Duration::from_millis(600), Duration::ZERO).await;
        client.close.ask(false);
        client.stop();
        assert!(blocking(&client, |c| c.close.wait_received()).await);
        worker.await.unwrap();
        assert!(!asked.lock().unwrap().contains(&"close".into()));
        until("the close was read", || {
            asked.lock().unwrap().contains(&"close".into())
        })
        .await;
    }

    /// Nothing answers there: the caller hears it, and can try another connection.
    #[tokio::test]
    async fn a_session_that_is_over_says_the_close_did_not_go() {
        let (client, _) = client();
        client.close.over();
        client.close.ask(true);
        assert!(!client.close.wait_received());
        assert_eq!(client.close.wait_answer(), None);
    }
}
