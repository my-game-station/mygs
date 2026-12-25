//! Serial writes per extension section. Keep the latest edit per field
//! while a write is in flight, then use the revision returned by that write.
use super::*;
use crate::i18n::tr;
use crate::state::settings::Saves;
use serde_json::Map;
#[derive(Clone, Default)]
struct Pending {
    target: Value,
    values: Map<String, Value>,
    due: u64,
    busy: bool,
}
#[derive(Clone, Default)]
pub struct Writes {
    next: u64,
    sections: HashMap<String, Pending>,
}
impl std::fmt::Debug for Writes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Writes")
            .field("count", &self.sections.len())
            .finish()
    }
}
impl Writes {
    pub fn queue(
        &mut self,
        host: &str,
        section: &Value,
        name: &str,
        v: Value,
        saves: &Saves,
    ) -> Option<u64> {
        self.queue_target("extension", host, section, name, v, saves)
    }

    pub fn queue_store(
        &mut self,
        store: &str,
        section: &Value,
        name: &str,
        v: Value,
        saves: &Saves,
    ) -> Option<u64> {
        self.queue_target("store", store, section, name, v, saves)
    }

    fn queue_target(
        &mut self,
        scope: &str,
        owner: &str,
        section: &Value,
        name: &str,
        v: Value,
        saves: &Saves,
    ) -> Option<u64> {
        let id = section["id"].as_str()?;
        let revision = section["revision"].as_str()?;
        let key = if scope == "store" {
            format!("store:{owner}:{id}")
        } else {
            format!("{owner}:{id}")
        };
        let pending = self.sections.entry(key).or_default();
        if pending.values.is_empty() {
            saves.begin();
        }
        if !pending.busy {
            pending.target = json!({scope:owner,"hostId":"local","section":id,"revision":revision});
        }
        pending.values.insert(name.into(), v);
        self.next += 1;
        pending.due = self.next;
        Some(self.next)
    }
    pub fn ready(&mut self, token: u64) -> Vec<Request> {
        let Some((key, pending)) = self.sections.iter_mut().find(|(_, p)| p.due == token) else {
            return vec![];
        };
        pending.due = 0;
        if pending.busy || pending.values.is_empty() {
            return vec![];
        }
        pending.busy = true;
        let mut payload = pending.target.clone();
        payload["values"] = Value::Object(std::mem::take(&mut pending.values));
        vec![request("page.set", payload, Then::Section(key.clone()))]
    }
    pub fn finish(
        &mut self,
        key: &str,
        result: Result<Value, Value>,
        detail: Option<&mut extensions::Detail>,
        saves: &Saves,
    ) -> (Option<String>, Vec<Request>) {
        let page = detail
            .filter(|d| key.starts_with(&format!("{}:", d.id)))
            .map(|d| &mut d.page);
        self.finish_page(key, result, page, saves)
    }

    pub fn writing_store(&self, store: &str) -> bool {
        self.sections
            .keys()
            .any(|key| key.starts_with(&format!("store:{store}:")))
    }

    pub fn finish_page(
        &mut self,
        key: &str,
        result: Result<Value, Value>,
        page: Option<&mut Value>,
        saves: &Saves,
    ) -> (Option<String>, Vec<Request>) {
        let Some(p) = self.sections.get_mut(key) else {
            return (None, vec![]);
        };
        p.busy = false;
        saves.finish(key, &result);
        let Some(reply) = result.as_ref().ok().filter(|v| v["ok"] != false) else {
            if !p.values.is_empty() {
                saves.finish(key, &result);
            }
            self.sections.remove(key);
            return (Some(tr("Could not save settings").into()), vec![]);
        };
        let returned = reply.get("page").unwrap_or(reply);
        if let Some(section) = returned["sections"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|s| s["id"] == p.target["section"])
            && let Some(revision) = section["revision"].as_str()
        {
            p.target["revision"] = json!(revision);
            if let Some(page) = page
                && let Some(s) = page["sections"]
                    .as_array_mut()
                    .into_iter()
                    .flatten()
                    .find(|s| s["id"] == section["id"])
            {
                s["revision"] = json!(revision);
            }
        }
        if p.values.is_empty() {
            self.sections.remove(key);
        } else if p.due == 0 {
            self.next += 1;
            p.due = self.next;
            return (None, self.ready(self.next));
        }
        (None, vec![])
    }
}
#[test]
fn edits_coalesce_and_never_overtake_a_revision() {
    let mut writes = Writes::default();
    let saves = Saves::default();
    let s = json!({"id":"controller","revision":"one"});
    let t = writes
        .queue("emu", &s, "range", json!([4, 90]), &saves)
        .unwrap();
    let u = writes
        .queue("emu", &s, "range", json!([5, 91]), &saves)
        .unwrap();
    assert!(writes.ready(t).is_empty());
    assert_eq!(
        writes.ready(u)[0].payload["values"]["range"],
        json!([5, 91])
    );
    let v = writes
        .queue("emu", &s, "mapping", json!(["a=b"]), &saves)
        .unwrap();
    assert!(writes.ready(v).is_empty());
    let (_, next) = writes.finish(
        "emu:controller",
        Ok(json!({"page":{"sections":[{"id":"controller","revision":"two"}]}})),
        None,
        &saves,
    );
    assert_eq!(next[0].payload["revision"], "two");
}
