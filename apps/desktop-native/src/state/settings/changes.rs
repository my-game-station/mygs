//! Revision tracking for settings.changes. A new subscription starts with a
//! baseline. On overflow the host's current snapshot replaces the missing delta.
use super::*;

#[derive(Clone, Debug, Default)]
pub struct Changes {
    revision: Option<u64>,
    pub mounted: bool,
    pub pending: bool,
}
impl Changes {
    pub fn poll(&mut self) -> Option<Request> {
        if self.pending || !self.mounted {
            return None;
        }
        self.pending = true;
        Some(Request {
            op: "control",
            payload: json!({"type":"settings.changes","since":self.revision.unwrap_or(0)}),
            then: Then::Changes,
        })
    }
    /// A `settings.changes` reply: whether a host setting changed (the served
    /// pages are stale), and whether some changes were dropped (read everything again).
    pub fn receive(&mut self, result: Result<Value, Value>) -> (bool, bool) {
        self.pending = false;
        let Ok(reply) = result else {
            return (false, false);
        };
        let Some(n) = reply["revision"].as_u64() else {
            return (false, false);
        };
        if !self.mounted || reply["ok"] == false {
            return (false, false);
        }
        let first = self.revision.replace(n).is_none();
        if !first && reply["complete"] == false {
            return (true, true);
        }
        let mut stale = false;
        if !first {
            for c in reply["changes"].as_array().into_iter().flatten() {
                if c["scope"] != "host" || c["gameId"].as_str().is_some_and(|s| !s.is_empty()) {
                    continue;
                }
                stale = true;
            }
        }
        (stale, false)
    }
}

#[test]
fn baseline_and_game_changes_are_skipped_then_overflow_reloads() {
    let mut c = Changes {
        mounted: true,
        ..Default::default()
    };
    assert_eq!(
        c.poll().unwrap().payload,
        json!({"type":"settings.changes","since":0})
    );
    assert!(c.poll().is_none());
    let delta = |n, v| json!({"key":"hosting.name","revision":n,"scope":"host","value":v});
    assert_eq!(
        c.receive(Ok(json!({"revision":1,"changes":[delta(1,"Old")]}))),
        (false, false),
        "the baseline"
    );
    let game = json!({"revision":4,"changes":[{"key":"hosting.name","scope":"host","gameId":"x","value":"Game"}]});
    assert_eq!(c.receive(Ok(game)), (false, false));
    assert_eq!(c.poll().unwrap().payload["since"], 4);
    assert_eq!(
        c.receive(Ok(json!({"revision":5,"changes":[delta(5,"Den")]}))),
        (true, false)
    );
    c.poll();
    assert_eq!(
        c.receive(Ok(json!({"revision":6,"complete":false}))),
        (true, true)
    );
}
