//! The override list belongs to the remote host. Never offer local registry
//! options that this particular host did not advertise.
use super::*;
use crate::i18n::{tr, tr_with};

#[derive(Clone, Debug, PartialEq)]
pub enum Read {
    Peers,
    Status(usize),
    Get(usize),
    Set(usize, String),
}
#[derive(Clone, Debug, Default)]
pub struct Streams {
    epoch: u64,
    hosts: Vec<Host>,
}
#[derive(Clone, Debug)]
struct Host {
    profile: String,
    name: String,
    settings: Value,
    saving: bool,
}
/// What a stream value can be, the first being the one of Settings.
pub fn options(field: &Value) -> Vec<(Value, String)> {
    let mut choices = vec![(Value::Null, tr("Use global").into())];
    if field["key"] == "streaming.bitrate" {
        for step in field["steps"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_i64)
        {
            choices.push((
                json!(step),
                if step == 0 {
                    tr("Automatic").into()
                } else {
                    format!("{step} Mbps")
                },
            ));
        }
    } else if field["kind"] == "switch" {
        choices.extend([
            (json!(false), tr("Off").into()),
            (json!(true), tr("On").into()),
        ]);
    } else {
        for entry in field["values"].as_array().into_iter().flatten() {
            if let (Some(v), Some(label)) = (entry.get("value"), entry["label"].as_str()) {
                choices.push((v.clone(), label.into()));
            }
        }
    }
    choices
}
impl Streams {
    fn request(&self, op: &'static str, payload: Value, read: Read) -> Request {
        Request {
            op,
            payload,
            then: Then::Stream(self.epoch, read),
        }
    }
    pub fn start(&mut self) -> Request {
        self.epoch += 1;
        self.hosts.clear();
        self.request("peers.list", json!({}), Read::Peers)
    }
    pub fn receive(
        &mut self,
        epoch: u64,
        read: Read,
        result: Result<Value, Value>,
        errors: &mut HashMap<String, String>,
    ) -> Vec<Request> {
        if self.epoch != epoch {
            return vec![];
        }
        let reply = result.unwrap_or_default();
        match read {
            Read::Peers => {
                self.hosts = reply["peers"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|peer| {
                        let profile = peer["profiles"].get(0)?.as_str()?;
                        if profile.is_empty() || profile == "local" {
                            return None;
                        }
                        Some(Host {
                            profile: profile.into(),
                            name: peer["name"].as_str()?.into(),
                            settings: Value::Null,
                            saving: false,
                        })
                    })
                    .collect();
                return self
                    .hosts
                    .iter()
                    .enumerate()
                    .map(|(i, h)| {
                        self.request("status", json!({"hostId":h.profile}), Read::Status(i))
                    })
                    .collect();
            }
            Read::Status(i)
                if reply["server_capabilities"]
                    .as_array()
                    .is_some_and(|caps| caps.iter().any(|v| v == "device-stream-settings-v1")) =>
            {
                if let Some(h) = self.hosts.get(i) {
                    return vec![self.request(
                        "devices.stream.get",
                        json!({"hostId":h.profile}),
                        Read::Get(i),
                    )];
                }
            }
            Read::Get(i) | Read::Set(i, _) => {
                if let Some(h) = self.hosts.get_mut(i) {
                    h.saving = false;
                    if reply["ok"] == true {
                        h.settings = reply;
                    } else if let Read::Set(_, id) = read {
                        errors.insert(id, tr("Could not save stream settings.").into());
                    } else {
                        errors.insert(
                            format!("peer:{i}"),
                            tr("Could not load stream settings.").into(),
                        );
                    }
                }
            }
            _ => {}
        }
        vec![]
    }
    pub fn sections(&self) -> Vec<Section> {
        self.hosts
            .iter()
            .enumerate()
            .filter_map(|(i, h)| {
                let id = tr_with("For {host}", &[("host", &h.name)]);
                let rows = h.settings["fields"]
                    .as_array()?
                    .iter()
                    .filter_map(|f| {
                        let key = f["key"].as_str()?;
                        let choices = options(f);
                        let value = h.settings["values"][key].clone();
                        let mut row = Row::chrome(
                            &format!("peer:{i}:{key}"),
                            f["label"].as_str()?,
                            Kind::Choice,
                            value,
                            &id,
                        );
                        row.choices = choices;
                        row.help = f["help"].as_str().map(String::from);
                        row.disabled = h.saving;
                        Some(row)
                    })
                    .collect::<Vec<_>>();
                (!rows.is_empty()).then_some(Section { id, rows })
            })
            .collect()
    }
    pub fn find(&self, key: &str) -> Option<Row> {
        self.sections()
            .into_iter()
            .flat_map(|s| s.rows)
            .find(|r| r.key == key)
    }
    pub fn set(&mut self, key: &str, value: Value) -> Option<Request> {
        let row = self.find(key)?;
        if !row.editable() || !row.choices.iter().any(|(v, _)| v == &value) {
            return None;
        }
        let (i, field) = key.strip_prefix("peer:")?.split_once(':')?;
        let i = i.parse::<usize>().ok()?;
        let host = self.hosts.get_mut(i)?;
        host.saving = true;
        let payload = json!({"hostId":host.profile,"values":{field:value}});
        Some(self.request("devices.stream.set", payload, Read::Set(i, key.into())))
    }
}
#[test]
fn profile_capability_marked_rates_global_reset_and_stale_load() {
    let mut s = Streams::default();
    let mut errors = HashMap::new();
    assert_eq!(s.start().op, "peers.list");
    let requests=s.receive(1,Read::Peers,Ok(json!({"peers":[{"name":"Den","profiles":["first","other"]},{"name":"Offline","profiles":[]}]})),&mut errors);
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].payload["hostId"], "first");
    assert!(
        s.receive(1, Read::Status(0), Ok(json!({})), &mut errors)
            .is_empty()
    );
    assert_eq!(
        s.receive(
            1,
            Read::Status(0),
            Ok(json!({"server_capabilities":["device-stream-settings-v1"]})),
            &mut errors
        )[0]
        .op,
        "devices.stream.get"
    );
    let settings = json!({"ok":true,"fields":[{"key":"streaming.bitrate","label":"Bitrate","steps":[0,5,10,360]}],"values":{"streaming.bitrate":5}});
    s.receive(1, Read::Get(0), Ok(settings.clone()), &mut errors);
    let k = "peer:0:streaming.bitrate";
    let r = s.find(k).unwrap();
    assert_eq!(
        r.choices.iter().map(|p| p.1.as_str()).collect::<Vec<_>>(),
        ["Use global", "Automatic", "5 Mbps", "10 Mbps", "360 Mbps"]
    );
    assert!(s.set(k, json!(6)).is_none());
    let reset = s.set(k, Value::Null).unwrap();
    assert_eq!(
        reset.payload,
        json!({"hostId":"first","values":{"streaming.bitrate":null}})
    );
    assert!(s.set(k, json!(0)).is_none());
    s.receive(1, Read::Set(0, k.into()), Err(Value::Null), &mut errors);
    assert!(s.find(k).unwrap().editable() && errors.contains_key(k));
    s.start();
    s.receive(1, Read::Get(0), Ok(settings), &mut errors);
    assert!(s.sections().is_empty());
}
