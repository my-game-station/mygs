//! Joining the trusted group (spec "Joining"): the requests this device holds, the ones it
//! shows for another member or for an inviting member, and their limits (`gate`): one
//! waiting request per requester, 120 s, five free failures then the escalating waits, ten
//! minutes after Reject or a wrong pick, 20 failed tries per hour. The network side is
//! `station`; a left device's `leave` waits in `outbox`.
use super::codes;
use super::digits;
use super::gate::{Limits, REQUEST_TTL};
use super::{DeviceCard, DeviceId, DeviceKind, device_id_of, valid_name};
use serde_json::{Value, json};
use std::net::IpAddr;
use std::time::Instant;
use tokio::sync::{oneshot, watch};

/// The group name the approver's field starts with when two alone devices pair.
pub const DEFAULT_GROUP_NAME: &str = "Home";
/// Requests held or shown here at once; more are refused `busy`.
const MAX_SHOWN: usize = 16;

/// A device or group name the owner typed: trimmed, 1 to 40 characters, no control or bidi
/// characters.
pub fn clean_name(name: &str) -> Option<String> {
    let name = name.trim();
    valid_name(name).then(|| name.to_owned())
}

/// Why a join request was refused; the asking device words it from the code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    Rejected,
    WrongPick,
    Busy,
    Expired,
    Full,
    /// Too many tries, or ten minutes after a Reject or wrong pick: seconds to wait.
    Wait(u64),
    Waiting,
    Removed,
    /// This device's own ask or invite found no answer; never sent on the wire.
    Unreachable,
}

impl Refusal {
    pub fn code(self) -> &'static str {
        match self {
            Self::Rejected => codes::REJECTED,
            Self::WrongPick => codes::WRONG_PICK,
            Self::Busy => codes::BUSY,
            Self::Expired => codes::EXPIRED,
            Self::Full => codes::GROUP_FULL,
            Self::Wait(_) => codes::WAIT,
            Self::Waiting => codes::WAITING,
            Self::Removed => codes::REMOVED,
            Self::Unreachable => codes::CONNECTION_REQUIRED,
        }
    }
    pub fn reply(self) -> Value {
        match self {
            Self::Wait(secs) => json!({"refused": self.code(), "wait_secs": secs}),
            _ => json!({"refused": self.code()}),
        }
    }
    /// A `{"refused":..}` reply.
    pub fn parse(reply: &Value) -> Option<Refusal> {
        Some(match reply["refused"].as_str()? {
            codes::REJECTED => Self::Rejected,
            codes::WRONG_PICK => Self::WrongPick,
            codes::BUSY => Self::Busy,
            codes::EXPIRED => Self::Expired,
            codes::GROUP_FULL => Self::Full,
            codes::WAIT => Self::Wait(reply["wait_secs"].as_u64().unwrap_or(1)),
            codes::WAITING => Self::Waiting,
            codes::REMOVED => Self::Removed,
            _ => Self::Rejected,
        })
    }
}

/// A member's answer to a request. The first answer wins; any later one is `Settled`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Approved,
    Refused,
    Settled,
}

impl Decision {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Approved => "approved",
            Self::Refused => "refused",
            Self::Settled => "settled",
        }
    }
    pub fn parse(value: &str) -> Decision {
        match value {
            "approved" => Self::Approved,
            "refused" => Self::Refused,
            _ => Self::Settled,
        }
    }
}

/// How a request held here ended, for the asking device's connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Waiting,
    Granted,
    Refused(Refusal),
}

/// A request this device now holds: its id, this side's nonce, and how it ends.
pub struct Waiting {
    pub request: String,
    pub nonce: digits::Nonce,
    pub outcome: watch::Receiver<Outcome>,
}

/// The owner's pick on a request another device holds (an offer or an invite). The task
/// that holds the stream answers `done`.
pub struct Pick {
    pub pick: Option<u8>,
    pub done: oneshot::Sender<Decision>,
}

enum Source {
    /// Asked here and decided here. `right` is known after the asking device's nonce.
    Held {
        requester: DeviceCard,
        id: DeviceId,
        source: IpAddr,
        right: Option<u8>,
        decided: bool,
        outcome: watch::Sender<Outcome>,
    },
    /// Held by another member (an offer), or an invite into `group`.
    Remote {
        pick: Option<oneshot::Sender<Pick>>,
        group: Option<String>,
    },
}

struct Shown {
    request: String,
    name: String,
    kind: DeviceKind,
    choices: [u8; 3],
    expires_at: Instant,
    source: Source,
}

#[derive(Default)]
pub struct Joins {
    limits: Limits,
    shown: Vec<Shown>,
}

pub fn request_id() -> String {
    crate::cursor::hex(&digits::Nonce::random().0[..16])
}

impl Joins {
    /// The limits a request from `source` (device `id`) must pass now.
    pub fn check(&mut self, now: Instant, source: IpAddr, id: &DeviceId) -> Result<(), Refusal> {
        self.expire(now);
        if self
            .shown
            .iter()
            .any(|s| matches!(&s.source, Source::Held { id: held, .. } if held == id))
        {
            return Err(Refusal::Waiting);
        }
        if let Some(wait) = self.limits.wait(now, source, id) {
            return Err(Refusal::Wait(wait));
        }
        if self.shown.len() >= MAX_SHOWN {
            return Err(Refusal::Busy);
        }
        if self.limits.count_request(now, source) {
            Ok(())
        } else {
            Err(Refusal::Wait(
                self.limits.wait(now, source, id).unwrap_or(60),
            ))
        }
    }

    /// An alone device asks: the request is held here, and shown once its nonce arrives.
    pub fn ask(
        &mut self,
        now: Instant,
        source: IpAddr,
        requester: DeviceCard,
    ) -> Result<Waiting, Refusal> {
        let id = device_id_of(&requester.certificate);
        self.check(now, source, &id)?;
        let request = request_id();
        let (outcome, receiver) = watch::channel(Outcome::Waiting);
        self.shown.push(Shown {
            request: request.clone(),
            name: requester.name.clone(),
            kind: requester.kind,
            choices: [0; 3],
            expires_at: now + REQUEST_TTL,
            source: Source::Held {
                requester,
                id,
                source,
                right: None,
                decided: false,
                outcome,
            },
        });
        Ok(Waiting {
            request,
            nonce: digits::Nonce::random(),
            outcome: receiver,
        })
    }

    /// The asking device sent its nonce: the request shows its three choices.
    pub fn reveal(&mut self, request: &str, right: u8) {
        if let Some(shown) = self.shown.iter_mut().find(|s| s.request == request)
            && let Source::Held { right: held, .. } = &mut shown.source
        {
            *held = Some(right);
            shown.choices = digits::random_choices(right);
        }
    }

    /// Show a request another device holds; the returned receiver gets the owner's pick.
    pub fn show(
        &mut self,
        now: Instant,
        request: &str,
        name: &str,
        kind: DeviceKind,
        right: u8,
        group: Option<String>,
    ) -> Result<oneshot::Receiver<Pick>, Refusal> {
        self.expire(now);
        if self.shown.len() >= MAX_SHOWN || self.shown.iter().any(|s| s.request == request) {
            return Err(Refusal::Busy);
        }
        let (pick, receiver) = oneshot::channel();
        self.shown.push(Shown {
            request: request.to_owned(),
            name: name.to_owned(),
            kind,
            choices: digits::random_choices(right),
            expires_at: now + REQUEST_TTL,
            source: Source::Remote {
                pick: Some(pick),
                group,
            },
        });
        Ok(receiver)
    }

    pub fn holds(&self, request: &str) -> bool {
        self.shown
            .iter()
            .any(|s| s.request == request && matches!(s.source, Source::Held { .. }))
    }

    /// The device asking in a request held here.
    pub fn requester(&self, request: &str) -> Option<DeviceCard> {
        self.shown.iter().find_map(|s| match &s.source {
            Source::Held { requester, .. } if s.request == request => Some(requester.clone()),
            _ => None,
        })
    }

    /// Decide a request held here. The first decision wins; a later one, or one on a
    /// request that ended, is `Settled`.
    pub fn decide(&mut self, now: Instant, request: &str, pick: Option<u8>) -> Decision {
        self.expire(now);
        let Some(shown) = self.shown.iter_mut().find(|s| s.request == request) else {
            return Decision::Settled;
        };
        let Source::Held {
            id,
            source,
            right: Some(right),
            decided: decided @ false,
            ..
        } = &mut shown.source
        else {
            return Decision::Settled;
        };
        if pick == Some(*right) {
            *decided = true;
            self.limits.succeeded(*source, id);
            return Decision::Approved;
        }
        let (source, id) = (*source, id.clone());
        let wrong = pick.is_some();
        self.limits.refused(now, source, &id, wrong);
        let refusal = if wrong {
            Refusal::WrongPick
        } else {
            Refusal::Rejected
        };
        self.finish(request, Outcome::Refused(refusal));
        Decision::Refused
    }

    /// End a request held here; its connection writes `outcome`.
    pub fn finish(&mut self, request: &str, outcome: Outcome) {
        if let Some(i) = self.shown.iter().position(|s| s.request == request) {
            if let Source::Held {
                outcome: sender, ..
            } = &self.shown[i].source
            {
                let _ = sender.send(outcome);
            }
            self.shown.remove(i);
        }
    }

    /// The asking device left before a decision: after the reveal, a failed try.
    pub fn cancel(&mut self, now: Instant, request: &str) {
        if let Some(Shown {
            source:
                Source::Held {
                    id,
                    source,
                    right: Some(_),
                    decided: false,
                    ..
                },
            ..
        }) = self.shown.iter().find(|s| s.request == request)
        {
            let (source, id) = (*source, id.clone());
            self.limits.failed(now, source, &id);
        }
        self.finish(request, Outcome::Refused(Refusal::Expired));
    }

    /// Forget a request nobody could show (`busy`): not a failed try.
    pub fn drop_unshown(&mut self, request: &str) {
        self.finish(request, Outcome::Refused(Refusal::Busy));
    }

    /// The owner's pick goes to the task holding a request another device holds.
    pub fn take_pick(&mut self, request: &str) -> Option<oneshot::Sender<Pick>> {
        let i = self.shown.iter().position(|s| s.request == request)?;
        let pick = match &mut self.shown[i].source {
            Source::Remote { pick, .. } => pick.take(),
            Source::Held { .. } => None,
        };
        self.shown.remove(i);
        pick
    }

    /// The holder settled a request shown here, or its stream ended.
    pub fn unshow(&mut self, request: &str) {
        self.shown
            .retain(|s| s.request != request || matches!(s.source, Source::Held { .. }));
    }

    /// Limits for an invite this device answers (the inviter is the one counted).
    pub fn limits(&mut self) -> &mut Limits {
        &mut self.limits
    }

    /// End requests past their 120 s. A held one that was shown is a failed try.
    pub fn expire(&mut self, now: Instant) {
        let ended: Vec<String> = self
            .shown
            .iter()
            .filter(|s| now >= s.expires_at)
            .map(|s| s.request.clone())
            .collect();
        for request in ended {
            self.cancel(now, &request);
        }
    }

    /// What the owner sees: requests with their choices, newest last.
    pub fn incoming(&mut self, now: Instant) -> Vec<Value> {
        self.expire(now);
        self.shown
            .iter()
            .filter(|s| match &s.source {
                Source::Held { right, decided, .. } => right.is_some() && !decided,
                Source::Remote { pick, .. } => pick.is_some(),
            })
            .map(|s| {
                let mut row = json!({
                    "request": s.request,
                    "name": s.name,
                    "kind": s.kind.as_str(),
                    "choices": s.choices,
                    "expires_in": s.expires_at.saturating_duration_since(now).as_secs(),
                });
                if let Source::Remote {
                    group: Some(group), ..
                } = &s.source
                {
                    row["group"] = json!(group);
                }
                row
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ServerIdentity;

    fn card(name: &str) -> DeviceCard {
        let identity = ServerIdentity::generate().unwrap();
        crate::group::DeviceKey::from_identity(&identity)
            .unwrap()
            .card(name, DeviceKind::Phone)
    }

    #[test]
    fn first_decision_wins_and_a_later_one_is_settled() {
        let mut joins = Joins::default();
        let now = Instant::now();
        let source = "192.0.2.1".parse().unwrap();
        let waiting = joins.ask(now, source, card("Phone")).unwrap();
        joins.reveal(&waiting.request, 42);
        assert_eq!(
            joins.decide(now, &waiting.request, Some(42)),
            Decision::Approved
        );
        assert_eq!(
            joins.decide(now, &waiting.request, Some(42)),
            Decision::Settled
        );
        joins.finish(&waiting.request, Outcome::Granted);
        assert_eq!(*waiting.outcome.borrow(), Outcome::Granted);
    }

    #[test]
    fn expiry_after_the_reveal_refuses_expired() {
        let mut joins = Joins::default();
        let now = Instant::now();
        let waiting = joins
            .ask(now, "192.0.2.1".parse().unwrap(), card("Phone"))
            .unwrap();
        joins.reveal(&waiting.request, 7);
        assert_eq!(joins.incoming(now).len(), 1);
        joins.expire(now + REQUEST_TTL);
        assert_eq!(
            *waiting.outcome.borrow(),
            Outcome::Refused(Refusal::Expired)
        );
        assert!(joins.incoming(now + REQUEST_TTL).is_empty());
    }
}
