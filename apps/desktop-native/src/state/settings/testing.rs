//! A host for tests: it serves the desktop's pages with the builder the host uses and checks
//! writes with the host's own check (`settings_page::checked_write`).
use super::*;
use mygs_library::settings_page::{self as builder, DeviceFacts, Form};

pub const HOST: &str = "Den";

#[derive(Clone, Debug, Default)]
pub struct Host {
    /// Host settings by key, as stored.
    pub values: Map<String, Value>,
    /// Run-time choices by key (`values_from`).
    pub options: BTreeMap<String, Vec<registry::Choice>>,
    /// Every request it answered.
    pub seen: Vec<Request>,
}

impl Host {
    /// The host values of a `settings.resolve` style reply (`{values: {key: {value}}}`).
    pub fn from_resolved(reply: &Value) -> Self {
        let values = reply["values"]
            .as_object()
            .map(|m| {
                m.iter()
                    .map(|(k, v)| (k.clone(), v["value"].clone()))
                    .collect()
            })
            .unwrap_or_default();
        Self {
            values,
            ..Self::default()
        }
    }

    fn rows(&self, device: &Map<String, Value>) -> Map<String, Value> {
        let host = self.values.iter().map(|(k, v)| (k, v, "host"));
        let own = device.iter().map(|(k, v)| (k, v, "device"));
        host.chain(own)
            .map(|(k, v, source)| (k.clone(), json!({"value": v, "source": source})))
            .collect()
    }

    pub fn page(&self, page: &str, device: &Map<String, Value>) -> Description {
        let facts = DeviceFacts::default();
        builder::describe(
            page,
            Form::Desktop,
            &facts,
            &self.rows(device),
            &self.options,
        )
        .expect("a desktop page")
    }

    /// The reply to one `settings.page.get` or `settings.page.set`.
    pub fn answer(&mut self, request: &Request) -> Value {
        self.seen.push(request.clone());
        let p = &request.payload;
        let page = p["page"].as_str().unwrap_or_default();
        let mut device = p["deviceValues"].as_object().cloned().unwrap_or_default();
        if request.op == "settings.page.get" {
            return json!({"ok": true, "host": HOST, "page": self.page(page, &device)});
        }
        let served = self.page(page, &device);
        let text = |k: &str| p[k].as_str().unwrap_or_default();
        let id = text("id");
        let checked = builder::checked_write(
            &served,
            text("section"),
            text("revision"),
            id,
            &p["value"],
            None,
        );
        match checked {
            Ok((def, typed)) => {
                let store = if def.stored_at(Scope::Device) {
                    device.insert(def.key.clone(), typed.clone());
                    "device"
                } else {
                    self.values.insert(def.key.clone(), typed.clone());
                    "host"
                };
                let page = self.page(page, &device);
                json!({"ok": true, "host": HOST, "store": store, "value": typed, "page": page})
            }
            Err(code) => json!({"ok": false, "error": code}),
        }
    }
}

/// Sends `requests`, answering every page read and write with `host`; returns the rest.
pub fn serve(
    page: &mut SettingsPage,
    host: &mut Host,
    requests: Vec<Request>,
    desktop: &mut Value,
) -> Vec<Request> {
    let mut queue: std::collections::VecDeque<_> = requests.into();
    let mut rest = vec![];
    while let Some(r) = queue.pop_front() {
        if r.op.starts_with("settings.page.") {
            let reply = host.answer(&r);
            queue.extend(page.answer(r.then.clone(), Ok(reply), desktop).1);
        } else {
            rest.push(r);
        }
    }
    rest
}

pub fn desktop() -> Value {
    json!({
        "language": "en", "sounds": true, "soundVolume": 70,
        "updateCheck": true, "updateChannel": "stable",
        "receiver": {"width": null, "height": null, "fps": 60, "bitrateKbps": 20000,
                      "videoCodec": "auto"}
    })
}

/// `category` open and served, with this desktop's values and the host that served it.
pub fn open(category: &'static str) -> (SettingsPage, Value, Host) {
    let mut page = SettingsPage::default();
    let mut desktop = desktop();
    let mut host = Host::default();
    let requests = page.choose(category, &desktop);
    serve(&mut page, &mut host, requests, &mut desktop);
    (page, desktop, host)
}
