//! The sources of the extension store, under the extensions in Settings › Extensions (`extensions.sources.*`). One row per
//! source: Refresh, and Remove or, for the source MyGS ships, Turn off or Turn on. Add asks
//! for a URL, then shows what the host found; an uncertified source waits for Accept and
//! Cancel removes it. Removing a source the host says still has installed extensions lists
//! them, removes the owner's picks through the extension's own removal, then the source.
use super::*;
use crate::state::ext_store::{code_key, refusal};

/// A row's two controls, each followed by the source's id.
pub const REFRESH: &str = "xsrc:refresh:";
pub const END: &str = "xsrc:end:";
pub const ADD: &str = "xsrc:add";

#[derive(Clone, Debug, Default)]
pub struct Sources {
    pub list: Option<Vec<Value>>,
    /// The add reply whose confirm step shows.
    pub added: Option<Value>,
    pub removal: Option<Removal>,
}

/// A source being removed while extensions from it are installed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Removal {
    pub source: String,
    /// `installed` of the host's `source-has-installed`, as `{id, name}`.
    pub installed: Vec<Value>,
    pub picks: Vec<String>,
    /// The list has been shown.
    pub asked: bool,
    /// A request of it is on its way to the host: its window may be closed meanwhile.
    pub sent: bool,
    /// Picks still to remove, in the host's order.
    queue: Vec<String>,
}

/// What a removal does next.
#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    /// This extension's own removal, with its saves question.
    Extension(String),
    Send(Request),
}

pub fn list() -> Request {
    request(
        "extensions.sources.list",
        json!({}),
        Then::Loaded("Sources"),
    )
}

fn remove(id: &str, confirm: bool) -> Request {
    let mut payload = json!({"source": id});
    if confirm {
        payload["confirm"] = json!(true);
    }
    request("extensions.sources.remove", payload, Then::ExtSourceRemoved)
}

/// The source MyGS ships: it turns off instead of being removed.
fn built_in(source: &Value) -> bool {
    source["built_in"] == true
}

/// Only an explicit false: a host without the field has no source to turn off.
fn off(source: &Value) -> bool {
    source["enabled"] == false
}

/// A refusal's words for this source. The one MyGS ships cannot be removed, so nothing says to.
fn words(source: &Value, code: &str) -> String {
    if built_in(source) && code == "key-changed" {
        return "extstore.error.key-changed-built-in".into();
    }
    code_key(code)
}

/// The source's trust, as the row and the add confirm show it.
pub fn trust(source: &Value) -> &'static str {
    if source["certified"] == true {
        "sources.certified"
    } else {
        "sources.notCertified"
    }
}

impl Sources {
    pub fn find(&self, id: &str) -> Option<&Value> {
        self.list.iter().flatten().find(|s| s["id"] == id)
    }

    pub(super) fn blocks(&self) -> Vec<Block> {
        let Some(sources) = &self.list else {
            return Vec::new();
        };
        let mut rows = Vec::new();
        for s in sources {
            let id = text(&s["id"]);
            let mut row = line(
                format!("{REFRESH}{id}"),
                text(&s["name"]),
                trust(s),
                Kind::Action,
            );
            // One state at a time; a check the host repeats by itself stays quiet.
            row.help = if off(s) {
                "sources.off".into()
            } else if let Some(code) = s["broken"].as_str() {
                words(s, code)
            } else if s["accepted"] == false {
                "sources.notAccepted".into()
            } else if s["failing"].is_string() {
                "sources.notUpdated".into()
            } else {
                String::new()
            };
            rows.push(row);
            let end = match (built_in(s), off(s)) {
                (true, true) => "sources.turnOn",
                (true, false) => "sources.turnOff",
                _ => "common.remove",
            };
            let mut end = line(format!("{END}{id}"), end, "", Kind::Action);
            // One removal at a time: the others wait for it.
            let removed = self.removal.as_ref().map(|r| &r.source);
            end.enabled = built_in(s) || removed.is_none_or(|source| *source == id);
            rows.push(end);
        }
        rows.push(line(ADD.into(), "sources.add", "", Kind::Action));
        vec![Block {
            title: "category.sources".into(),
            lines: rows,
        }]
    }

    /// The add reply: its source waits on the confirm step, or the refusal's code.
    pub fn add(&mut self, result: &Result<Value, Value>) -> Result<(), String> {
        if let Some(code) = refusal(result) {
            return Err(code);
        }
        self.added = result.as_ref().ok().cloned();
        Ok(())
    }

    /// The added source while it waits for Accept.
    pub fn pending(&self) -> Option<String> {
        let source = &self.added.as_ref()?["source"];
        (source["accepted"] != true).then(|| text(&source["id"]))
    }

    /// Cancel, Back or closing the confirm: a source not accepted is removed.
    pub fn cancel_added(&mut self) -> Option<Request> {
        let pending = self.pending();
        self.added = None;
        pending.map(|id| remove(&id, false))
    }

    pub fn toggle_pick(&mut self, id: &str) {
        let Some(r) = &mut self.removal else {
            return;
        };
        match r.picks.iter().position(|p| p == id) {
            Some(at) => {
                r.picks.remove(at);
            }
            None => r.picks.push(id.into()),
        }
    }

    /// Continue on the list: each pick is removed in turn, then the source.
    pub fn remove_picks(&mut self) -> Option<Step> {
        let r = self.removal.as_mut()?;
        r.queue = r
            .installed
            .iter()
            .filter_map(|e| e["id"].as_str())
            .filter(|id| r.picks.iter().any(|p| p == id))
            .map(str::to_owned)
            .collect();
        self.next_removal()
    }

    /// One pick's removal finished.
    pub fn extension_removed(&mut self, id: &str) -> Option<Step> {
        self.removal.as_mut()?.queue.retain(|p| p != id);
        self.next_removal()
    }

    fn next_removal(&mut self) -> Option<Step> {
        let r = self.removal.as_mut()?;
        r.sent = r.queue.is_empty();
        Some(match r.queue.first() {
            Some(id) => Step::Extension(id.clone()),
            None => Step::Send(remove(&r.source, true)),
        })
    }
}

impl Pages {
    pub(super) fn press_source(&mut self, key: &str) -> Vec<Request> {
        let (refresh, id) = match (key.strip_prefix(REFRESH), key.strip_prefix(END)) {
            (Some(id), _) => (true, id),
            (_, Some(id)) => (false, id),
            _ => return Vec::new(),
        };
        let Some(source) = self.ext_sources.find(id) else {
            return Vec::new();
        };
        // A row has one state line, whichever of its controls was pressed.
        let row = format!("{REFRESH}{id}");
        self.errors.remove(&row);
        if refresh {
            self.notes.insert(row.clone(), "sources.refreshing".into());
            return vec![request(
                "extensions.sources.refresh",
                json!({"source": id}),
                Then::ExtSource(row),
            )];
        }
        if built_in(source) {
            return vec![request(
                "extensions.sources.enable",
                json!({"source": id, "enabled": off(source)}),
                Then::ExtSource(row),
            )];
        }
        // One removal at a time: a second reply would take the first one's list away.
        if self.ext_sources.removal.is_some() {
            return Vec::new();
        }
        self.ext_sources.removal = Some(Removal {
            source: id.into(),
            sent: true,
            ..Default::default()
        });
        vec![remove(id, false)]
    }

    /// Replies of the page's own operations; a refusal is worded from its code.
    pub(super) fn sources_reply(
        &mut self,
        then: Then,
        result: Result<Value, Value>,
    ) -> (Option<String>, Vec<Request>) {
        let refused = refusal(&result);
        let sources = &mut self.ext_sources;
        let row = match then {
            Then::ExtSource(row) => {
                self.notes.remove(&row);
                row
            }
            Then::ExtSourceRemoved => {
                if refused.as_deref() == Some("source-has-installed")
                    && let (Some(r), Ok(reply)) = (&mut sources.removal, &result)
                    && r.installed.is_empty()
                {
                    r.installed = items(reply.get("installed"));
                    r.sent = false;
                    return (None, Vec::new());
                }
                let source = sources.removal.take().map(|r| r.source);
                format!("{REFRESH}{}", source.unwrap_or_default())
            }
            _ => "load".into(),
        };
        if let Some(code) = refused {
            let source = row.strip_prefix(REFRESH).and_then(|id| sources.find(id));
            let shown = words(source.unwrap_or(&Value::Null), &code);
            self.errors.insert(row, shown);
            return (Some(format!("source request refused ({code})")), Vec::new());
        }
        self.errors.remove(&row);
        // Refresh answers with the list; the other changes read it again.
        match result.ok().and_then(|r| r.get("sources").cloned()) {
            Some(list) => sources.list = Some(items(Some(&list))),
            None => return (None, vec![self::list()]),
        }
        (None, Vec::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(id: &str) -> Value {
        json!({"id":id,"url":"https://example.org/index.json","name":"Example","publisher":"Pub",
               "fingerprint":"ab12 cd34","certified":false,"accepted":true,"broken":null,
               "refreshed_unix":1,"count":2})
    }

    fn page(sources: Vec<Value>) -> Pages {
        let mut p = Pages::default();
        assert_eq!(p.load("Extensions")[1].op, "extensions.sources.list");
        p.reply(
            Then::Loaded("Sources"),
            Ok(json!({"ok":true,"sources":sources})),
        );
        p
    }

    fn row(p: &Pages, key: &str) -> Line {
        p.find("Extensions", key).unwrap()
    }

    #[test]
    fn rows_refresh_and_broken_words() {
        let mut broken = source("b");
        broken["certified"] = json!(true);
        broken["broken"] = json!("key-changed");
        let mut p = page(vec![source("a"), broken]);
        let keys: Vec<_> = p.blocks("Extensions")[0]
            .lines
            .iter()
            .map(|l| l.key.clone())
            .collect();
        assert_eq!(
            keys,
            [
                "xsrc:refresh:a",
                "xsrc:end:a",
                "xsrc:refresh:b",
                "xsrc:end:b",
                "xsrc:add"
            ]
        );
        assert_eq!(row(&p, "xsrc:refresh:a").value, "sources.notCertified");
        assert_eq!(row(&p, "xsrc:refresh:b").value, "sources.certified");
        assert_eq!(row(&p, "xsrc:refresh:b").help, "extstore.error.key-changed");
        let sent = p.press("Extensions", "xsrc:refresh:a");
        assert_eq!(sent[0].op, "extensions.sources.refresh");
        assert_eq!(sent[0].payload, json!({"source":"a"}));
        assert_eq!(row(&p, "xsrc:refresh:a").help, "sources.refreshing");
        p.reply(
            Then::ExtSource("xsrc:refresh:a".into()),
            Ok(json!({"ok":false,"code":"source-unreachable","error":"source-unreachable"})),
        );
        assert_eq!(
            row(&p, "xsrc:refresh:a").help,
            "extstore.error.source-unreachable"
        );
    }

    #[test]
    fn the_built_in_source_turns_off_and_on_and_is_never_removed_or_pending() {
        let mut own = source("mygs-extensions");
        own["certified"] = json!(true);
        own["built_in"] = json!(true);
        own["enabled"] = json!(true);
        let mut p = page(vec![own.clone()]);
        let end = "xsrc:end:mygs-extensions";
        assert_eq!(row(&p, end).label, "sources.turnOff");
        let sent = p.press("Extensions", end);
        assert_eq!(sent[0].op, "extensions.sources.enable");
        assert_eq!(
            sent[0].payload,
            json!({"source":"mygs-extensions","enabled":false})
        );
        let (_, next) = p.reply(
            Then::ExtSource("xsrc:refresh:mygs-extensions".into()),
            Ok(json!({"ok":true})),
        );
        assert_eq!(next, vec![list()], "the list is read again");
        own["enabled"] = json!(false);
        own["accepted"] = json!(false);
        let mut p = page(vec![own]);
        assert_eq!(row(&p, end).label, "sources.turnOn");
        assert_eq!(
            row(&p, "xsrc:refresh:mygs-extensions").help,
            "sources.off",
            "off is not pending"
        );
        assert_eq!(p.press("Extensions", end)[0].payload["enabled"], true);
        assert!(p.ext_sources.removal.is_none());
    }

    #[test]
    fn a_changed_key_advises_removal_only_where_the_source_can_be_removed() {
        let mut own = source("mygs-extensions");
        own["built_in"] = json!(true);
        let mut other = source("b");
        for s in [&mut own, &mut other] {
            s["broken"] = json!("key-changed");
        }
        let mut p = page(vec![own, other]);
        let line = "extstore.error.key-changed-built-in";
        assert_eq!(row(&p, "xsrc:refresh:mygs-extensions").help, line);
        assert_eq!(row(&p, "xsrc:refresh:b").help, "extstore.error.key-changed");
        p.reply(
            Then::ExtSource("xsrc:refresh:mygs-extensions".into()),
            Ok(json!({"ok":false,"code":"key-changed"})),
        );
        assert_eq!(p.errors["xsrc:refresh:mygs-extensions"], line);
        assert_eq!(
            crate::i18n::t(crate::i18n::Language::En, line),
            "Signing key changed"
        );
    }

    #[test]
    fn a_failing_check_is_quiet_and_a_source_without_the_new_fields_reads_as_before() {
        let mut failing = source("a");
        failing["failing"] = json!("source-unreachable");
        let p = page(vec![failing, source("b")]);
        assert_eq!(row(&p, "xsrc:refresh:a").help, "sources.notUpdated");
        assert_eq!(row(&p, "xsrc:refresh:b").help, "");
        assert_eq!(row(&p, "xsrc:end:b").label, "common.remove");
        assert!(p.errors.is_empty());
    }

    #[test]
    fn cancel_of_a_pending_uncertified_source_removes_it() {
        let mut s = Sources::default();
        let mut new = source("new");
        new["accepted"] = json!(false);
        s.add(&Ok(json!({"ok":true,"source":new,"warning":"W"})))
            .unwrap();
        assert_eq!(s.pending().as_deref(), Some("new"));
        let cancel = s.cancel_added().unwrap();
        assert_eq!(cancel.op, "extensions.sources.remove");
        assert_eq!(cancel.payload, json!({"source":"new"}));
        assert!(s.added.is_none());
        // A certified source was accepted on adding: closing removes nothing.
        s.add(&Ok(json!({"ok":true,"source":source("c")}))).unwrap();
        assert!(s.cancel_added().is_none());
        assert_eq!(
            s.add(&Ok(json!({"ok":false,"code":"source-exists"}))),
            Err("source-exists".into())
        );
    }

    #[test]
    fn removal_lists_installed_removes_picks_then_confirms() {
        let mut p = page(vec![source("s"), source("t")]);
        let sent = p.press("Extensions", "xsrc:end:s");
        assert_eq!(sent[0].payload, json!({"source":"s"}));
        assert!(row(&p, "xsrc:end:s").enabled && !row(&p, "xsrc:end:t").enabled);
        p.reply(
            Then::ExtSourceRemoved,
            Ok(
                json!({"ok":false,"code":"source-has-installed","error":"source-has-installed",
                      "installed":[{"id":"a","name":"A"},{"id":"b","name":"B"},{"id":"c","name":"C"}]}),
            ),
        );
        let s = &mut p.ext_sources;
        for id in ["c", "b", "a", "b"] {
            s.toggle_pick(id);
        }
        assert_eq!(s.remove_picks(), Some(Step::Extension("a".into())));
        assert_eq!(s.extension_removed("a"), Some(Step::Extension("c".into())));
        let Some(Step::Send(last)) = s.extension_removed("c") else {
            panic!()
        };
        assert_eq!(last.payload, json!({"source":"s","confirm":true}));
        let (_, next) = p.reply(Then::ExtSourceRemoved, Ok(json!({"ok":true})));
        assert_eq!(next, vec![list()]);
        assert!(p.ext_sources.removal.is_none());
        assert!(row(&p, "xsrc:end:t").enabled, "the next one may go");
    }
}
