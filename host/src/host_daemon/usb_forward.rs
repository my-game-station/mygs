//! USB device forwarding, the owner's side (build list 107). A paired device asks with
//! `POST /mygs/v1/usb/forward` and a `UsbDevice` body, and repeats the ask to learn the answer:
//! `{"state": "waiting" | "allowed" | "denied"}`. While it waits the host asks "Laptop wants to
//! use G29 Driving Force Racing Wheel", Allow or Deny (`asks`). The owner or any device of
//! the group but the asker answers; no answer allows nothing.
//!
//! The streaming worker asks the same route for the device before it attaches anything, so
//! the owner's decision is checked here, on the host.
//! The name, vendor, product and class in the ask are the device's claim: the worker detaches
//! an attachment whose descriptors differ or that is a keyboard, mouse, disk or hub
//! (`mss_usbip_relay::Imported::check`).
// shortcut: decisions live in memory for this run of the host, so a restart asks again;
// persist them in a state file when the owner wants a device remembered.
use super::asks::{AskRefusal, NewRecord, Subject};
use super::wire::WireReply;
use super::{Shared, lock};
use crate::feature::TrustedClient;
use mss_usbip_relay::UsbDevice;
use mygs_page::question::{self, Question};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

pub const PATH: &str = mss_usbip_relay::ROUTE;
pub const KEY_PREFIX: &str = "usb:forward:";
/// Waiting asks one device keeps at once; a device that asks for more is denied without a
/// prompt. Answered asks do not count, and neither do another device's.
const MAX_ASKS: usize = 32;

/// What the owner said per ask; `None` is still waiting.
pub struct Decisions {
    run: u64,
    asks: Mutex<HashMap<String, Option<bool>>>,
}
impl Default for Decisions {
    fn default() -> Self {
        // Keys of an earlier run never match, so its questions close at start.
        let run = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        Self {
            run,
            asks: Mutex::default(),
        }
    }
}
impl Decisions {
    fn client_prefix(&self, client: &str) -> String {
        format!("{KEY_PREFIX}{}:{}:", self.run, client.to_ascii_lowercase())
    }
    fn key(&self, client: &str, device: &UsbDevice) -> String {
        format!(
            "{}{:04x}:{:04x}",
            self.client_prefix(client),
            device.vendor,
            device.product
        )
    }
    /// The state of `client`'s ask for `device`; "waiting" needs its question (`route`).
    pub fn ask(&self, client: &TrustedClient, device: &UsbDevice) -> &'static str {
        let key = self.key(&client.id, device);
        let prefix = self.client_prefix(&client.id);
        let mut asks = lock(&self.asks);
        let waiting = asks
            .iter()
            .filter(|(k, d)| d.is_none() && k.starts_with(&prefix))
            .count();
        match asks.get(&key) {
            Some(Some(true)) => "allowed",
            Some(Some(false)) => "denied",
            Some(None) => "waiting",
            None if waiting >= MAX_ASKS => "denied",
            None => {
                asks.insert(key, None);
                "waiting"
            }
        }
    }
    /// The answer to the ask `key`. False for a key nobody asked with.
    pub fn decide(&self, key: &str, allow: bool) -> bool {
        match lock(&self.asks).get_mut(key) {
            Some(decision) => {
                *decision = Some(allow);
                true
            }
            None => false,
        }
    }
    /// The keys still without an answer.
    pub fn waiting(&self) -> HashSet<String> {
        let asks = lock(&self.asks);
        asks.iter()
            .filter(|(_, d)| d.is_none())
            .map(|(k, _)| k.clone())
            .collect()
    }
}

/// One line of at most 120 characters: a device's name and a USB label are its word.
fn title(text: String) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(120)
        .collect()
}

/// Any device of the group but the asker may allow it.
fn question(client: &TrustedClient, device: &UsbDevice) -> anyhow::Result<Question> {
    let (name, label) = (&client.name, device.label());
    question::sanitize(serde_json::from_value(json!({
        "id": "usb",
        "title": title(format!("{name} wants to use {label}")),
        // The name is the asking device's word; the worker checks the rest.
        "body": "Name reported by the device",
        "translations": {"ar": {"title": title(format!("يريد {name} استخدام {label}")), "help": "الاسم كما أبلغ عنه الجهاز"}},
        "choices": [
            {"id": "deny", "label": "Deny", "role": "safe", "default": true,
             "translations": {"ar": {"label": "رفض"}}},
            {"id": "allow", "label": "Allow", "translations": {"ar": {"label": "سماح"}}},
        ],
    }))?)
}

pub(super) async fn route(
    shared: &Arc<Shared>,
    method: &str,
    client: Option<&TrustedClient>,
    body: Option<&Value>,
) -> WireReply {
    if method != "POST" {
        return WireReply::error(405, "method-not-allowed");
    }
    // The host's own app has no other machine to forward from.
    let Some(client) = client else {
        return WireReply::error(403, "not-paired");
    };
    if !super::controllers::paired(shared, Some(client)).await {
        return WireReply::error(403, "not-paired");
    }
    let Some(device) = body.and_then(|b| serde_json::from_value::<UsbDevice>(b.clone()).ok())
    else {
        return WireReply::error(400, "bad-body");
    };
    if device.validate().is_err() {
        return WireReply::error(403, "usb-device-refused");
    }
    let state = shared.usb_forward.ask(client, &device);
    if state == "waiting" {
        let key = shared.usb_forward.key(&client.id, &device);
        let (shared, client) = (shared.clone(), client.clone());
        let asked = super::blocking(move || {
            let new = NewRecord {
                subject: Subject::Usb { key },
                origin: Some(client.id.clone()),
                approval: true,
                background: true,
                game: None,
                game_title: None,
                question: question(&client, &device)?,
                expires: None,
            };
            super::ask_control::post(&shared, new)
        })
        .await;
        // The device asks again to learn the answer, so a question not stored is tried again.
        if let Err(AskRefusal::Storage(error)) = asked {
            super::ask_control::log("usb question not stored", &error);
        }
    }
    WireReply::json(200, &json!({"state": state}))
}

/// Every form this question takes.
#[cfg(test)]
pub(super) fn samples() -> Vec<Question> {
    vec![question(&tests::client(tests::LAPTOP), &tests::wheel()).unwrap()]
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn client(id: &str) -> TrustedClient {
        TrustedClient {
            paired_at: None,
            last_seen: None,
            console: false,
            kind: None,
            method: None,
            approved_by: None,
            id: id.into(),
            name: "Laptop".into(),
        }
    }
    pub(super) fn wheel() -> UsbDevice {
        serde_json::from_value(json!({"bus_id": "1-2", "busnum": 1, "devnum": 7,
            "vendor": 0x046d, "product": 0xc24f, "speed": "high", "class": 0,
            "name": "G29 Driving Force Racing Wheel"}))
        .unwrap()
    }
    pub(super) const LAPTOP: &str = "00000000-0000-4000-8000-00000000000A";
    const PHONE: &str = "00000000-0000-4000-8000-00000000000b";

    #[test]
    fn a_device_waits_until_it_is_allowed_and_only_that_device_is() {
        let decisions = Decisions::default();
        assert_eq!(decisions.ask(&client(LAPTOP), &wheel()), "waiting");
        assert_eq!(decisions.ask(&client(LAPTOP), &wheel()), "waiting");
        let key = decisions.key(LAPTOP, &wheel());
        assert!(key.starts_with(KEY_PREFIX) && key.ends_with("0a:046d:c24f"));
        assert_eq!(decisions.waiting(), HashSet::from([key.clone()]));
        // A key nobody asked with decides nothing.
        assert!(!decisions.decide("usb:forward:0:x:046d:c24f", true));
        assert_eq!(decisions.ask(&client(LAPTOP), &wheel()), "waiting");
        assert!(decisions.decide(&key, true));
        assert_eq!(decisions.ask(&client(LAPTOP), &wheel()), "allowed");
        assert!(decisions.waiting().is_empty());
        // Another paired device, and another USB device of the same one, ask for themselves.
        assert_eq!(decisions.ask(&client(PHONE), &wheel()), "waiting");
        let mut stick = wheel();
        stick.product = 0xc215;
        assert_eq!(decisions.ask(&client(LAPTOP), &stick), "waiting");
    }

    #[test]
    fn deny_refuses_and_a_new_run_asks_again() {
        let decisions = Decisions::default();
        decisions.ask(&client(LAPTOP), &wheel());
        let key = decisions.key(LAPTOP, &wheel());
        assert!(decisions.decide(&key, false));
        assert_eq!(decisions.ask(&client(LAPTOP), &wheel()), "denied");
        let next = Decisions {
            run: decisions.run + 1,
            asks: Mutex::default(),
        };
        assert_eq!(next.ask(&client(LAPTOP), &wheel()), "waiting");
        assert!(!next.waiting().contains(&key), "the old question closes");
    }

    #[test]
    fn a_long_or_broken_name_still_makes_a_question() {
        let mut named = client(LAPTOP);
        named.name = format!("Lap\ntop{}", "x".repeat(200));
        let q = question(&named, &wheel()).unwrap();
        assert_eq!(q.title.chars().count(), 120);
        let q = question(&client(LAPTOP), &wheel()).unwrap();
        assert_eq!(
            q.title,
            "Laptop wants to use G29 Driving Force Racing Wheel"
        );
        assert_eq!(q.choices.iter().find(|c| c.default).unwrap().id, "deny");
    }

    #[test]
    fn asks_are_bounded() {
        let decisions = Decisions::default();
        let mut device = wheel();
        for product in 0..MAX_ASKS as u16 {
            device.product = product;
            assert_eq!(decisions.ask(&client(LAPTOP), &device), "waiting");
        }
        device.product = 0x7777;
        assert_eq!(decisions.ask(&client(LAPTOP), &device), "denied");
        // Another device still gets its prompt.
        assert_eq!(decisions.ask(&client(PHONE), &device), "waiting");
        // An answered ask frees its slot.
        device.product = 0;
        let key = decisions.key(LAPTOP, &device);
        assert!(decisions.decide(&key, false));
        device.product = 0x7778;
        assert_eq!(decisions.ask(&client(LAPTOP), &device), "waiting");
    }
}
