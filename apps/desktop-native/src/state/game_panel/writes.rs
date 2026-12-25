//! Source section autosave. Edits made before the dispatch runs share one
//! values object. The async task owns the pending write even after Back.
use super::*;
use std::sync::{Arc, Mutex};

#[derive(Default)]
pub struct Writes(HashMap<String, Arc<Section>>);

#[derive(Default)]
struct Section {
    pending: Mutex<Option<(u64, Value)>>,
    revision: tokio::sync::Mutex<Option<Value>>,
}

#[derive(Clone)]
pub struct Ticket {
    section: Arc<Section>,
    pub epoch: u64,
    pub delay: u64,
}

impl std::fmt::Debug for Ticket {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Section write")
            .field("epoch", &self.epoch)
            .finish()
    }
}
impl PartialEq for Ticket {
    fn eq(&self, other: &Self) -> bool {
        self.epoch == other.epoch && Arc::ptr_eq(&self.section, &other.section)
    }
}
impl Writes {
    pub fn schedule(
        &mut self,
        epoch: u64,
        section: &str,
        id: &str,
        value: Value,
        delay: u64,
    ) -> (Ticket, Value) {
        let slot = self.0.entry(section.into()).or_default().clone();
        let values = {
            let mut guard = slot.pending.lock().unwrap();
            let (latest, values) = guard.get_or_insert_with(|| (epoch, json!({})));
            *latest = epoch;
            values[id] = value;
            values.clone()
        };
        (
            Ticket {
                section: slot,
                epoch,
                delay,
            },
            values,
        )
    }
    pub fn overlay(&self, page: &mut Value) {
        for section in page["sections"].as_array_mut().into_iter().flatten() {
            let Some(state) = section["id"].as_str().and_then(|id| self.0.get(id)) else {
                continue;
            };
            let guard = state.pending.lock().unwrap();
            if let Some((_, values)) = &*guard {
                apply(section, values)
            }
        }
    }
}
pub fn apply(section: &mut Value, values: &Value) {
    for item in section["items"].as_array_mut().into_iter().flatten() {
        if let Some(v) = item["id"].as_str().and_then(|id| values.get(id)) {
            item["value"] = v.clone();
        }
    }
}
impl Ticket {
    fn claim(&self) -> bool {
        let mut pending = self.section.pending.lock().unwrap();
        pending.take_if(|(epoch, _)| *epoch == self.epoch).is_some()
    }
    pub async fn send(self, mut payload: Value) -> Result<Value, Value> {
        if self.delay > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(self.delay)).await
        } else {
            tokio::task::yield_now().await
        }
        let mut revision = self.section.revision.lock().await;
        if !self.claim() {
            // A newer epoch owns the merged payload. The panel discards
            // replies for superseded epochs.
            return Ok(Value::Null);
        }
        if let Some(previous) = revision.take() {
            payload["revision"] = previous
        }
        let reply = crate::bridge::call("page.set", payload.clone()).await?;
        let page = reply.get("page").unwrap_or(&reply);
        *revision = page["sections"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|s| s["id"] == payload["section"])
            .and_then(|s| s.get("revision"))
            .cloned();
        Ok(reply)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn edits_share_a_section_and_last_value_wins() {
        let mut writes = Writes::default();
        let (a, _) = writes.schedule(1, "sound", "volume", json!(0), 350);
        let (b, _) = writes.schedule(2, "sound", "mute", json!(false), 350);
        let (c, v) = writes.schedule(3, "sound", "volume", json!(5), 0);
        let (d, other) = writes.schedule(4, "video", "hdr", json!(true), 0);
        assert_eq!(v, json!({"volume":5,"mute":false}));
        assert_eq!(other, json!({"hdr":true}));
        assert!(!a.claim() && !b.claim() && c.claim() && d.claim());
        assert!(!c.claim())
    }
    #[test]
    fn pending_values_survive_a_read_until_dispatch() {
        let mut writes = Writes::default();
        let (t, _) = writes.schedule(1, "video", "hdr", json!(true), 350);
        let mut page = json!({"sections":[{"id":"video","items":[{"id":"hdr","value":false}]}]});
        writes.overlay(&mut page);
        assert_eq!(page["sections"][0]["items"][0]["value"], true);
        assert!(t.claim())
    }
}
