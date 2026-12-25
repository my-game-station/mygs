//! A source may apply a display change to the current session. Revalidate the
//! generation before sending anything and before acknowledging the result.
use super::*;
use crate::i18n::{self, tr};

/// The normal panel locks picture edits during play. The live hook below
/// remains available to callers that explicitly request a session change.
pub fn panel_locked(game: &Game, key: &str) -> bool {
    (game.running() && key.starts_with("display."))
        || ((game.running() || game.host_id != "local") && key.starts_with("perf."))
}
#[derive(Clone, Debug, PartialEq)]
pub enum Phase {
    Start,
    Page,
    Verify,
    Apply,
    Confirm(Value),
}
#[derive(Clone, Debug, PartialEq)]
pub struct Edit {
    phase: Phase,
    generation: Value,
    key: String,
    value: Value,
    scope: &'static str,
}
type Call = (PanelThen, &'static str, Value);
pub fn begin(key: &str, value: Value, scope: &'static str) -> Call {
    Edit {
        phase: Phase::Start,
        key: key.to_owned(),
        value,
        scope,
        generation: Value::Null,
    }
    .status()
}
/// The catalogue key of what went wrong.
pub(crate) fn refusal(reply: &Value, applied: bool) -> &'static str {
    match reply["error"]["code"].as_str() {
        Some("not-playing") => "live.notPlaying",
        Some("busy") => "live.busy",
        Some("live-refused") if reply["error"]["layer"] == "game" => "live.refused",
        // The game took it, but the picture could not follow.
        Some("live-refused") if applied => "live.unchanged",
        // Nothing was sent or saved, so a restart changes nothing either.
        Some("live-refused") => "live.whilePlaying",
        Some("live-timeout") if applied => "live.unchanged",
        Some("live-timeout") => "live.timeout",
        Some("storage") if applied => "live.appliedNotSaved",
        Some("storage") => "live.notSaved",
        _ => "live.failed",
    }
}
impl Edit {
    fn call(self, op: &'static str, args: Value) -> Call {
        (PanelThen::Live(self), op, args)
    }
    fn status(self) -> Call {
        self.call("status", json!({"hostId":"local"}))
    }
    pub(super) fn reply(mut self, p: &mut Panel, v: &Value) -> Vec<Call> {
        let same = v["local_game_running"] == true && v["running_game_id"] == p.game_id;
        let current = same && self.generation == v["local_game_generation"];
        let mut failed = |word: &str| {
            p.error = Some(word.into());
            vec![]
        };
        match self.phase {
            Phase::Start => {
                if !same {
                    return failed(tr("No game is running"));
                }
                self.generation = v["local_game_generation"].clone();
                self.phase = Phase::Page;
                vec![self.call("page.get", json!({"hostId":"local","game":p.game_id}))]
            }
            Phase::Page => {
                let page = v.get("page").unwrap_or(v);
                let support = &page["standard"][&self.key];
                if self.value.is_null()
                    || support["applier"] != "source"
                    || support["level"] != "honoured"
                    || support["live"] != "live"
                {
                    return failed(&i18n::t(i18n::Language::En, "live.whilePlaying"));
                }
                self.phase = Phase::Verify;
                vec![self.status()]
            }
            Phase::Verify => {
                if !current {
                    return failed(tr("No game is running"));
                }
                self.phase = Phase::Apply;
                let args = json!({"hostId":"local","values":{(self.key.clone()):self.value}});
                vec![self.call("session.settings.apply", args)]
            }
            Phase::Apply => {
                self.phase = Phase::Confirm(v.clone());
                vec![self.status()]
            }
            Phase::Confirm(ref reply) => {
                let ack = reply["applied"]
                    .get(&self.key)
                    .or_else(|| reply["values"].get(&self.key));
                if current && let Some(value) = ack {
                    let entry = p.values.entry(self.key).or_insert_with(|| json!({}));
                    entry["value"] = value.clone();
                    entry["source"] = json!(self.scope);
                }
                p.error = if reply["ok"] == true {
                    None
                } else {
                    // The panel's own words are English so far.
                    let key = refusal(reply, ack.is_some());
                    Some(i18n::t(i18n::Language::En, key))
                };
                vec![]
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn changed_session_never_receives_or_acknowledges_a_live_value() {
        for changed in [0, 1, 2] {
            let g = Game {
                id: "g".into(),
                host_id: "local".into(),
                source: "local".into(),
                title: "G".into(),
                online: true,
                raw: json!({"running":true}),
            };
            let (mut p, _) = Panel::open(&g, &Value::Null);
            let key = "display.hdr";
            p.definitions.insert(
                key.into(),
                json!({"scope":"game_on_device","kind":"switch","default":false}),
            );
            let first = p.step(key, 1).unwrap();
            assert_eq!(first.1, "status");
            let status = |n| json!({"local_game_running":true,"running_game_id":"g","local_game_generation":n});
            let apply = |p: &mut Panel, call: Call, v| p.reply(call.0, Ok(v), &Value::Null).pop();
            let page = apply(&mut p, first, status(1)).unwrap();
            assert_eq!(page.1, "page.get");
            let verify = apply(
                &mut p,
                page,
                json!({"standard":{(key):{"level":"honoured","applier":"source","live":"live"}}}),
            )
            .unwrap();
            let write = apply(&mut p, verify, status(if changed == 1 { 2 } else { 1 }));
            if changed == 1 {
                assert!(write.is_none());
                continue;
            }
            let write = write.unwrap();
            assert_eq!(write.1, "session.settings.apply");
            assert_eq!(write.2, json!({"hostId":"local","values":{(key):true}}));
            let last = apply(
                &mut p,
                write,
                json!({"ok":true,"values":{(key):false},"applied":{(key):true}}),
            )
            .unwrap();
            apply(&mut p, last, status(if changed == 2 { 2 } else { 1 }));
            assert_eq!(p.values.contains_key(key), changed == 0);
            if changed == 0 {
                assert_eq!(p.values[key]["value"], true)
            }
        }
    }
    #[test]
    fn typed_partial_refusals() {
        for (layer, applied, key) in [
            ("source", false, "live.whilePlaying"),
            ("capture", false, "live.whilePlaying"),
            ("capture", true, "live.unchanged"),
        ] {
            let reply = json!({"error":{"code":"live-refused","layer":layer}});
            assert_eq!(refusal(&reply, applied), key, "{layer}");
        }
        assert_eq!(
            refusal(&json!({"error":{"code":"storage"}}), true),
            "live.appliedNotSaved"
        );
        assert_eq!(
            refusal(
                &json!({"error":{"code":"live-refused","layer":"game"}}),
                false
            ),
            "live.refused"
        )
    }
}
