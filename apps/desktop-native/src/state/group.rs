//! The trusted group as the Devices page shows it: `group.status` and
//! `group.nearby` read into values, the owner's group operations as bridge calls, the local
//! countdowns, and every refusal worded from its contract code. No iced types.
use crate::i18n::{Language, t, t_with};
use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::time::Duration;

/// The group name offered when two alone devices pair.
pub const DEFAULT_GROUP_NAME: &str = "Home";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Me {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Member {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub online: bool,
    /// This device.
    pub this: bool,
    /// `#rrggbb` when the group has more devices of its kind, the same on all of them.
    pub color: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GroupView {
    pub id: String,
    pub name: String,
    pub members: Vec<Member>,
}

/// A request shown here: a device that asks to join (to pair while this device is alone), or
/// an invite into `group` from the device `name`.
#[derive(Clone, Debug, PartialEq)]
pub struct Incoming {
    pub request: String,
    pub name: String,
    pub kind: String,
    pub choices: [u8; 3],
    pub left: Duration,
    pub group: Option<String>,
}

/// This device's own ask or invite: the digits to pick on the other side once known, or why
/// it was refused (a contract code).
#[derive(Clone, Debug, PartialEq)]
pub struct Outgoing {
    pub request: String,
    pub digits: Option<u8>,
    pub to: String,
    pub left: Duration,
    pub refused: Option<String>,
    pub wait_secs: Option<u64>,
}

/// A row of Nearby: an alone device, or a group counted by its members on the network.
#[derive(Clone, Debug, PartialEq)]
pub enum NearbyRow {
    Device {
        id: String,
        name: String,
        kind: String,
    },
    Group {
        id: String,
        name: String,
        devices: usize,
    },
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Group {
    pub me: Me,
    pub group: Option<GroupView>,
    pub incoming: Vec<Incoming>,
    pub outgoing: Option<Outgoing>,
    pub nearby: Vec<NearbyRow>,
    /// Hosting is off: the stored group, nobody online, no changes.
    pub offline: bool,
}

/// One owner action on the group.
#[derive(Clone, Debug, PartialEq)]
pub enum GroupOp {
    /// Ask the device or group of a nearby row (its id) to let this alone device join.
    Ask(String),
    /// Invite the alone device of a nearby row into this group.
    Invite(String),
    /// Stop this device's ask or invite, or clear its refusal.
    Cancel(String),
    /// A pick on an incoming request; no pick is Reject.
    Decide {
        request: String,
        pick: Option<u8>,
        group_name: Option<String>,
    },
    Leave,
    Remove(String),
    RenameGroup(String),
    RenameDevice(String),
}

/// The bridge call of `op`.
pub fn request(op: &GroupOp) -> (&'static str, Value) {
    match op {
        // The host finds a nearby row by its id, a device's or a group's.
        GroupOp::Ask(id) => ("group.ask", json!({"device": id})),
        GroupOp::Invite(id) => ("group.invite", json!({"device": id})),
        GroupOp::Cancel(request) => ("group.cancel", json!({"request": request})),
        GroupOp::Decide {
            request,
            pick,
            group_name,
        } => {
            let mut payload = json!({"request": request, "pick": pick});
            if let Some(name) = group_name {
                payload["group_name"] = json!(name);
            }
            ("group.decide", payload)
        }
        GroupOp::Leave => ("group.leave", json!({})),
        GroupOp::Remove(id) => ("group.remove", json!({"device": id})),
        GroupOp::RenameGroup(name) => ("group.rename", json!({"name": name})),
        GroupOp::RenameDevice(name) => ("device.rename", json!({"name": name})),
    }
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

fn seconds(value: &Value) -> Duration {
    Duration::from_secs(value.as_u64().unwrap_or(0).min(3600))
}

fn digit(value: &Value) -> Option<u8> {
    value.as_u64().filter(|d| *d < 100).map(|d| d as u8)
}

/// It is written into a drawing, so nothing else may pass.
fn is_color(text: &str) -> bool {
    let digits = text.strip_prefix('#').unwrap_or_default();
    digits.len() == 6 && digits.bytes().all(|b| b.is_ascii_hexdigit())
}

/// `group.status` as the page shows it.
pub fn from_status(json: &Value) -> Result<Group> {
    let me = &json["me"];
    let me = Me {
        id: me["id"].as_str().context("no device id")?.to_owned(),
        name: text(&me["name"]),
    };
    let group = &json["group"];
    let group = group.is_object().then(|| GroupView {
        id: text(&group["id"]),
        name: text(&group["name"]),
        members: group["members"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|m| {
                Some(Member {
                    id: m["id"].as_str()?.to_owned(),
                    name: text(&m["name"]),
                    kind: text(&m["kind"]),
                    online: m["online"] == true,
                    this: m["this"] == true,
                    color: m["color"]
                        .as_str()
                        .filter(|c| is_color(c))
                        .map(str::to_owned),
                })
            })
            .collect(),
    });
    let incoming = json["incoming"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| {
            let choices = row["choices"].as_array()?;
            let choices = [
                digit(choices.first()?)?,
                digit(choices.get(1)?)?,
                digit(choices.get(2)?)?,
            ];
            Some(Incoming {
                request: row["request"].as_str()?.to_owned(),
                name: text(&row["name"]),
                kind: text(&row["kind"]),
                choices,
                left: seconds(&row["expires_in"]),
                group: row["group"].as_str().map(str::to_owned),
            })
        })
        .collect();
    // Indexing the Value, not the Map: a missing field is null, never a panic.
    let o = &json["outgoing"];
    let outgoing = o.is_object().then(|| Outgoing {
        request: text(&o["request"]),
        digits: digit(&o["digits"]),
        to: text(&o["to"]),
        left: seconds(&o["expires_in"]),
        refused: o["refused"].as_str().map(str::to_owned),
        wait_secs: o["wait_secs"].as_u64(),
    });
    Ok(Group {
        me,
        group,
        incoming,
        outgoing,
        nearby: Vec::new(),
        offline: json["offline"] == true,
    })
}

/// `group.nearby`'s rows; anything malformed is left out.
pub fn nearby(json: &Value) -> Vec<NearbyRow> {
    json["rows"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| match row["type"].as_str()? {
            "device" => Some(NearbyRow::Device {
                id: row["device_id"].as_str()?.to_owned(),
                name: text(&row["name"]),
                kind: text(&row["kind"]),
            }),
            "group" => Some(NearbyRow::Group {
                id: row["group_id"].as_str()?.to_owned(),
                name: text(&row["group_name"]),
                devices: row["devices"].as_u64().unwrap_or(0) as usize,
            }),
            _ => None,
        })
        .collect()
}

impl NearbyRow {
    pub fn id(&self) -> &str {
        match self {
            Self::Device { id, .. } | Self::Group { id, .. } => id,
        }
    }
}

impl Group {
    /// A new `group.status`; Nearby stays until it is searched again.
    pub fn read(&mut self, json: &Value) -> Result<()> {
        let nearby = std::mem::take(&mut self.nearby);
        *self = from_status(json)?;
        self.nearby = nearby;
        Ok(())
    }

    /// The countdowns run here between reads; an outgoing request that ran out closes.
    pub fn tick(&mut self, elapsed: Duration) {
        for request in &mut self.incoming {
            request.left = request.left.saturating_sub(elapsed);
        }
        self.incoming.retain(|r| !r.left.is_zero());
        if let Some(o) = &mut self.outgoing {
            o.left = o.left.saturating_sub(elapsed);
            if o.refused.is_none() && o.left.is_zero() {
                self.outgoing = None;
            }
        }
    }

    /// Nearby as this device may use it: a member sees only alone devices.
    pub fn nearby_rows(&self) -> Vec<&NearbyRow> {
        self.nearby
            .iter()
            .filter(|row| self.group.is_none() || matches!(row, NearbyRow::Device { .. }))
            .collect()
    }

    /// The op a nearby row's button starts: ask while alone, invite as a member.
    pub fn nearby_op(&self, row: &NearbyRow) -> GroupOp {
        match (row, &self.group) {
            (NearbyRow::Device { id, .. }, Some(_)) => GroupOp::Invite(id.clone()),
            _ => GroupOp::Ask(row.id().to_owned()),
        }
    }

    pub fn incoming(&self, request: &str) -> Option<&Incoming> {
        self.incoming.iter().find(|r| r.request == request)
    }

    /// Both sides are alone: the approver names the new group first.
    pub fn names_new_group(&self, request: &Incoming) -> bool {
        self.group.is_none() && request.group.is_none()
    }

    /// This device's own colour.
    pub fn own_color(&self) -> Option<String> {
        let members = self.group.iter().flat_map(|g| g.members.iter());
        members.filter(|m| m.this).find_map(|m| m.color.clone())
    }

    /// The other members.
    pub fn others(&self) -> impl Iterator<Item = &Member> {
        self.group
            .iter()
            .flat_map(|g| g.members.iter())
            .filter(|m| !m.this)
    }

    pub fn group_name(&self) -> &str {
        self.group.as_ref().map_or("", |g| g.name.as_str())
    }

    pub fn member_name(&self, id: &str) -> Option<&str> {
        self.others().find(|m| m.id == id).map(|m| m.name.as_str())
    }

    /// The line under the requester's digits.
    pub fn outgoing_words(&self, language: Language) -> String {
        let Some(o) = &self.outgoing else {
            return String::new();
        };
        if let Some(code) = &o.refused {
            return refusal(language, code, o.wait_secs);
        }
        let Some(digits) = o.digits else {
            return t_with(language, "join.asking", &[("device", &o.to)]);
        };
        let digits = format!("{digits:02}");
        let to_group = self
            .nearby
            .iter()
            .any(|row| matches!(row, NearbyRow::Group { name, .. } if *name == o.to));
        if to_group {
            t_with(
                language,
                "join.pickInGroup",
                &[("digits", &digits), ("group", &o.to)],
            )
        } else {
            t_with(
                language,
                "join.pickOn",
                &[("digits", &digits), ("device", &o.to)],
            )
        }
    }

    /// The approver's title for `request`.
    pub fn incoming_title(&self, language: Language, request: &Incoming) -> String {
        match (&request.group, &self.group) {
            (Some(group), _) => t_with(
                language,
                "join.invite",
                &[("group", group), ("device", &request.name)],
            ),
            (None, Some(group)) => t_with(
                language,
                "join.wantsToJoin",
                &[("device", &request.name), ("group", &group.name)],
            ),
            (None, None) => t_with(language, "join.wantsToPair", &[("device", &request.name)]),
        }
    }
}

/// `m:ss`.
pub fn countdown(left: Duration) -> String {
    let secs = left.as_secs();
    format!("{}:{:02}", secs / 60, secs % 60)
}

/// A refusal's words from its contract code, never from message text.
pub fn refusal(language: Language, code: &str, wait_secs: Option<u64>) -> String {
    match code {
        "busy" => t(language, "join.refused.busy"),
        "wrong-pick" => t(language, "join.refused.wrongPick"),
        "rejected" => t(language, "join.refused.rejected"),
        "expired" => t(language, "join.refused.expired"),
        "full" => t(language, "join.refused.full"),
        "waiting" => t(language, "join.refused.waiting"),
        "wait" => t_with(
            language,
            "join.refused.wait",
            &[(
                "time",
                &countdown(Duration::from_secs(wait_secs.unwrap_or(60))),
            )],
        ),
        "removed" => t(language, "join.refused.removed"),
        "not-member" => t(language, "join.refused.notMember"),
        "update-required" => t(language, "join.refused.updateRequired"),
        "connection-required" => t(language, "join.refused.unreachable"),
        "value-invalid" => t(language, "join.refused.invalidName"),
        _ => t(language, "join.refused.failed"),
    }
}

/// The refusal in the reply of `op` (`{"ok":false,"error":code}`), or a bridge failure's code.
pub fn reply_refusal(
    language: Language,
    op: Option<&GroupOp>,
    result: &Result<Value, Value>,
) -> Option<String> {
    let reply = match result {
        Ok(reply) if reply["ok"] != false => return None,
        Ok(reply) => reply,
        Err(error) => error,
    };
    let code = reply["error"]
        .as_str()
        .or(reply["code"].as_str())
        .unwrap_or("");
    if code == "busy" && matches!(op, Some(GroupOp::Remove(_))) {
        return Some(t(language, "join.refused.removeBusy"));
    }
    Some(refusal(language, code, reply["wait_secs"].as_u64()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alone() -> Value {
        json!({"me": {"id": "me", "name": "GamingPc", "kind": "computer"}, "group": null,
               "incoming": [], "outgoing": null, "offline": false})
    }

    #[test]
    fn a_devices_color_is_the_groups_and_nothing_else_reaches_a_drawing() {
        let mut json = member();
        json["group"]["members"][0]["color"] = json!("#ff6b6b");
        json["group"]["members"][1]["color"] = json!("red\"/><image href=\"x");
        let group = from_status(&json).unwrap();
        let colors: Vec<_> = group
            .group
            .unwrap()
            .members
            .into_iter()
            .map(|m| m.color)
            .collect();
        assert_eq!(colors, [Some("#ff6b6b".to_owned()), None]);
    }

    fn member() -> Value {
        json!({
            "me": {"id": "me", "name": "GamingPc", "kind": "computer"},
            "group": {"id": "g", "name": "Home", "members": [
                {"id": "me", "name": "GamingPc", "kind": "computer", "online": true, "this": true},
                {"id": "ph", "name": "Pixel", "kind": "phone", "online": false, "this": false},
            ]},
            "incoming": [{"request": "r1", "name": "TV", "kind": "tv", "choices": [17, 42, 88],
                          "expires_in": 90}],
            "outgoing": {"request": "o1", "digits": 7, "to": "studybook", "expires_in": 3,
                         "refused": null},
            "offline": false,
        })
    }

    #[test]
    fn status_alone_and_member_parse() {
        let alone = from_status(&alone()).unwrap();
        assert_eq!(alone.me.name, "GamingPc");
        assert!(alone.group.is_none() && alone.incoming.is_empty() && alone.outgoing.is_none());
        let member = from_status(&member()).unwrap();
        let group = member.group.as_ref().unwrap();
        assert_eq!((group.name.as_str(), group.members.len()), ("Home", 2));
        assert_eq!(
            member.others().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["ph"]
        );
        assert_eq!(member.incoming[0].choices, [17, 42, 88]);
        assert_eq!(member.incoming[0].left, Duration::from_secs(90));
        assert_eq!(member.outgoing.as_ref().unwrap().digits, Some(7));
        assert!(from_status(&json!({})).is_err());
        let words = member.outgoing_words(Language::En);
        assert_eq!(words, "Pick 07 on studybook");
        assert_eq!(
            member.incoming_title(Language::En, &member.incoming[0]),
            "TV wants to join the Home group"
        );
        assert_eq!(
            alone.incoming_title(Language::En, &member.incoming[0]),
            "TV wants to pair"
        );
    }

    #[test]
    fn decide_without_pick_is_reject() {
        let (op, payload) = request(&GroupOp::Decide {
            request: "r1".into(),
            pick: None,
            group_name: None,
        });
        assert_eq!(op, "group.decide");
        assert_eq!(payload, json!({"request": "r1", "pick": null}));
        let (_, named) = request(&GroupOp::Decide {
            request: "r1".into(),
            pick: Some(42),
            group_name: Some(DEFAULT_GROUP_NAME.into()),
        });
        assert_eq!(
            named,
            json!({"request": "r1", "pick": 42, "group_name": "Home"})
        );
    }

    #[test]
    fn outgoing_expires_after_countdown() {
        let mut group = from_status(&member()).unwrap();
        group.tick(Duration::from_secs(2));
        assert_eq!(
            group.outgoing.as_ref().unwrap().left,
            Duration::from_secs(1)
        );
        group.tick(Duration::from_secs(2));
        assert!(group.outgoing.is_none());
        assert_eq!(group.incoming[0].left, Duration::from_secs(86));
        group.tick(Duration::from_secs(90));
        assert!(group.incoming.is_empty());
        // A refusal stays until it is closed.
        let mut refused = member();
        refused["outgoing"]["refused"] = json!("wait");
        refused["outgoing"]["wait_secs"] = json!(600);
        let mut group = from_status(&refused).unwrap();
        group.tick(Duration::from_secs(10));
        assert_eq!(
            group.outgoing_words(Language::En),
            "Too many tries. Try again in 10:00."
        );
    }

    #[test]
    fn nearby_rows_ask_while_alone_and_invite_devices_as_a_member() {
        let rows = nearby(&json!({"rows": [
            {"type": "device", "device_id": "d1", "name": "studybook", "kind": "computer"},
            {"type": "group", "group_id": "g2", "group_name": "Sam", "devices": 3},
            {"type": "other"},
        ]}));
        assert_eq!(rows.len(), 2);
        let mut alone = from_status(&alone()).unwrap();
        alone.nearby = rows.clone();
        assert_eq!(alone.nearby_rows().len(), 2);
        assert_eq!(alone.nearby_op(&rows[0]), GroupOp::Ask("d1".into()));
        assert_eq!(alone.nearby_op(&rows[1]), GroupOp::Ask("g2".into()));
        let mut member = from_status(&member()).unwrap();
        member.nearby = rows.clone();
        assert_eq!(member.nearby_rows(), [&rows[0]]);
        assert_eq!(member.nearby_op(&rows[0]), GroupOp::Invite("d1".into()));
        // An ask to a group words its digits for the group.
        alone.outgoing = Some(Outgoing {
            request: "o".into(),
            digits: Some(42),
            to: "Sam".into(),
            left: Duration::from_secs(60),
            refused: None,
            wait_secs: None,
        });
        assert_eq!(
            alone.outgoing_words(Language::En),
            "Pick 42 on a device in the Sam group"
        );
        let kept = alone.nearby.clone();
        alone.read(&self::alone()).unwrap();
        assert_eq!(alone.nearby, kept, "a status read keeps Nearby");
    }

    #[test]
    fn refusals_are_worded_from_their_codes() {
        for code in [
            "busy",
            "wrong-pick",
            "rejected",
            "expired",
            "full",
            "wait",
            "removed",
            "not-member",
            "update-required",
        ] {
            for language in [Language::En, Language::Ar] {
                let words = refusal(language, code, Some(5));
                assert!(!words.starts_with("join."), "{code} {language:?}");
            }
        }
        let busy = Ok(json!({"ok": false, "error": "busy", "message": "ignored"}));
        let refused = |op| reply_refusal(Language::En, op, &busy);
        assert_eq!(refused(None), Some(refusal(Language::En, "busy", None)));
        assert_ne!(refused(None), refused(Some(&GroupOp::Remove("d".into()))));
        let done = Ok(json!({"ok": true}));
        assert_eq!(reply_refusal(Language::En, None, &done), None);
    }
}
