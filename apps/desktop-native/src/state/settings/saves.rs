//! Observe writes already scheduled by the UI. No queue or retry policy.
use serde_json::Value;
use std::collections::HashSet;
use tokio::sync::watch;

#[derive(Default, Debug)]
struct State {
    pending: usize,
    begun: u64,
    failed: HashSet<String>,
}

#[derive(Clone, Debug)]
pub struct Saves(watch::Sender<State>);

impl Default for Saves {
    fn default() -> Self {
        Self(watch::channel(State::default()).0)
    }
}

impl Saves {
    pub fn begin(&self) {
        self.0.send_modify(|state| {
            state.pending += 1;
            state.begun += 1;
        });
    }

    /// How many writes were begun so far: a reply asked for before the last one is older.
    pub fn begun(&self) -> u64 {
        self.0.borrow().begun
    }

    /// A newer value replaced a write before it was sent.
    pub(super) fn superseded(&self) {
        self.0
            .send_modify(|state| state.pending = state.pending.saturating_sub(1));
    }

    pub fn finish(&self, key: &str, result: &Result<Value, Value>) {
        self.0.send_modify(|state| {
            state.pending = state.pending.saturating_sub(1);
            if result.as_ref().is_ok_and(|v| v["ok"] != false) {
                state.failed.remove(key);
            } else {
                state.failed.insert(key.to_owned());
            }
        });
    }

    /// What was not saved under `key` is given up: no exit asks about it any more.
    pub fn forget(&self, key: &str) {
        self.0.send_modify(|state| {
            state.failed.remove(key);
        });
    }

    pub fn desktop(&self, payload: Value) -> impl Future<Output = Result<Value, Value>> + use<> {
        self.begin();
        let saves = self.clone();
        let key = payload["settings"]
            .as_object()
            .and_then(|o| o.keys().next())
            .cloned()
            .unwrap_or_default();
        async move {
            let result = crate::bridge::call("settings.save", payload).await;
            saves.finish(&key, &result);
            result
        }
    }

    pub async fn flush(&self) -> bool {
        {
            let state = self.0.borrow();
            if state.pending == 0 {
                return state.failed.is_empty();
            }
        }
        let mut changes = self.0.subscribe();
        tokio::time::timeout(
            std::time::Duration::from_secs(3),
            changes.wait_for(|state| state.pending == 0),
        )
        .await
        .is_ok_and(|result| result.is_ok_and(|state| state.failed.is_empty()))
    }
}

/// Sliders and typed text wait before they are sent; a newer edit of the same row, delayed or
/// immediate, supersedes the one that waits.
#[derive(Default, Clone, Debug)]
pub struct Delayed {
    serial: u64,
    entries: std::collections::HashMap<String, (u64, super::Request)>,
}
pub const DELAY: std::time::Duration = std::time::Duration::from_millis(350);
impl Delayed {
    pub fn schedule(
        &mut self,
        request: super::Request,
        delay: bool,
        saves: &Saves,
    ) -> Result<super::Request, u64> {
        let (super::Then::Saved(key) | super::Then::Set(_, key)) = &request.then else {
            return Ok(request);
        };
        let key = key.clone();
        if self.entries.remove(&key).is_some() {
            saves.superseded();
        }
        if !delay {
            return Ok(request);
        }
        self.serial += 1;
        self.entries.insert(key, (self.serial, request));
        Err(self.serial)
    }
    /// Test support: every waiting write, as if each were due now.
    #[cfg(test)]
    pub fn take_all(&mut self) -> Vec<super::Request> {
        let mut all: Vec<_> = self.entries.drain().map(|(_, v)| v).collect();
        all.sort_by_key(|(serial, _)| *serial);
        all.into_iter().map(|(_, r)| r).collect()
    }
    pub fn due(&mut self, id: u64) -> Option<super::Request> {
        let key = self.entries.iter().find(|(_, v)| v.0 == id)?.0.clone();
        self.entries.remove(&key).map(|(_, r)| r)
    }
}
#[test]
fn slider_burst_commits_only_latest_and_immediate_receiver_edit_cancels_it() {
    use serde_json::json;
    let (mut page, d, _) = super::testing::open("Appearance");
    let one = page
        .change("appearance.sound_volume", json!(65), &d)
        .unwrap();
    let two = page
        .change("appearance.sound_volume", json!(70), &d)
        .unwrap();
    let first = page.delayed.schedule(one, true, &page.saves).unwrap_err();
    let last = page.delayed.schedule(two, true, &page.saves).unwrap_err();
    assert!(page.delayed.due(first).is_none());
    assert_eq!(page.delayed.due(last).unwrap().payload["value"], 70);
    let (mut page, d, _) = super::testing::open("Streaming");
    let slide = page.change("streaming.bitrate", json!(45), &d).unwrap();
    let id = page.delayed.schedule(slide, true, &page.saves).unwrap_err();
    let auto = page.change("auto-bitrate", json!(true), &d).unwrap();
    let now = page.delayed.schedule(auto, false, &page.saves).unwrap();
    assert_eq!(
        (&now.payload["id"], &now.payload["value"]),
        (&json!("streaming.bitrate"), &json!(0))
    );
    assert!(page.delayed.due(id).is_none());
    assert_eq!(DELAY.as_millis(), 350);
}
