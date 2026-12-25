//! Waking a sleeping host: port of `lib/state/wake.svelte.ts`. The Wake button turns while it
//! runs, and what went wrong stands under it; the device refresh hides the button.
use crate::i18n::{self, Language};
use serde_json::{Value, json};
use std::collections::HashMap;

#[derive(Debug, PartialEq)]
enum Status {
    Waking,
    /// The bridge's own sentence, when it has one.
    Failed(Option<String>),
}

#[derive(Debug, Default)]
pub struct Wake {
    status: HashMap<String, Status>,
}

impl Wake {
    /// The `profiles.wake` call for `id`, unless a wake for it is already running.
    pub fn begin(&mut self, id: &str) -> Option<(&'static str, Value)> {
        if self.waking(id) {
            return None;
        }
        self.status.insert(id.to_owned(), Status::Waking);
        Some(("profiles.wake", json!({ "id": id })))
    }

    /// The reply; true when the host answered.
    pub fn answered(&mut self, id: &str, reply: Result<Value, Value>) -> bool {
        let words = match reply {
            Ok(reply) if reply["online"] == json!(true) => {
                self.status.remove(id);
                return true;
            }
            Ok(_) => None,
            Err(error) => error["message"]
                .as_str()
                .or(error.as_str())
                .map(str::to_owned),
        };
        self.status.insert(id.to_owned(), Status::Failed(words));
        false
    }

    /// A page that opens again does not tell of an old try.
    pub fn forget_failure(&mut self, id: &str) {
        if !self.waking(id) {
            self.status.remove(id);
        }
    }

    pub fn waking(&self, id: &str) -> bool {
        self.status.get(id) == Some(&Status::Waking)
    }

    /// Why the host did not wake up; without a sentence of the bridge, that it did not answer.
    pub fn failure(&self, id: &str, language: Language) -> Option<String> {
        let Status::Failed(words) = self.status.get(id)? else {
            return None;
        };
        let none = || i18n::t(language, "devices.noWakeAnswer");
        Some(words.clone().unwrap_or_else(none))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_woken_host_leaves_no_stale_status_and_a_failure_always_says_something() {
        let mut wake = Wake::default();
        assert_eq!(wake.begin("h"), Some(("profiles.wake", json!({"id": "h"}))));
        assert_eq!(wake.begin("h"), None, "one wake at a time");
        assert!(wake.waking("h"));
        assert!(wake.answered("h", Ok(json!({"online": true}))));
        assert!(!wake.waking("h"));
        let mut says = |reply| {
            wake.begin("h");
            assert!(!wake.answered("h", reply));
            wake.failure("h", Language::En).unwrap()
        };
        let no_answer = i18n::t(Language::En, "devices.noWakeAnswer");
        assert_eq!(says(Ok(json!({"online": false}))), no_answer);
        assert_eq!(says(Err(json!({"code": "timeout"}))), no_answer);
        assert_eq!(
            says(Err(json!("Device access removed."))),
            "Device access removed."
        );
        assert_eq!(says(Err(json!({"message": "Typed", "code": "x"}))), "Typed");
        wake.forget_failure("h");
        assert_eq!(wake.failure("h", Language::En), None);
        wake.begin("h");
        wake.forget_failure("h");
        assert!(wake.waking("h"), "a try that runs goes on");
    }
}
