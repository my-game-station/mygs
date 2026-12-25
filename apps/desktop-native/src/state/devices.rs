//! Devices: this device and the other members of its group as the Devices page shows them,
//! with this host's load. The group itself is `state/group.rs`.
use crate::i18n::{Language, tr, tr_with};
use crate::state::group::Group;
use crate::state::play_record;
use crate::state::titles::Game;
use serde_json::Value;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Local,
    Member,
}

/// What the icon shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceType {
    ThisHost,
    Phone,
    Tablet,
    Tv,
    Gamepad,
    Computer,
}

impl DeviceType {
    pub fn icon(self) -> &'static str {
        match self {
            Self::ThisHost => "monitor",
            Self::Phone => "smartphone",
            Self::Tablet => "tablet",
            Self::Tv => "tv",
            Self::Gamepad => "gamepad-2",
            Self::Computer => "laptop",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Online,
    Offline,
    /// This device, while its hosting is off: no other device can use it.
    HostingOff,
}

impl State {
    pub fn word(self, language: Language) -> String {
        crate::i18n::t(
            language,
            match self {
                Self::Online => "devices.online",
                Self::Offline => "devices.offline",
                Self::HostingOff => "devices.hostingOff",
            },
        )
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    pub key: String,
    pub kind: Kind,
    /// "local", or the member's device id.
    pub id: String,
    pub wake_profile: Option<String>,
    pub name: String,
    pub state: State,
    pub device_type: DeviceType,
    /// `#rrggbb`: what tells it from the other devices of its kind, on every device.
    pub color: Option<String>,
    /// The one detail line on the card.
    pub line: String,
    pub games: usize,
    pub playing: String,
    /// It hosts games: Browse games works.
    pub can_host: bool,
    /// It plays games from this host.
    pub can_play: bool,
    pub host_ids: Vec<String>,
    /// Its id for this host's per-device stream values, or "".
    pub client_id: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionId {
    Wake,
    Browse,
    Rename,
    Remove,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DeviceAction {
    pub id: ActionId,
    pub label: &'static str,
    pub danger: bool,
}

/// The kind the group records for a device; a computer when it is not one of the others.
pub fn device_type(kind: &str) -> DeviceType {
    match kind {
        "phone" => DeviceType::Phone,
        "tablet" => DeviceType::Tablet,
        "tv" => DeviceType::Tv,
        "gamepad" => DeviceType::Gamepad,
        _ => DeviceType::Computer,
    }
}

/// A phone, tablet or TV keeps its stream values itself.
pub fn owns_stream_settings(kind: DeviceType) -> bool {
    !matches!(kind, DeviceType::Computer | DeviceType::Gamepad)
}

/// `ago` in milliseconds; `inline` reads "just now" and "yesterday" after a word.
pub fn ago_ms(language: Language, at: f64, now: f64, inline: bool) -> String {
    let text = play_record::ago(language, at / 1000.0, now / 1000.0);
    let mut chars = text.chars();
    match (chars.next(), chars.next()) {
        (Some(first), Some(second)) if inline && first.is_uppercase() && second.is_lowercase() => {
            first
                .to_lowercase()
                .chain(text[first.len_utf8()..].chars())
                .collect()
        }
        _ => text,
    }
}

fn games_words(n: usize) -> String {
    match n {
        0 => tr("No games").into(),
        n => crate::i18n::count(n, "1 game", "{n} games"),
    }
}

/// What `device_list` reads.
#[derive(Clone, Debug)]
pub struct ListInput<'a> {
    pub local_available: bool,
    pub local_name: &'a str,
    pub group: &'a Group,
    pub game_counts: HashMap<String, usize>,
    /// The title of the session running on this host, if any.
    pub session: &'a str,
}

/// This device, then the other members of its group.
pub fn device_list(input: &ListInput) -> Vec<Device> {
    let games_of = |id: &str| input.game_counts.get(id).copied().unwrap_or(0);
    let name = [input.group.me.name.as_str(), input.local_name]
        .into_iter()
        .find(|n| !n.is_empty())
        .unwrap_or(tr("This device"));
    let mut local = Device {
        key: "local".into(),
        kind: Kind::Local,
        id: "local".into(),
        wake_profile: None,
        name: name.to_owned(),
        state: match (input.local_available, input.group.offline) {
            (true, false) => State::Online,
            (true, true) => State::HostingOff,
            (false, _) => State::Offline,
        },
        device_type: DeviceType::ThisHost,
        color: input.group.own_color(),
        line: games_words(games_of("local")),
        games: games_of("local"),
        playing: String::new(),
        can_host: true,
        can_play: false,
        host_ids: Vec::new(),
        client_id: String::new(),
    };
    if input.local_available {
        local.playing = input.session.to_owned();
    }
    let mut list = vec![local];
    for member in input.group.others() {
        let device_type = device_type(&member.kind);
        let host = device_type == DeviceType::Computer;
        let games = if host { games_of(&member.id) } else { 0 };
        let line = match (member.online, host) {
            (true, true) => games_words(games),
            (true, false) => tr("Connected").into(),
            (false, _) => tr("Not connected").into(),
        };
        list.push(Device {
            key: format!("member:{}", member.id),
            kind: Kind::Member,
            id: member.id.clone(),
            wake_profile: host.then(|| member.id.clone()),
            name: member.name.clone(),
            state: if member.online {
                State::Online
            } else {
                State::Offline
            },
            device_type,
            color: member.color.clone(),
            line,
            games,
            playing: String::new(),
            can_host: host,
            can_play: true,
            host_ids: if host {
                vec![member.id.clone()]
            } else {
                Vec::new()
            },
            client_id: member.id.clone(),
        });
    }
    list
}

/// The Devices screen: this device, then the members, online ones first.
pub fn device_sections(list: &[Device]) -> (Option<Device>, Vec<Device>) {
    let local = list.iter().find(|d| d.kind == Kind::Local).cloned();
    let mut members: Vec<Device> = list
        .iter()
        .filter(|d| d.kind != Kind::Local)
        .cloned()
        .collect();
    // A stable sort keeps the group's order among equals.
    members.sort_by_key(|d| d.state == State::Offline);
    (local, members)
}

fn number(value: &Value) -> Option<f64> {
    value.as_f64().filter(|v| v.is_finite())
}

fn clamp(n: f64) -> f64 {
    n.clamp(0.0, 100.0)
}

fn gb(mb: f64) -> String {
    format!("{:.1}", mb / 1024.0)
}

/// A temperature this high reads hot.
const HOT: f64 = 85.0;

/// One tile on this host's info page.
#[derive(Clone, Debug, PartialEq)]
pub struct MetricTile {
    pub id: &'static str,
    pub label: &'static str,
    pub value: String,
    pub unit: &'static str,
    pub caption: String,
    pub percent: f64,
    pub temperature: String,
    pub hot: bool,
}

/// Tiles for the info page of this host: load with temperature, and memory used of total.
pub fn host_metric_tiles(metrics: &Value) -> Vec<MetricTile> {
    let load = |id, label, part: &Value| {
        let usage = number(&part["usage_pct"])?;
        let temp = number(&part["temp_c"]);
        Some(MetricTile {
            id,
            label,
            value: format!("{}", usage.round()),
            unit: "%",
            caption: "load".into(),
            percent: clamp(usage),
            temperature: temp
                .map(|t| format!("{} °C", t.round()))
                .unwrap_or_default(),
            hot: temp.is_some_and(|t| t >= HOT),
        })
    };
    let memory = |id, label, used: &Value, total: &Value| {
        let used = number(used)?;
        let total = number(total).filter(|t| *t != 0.0)?;
        Some(MetricTile {
            id,
            label,
            value: gb(used),
            unit: "GB",
            caption: tr_with("of {all} GB", &[("all", &gb(total))]),
            percent: clamp(used / total * 100.0),
            temperature: String::new(),
            hot: false,
        })
    };
    let (cpu, gpu, ram) = (&metrics["cpu"], &metrics["gpu"], &metrics["ram"]);
    [
        load("cpu", tr("Processor"), cpu),
        load("gpu", tr("Graphics"), gpu),
        memory("ram", tr("Memory"), &ram["used_mb"], &ram["total_mb"]),
        memory(
            "vram",
            tr("Video memory"),
            &gpu["vram_used_mb"],
            &gpu["vram_total_mb"],
        ),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// Processor and graphics names, as caption rows under the tiles.
pub fn hardware_names(metrics: &Value) -> Vec<(&'static str, String)> {
    [(tr("Processor"), "cpu"), (tr("Graphics"), "gpu")]
        .into_iter()
        .filter_map(|(label, part)| {
            let name = metrics[part]["name"].as_str().filter(|n| !n.is_empty())?;
            Some((label, name.to_owned()))
        })
        .collect()
}

/// The Details group of a member's page; one that is offline says so once, at its name.
pub fn member_details(device: &Device) -> Vec<(&'static str, String)> {
    if device.state == State::Offline {
        return Vec::new();
    }
    let mut rows = vec![(tr("Connection"), tr("Connected").to_owned())];
    if device.can_host {
        rows.push((tr("Games"), device.games.to_string()));
    }
    rows
}

/// What Y offers on a device card or its page. A member's page never offers Rename.
pub fn device_actions(device: &Device) -> Vec<DeviceAction> {
    let action = |id, label| DeviceAction {
        id,
        label,
        danger: false,
    };
    if device.kind == Kind::Local {
        return vec![
            action(ActionId::Browse, tr("Browse games")),
            action(ActionId::Rename, tr("Rename")),
        ];
    }
    let mut actions = Vec::new();
    if device.state == State::Offline && device.wake_profile.is_some() {
        actions.push(action(ActionId::Wake, tr("Wake")));
    }
    if device.can_host {
        actions.push(action(ActionId::Browse, tr("Browse games")));
    }
    actions.push(DeviceAction {
        id: ActionId::Remove,
        label: tr("Remove from group"),
        danger: true,
    });
    actions
}

/// Games per host for the device cards. Demos and test versions count only while the
/// Library's Demos and test versions switch is on.
pub fn host_game_counts(games: &[Game], show_extras: bool) -> HashMap<String, usize> {
    let mut counts = HashMap::new();
    for game in games.iter().filter(|g| show_extras || !g.demo_or_test()) {
        *counts.entry(game.host_id.clone()).or_insert(0) += 1;
    }
    counts
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::group::from_status;
    use serde_json::json;

    fn metrics() -> Value {
        json!({
            "cpu": {"name": "13th Gen Intel(R) Core(TM) i7-13700", "temp_c": 44, "usage_pct": 2.8},
            "gpu": {"name": "NVIDIA GeForce RTX 3090", "temp_c": 86, "usage_pct": 61.4,
                    "vram_total_mb": 24576, "vram_used_mb": 465},
            "ram": {"total_mb": 31840, "used_mb": 14328},
        })
    }

    fn group() -> Group {
        from_status(&json!({
            "me": {"id": "me", "name": "GamingPc"},
            "group": {"id": "g", "name": "Home", "members": [
                {"id": "me", "name": "GamingPc", "kind": "computer", "online": true, "this": true},
                {"id": "ph", "name": "Pixel", "kind": "phone", "online": true},
                {"id": "den", "name": "Den", "kind": "computer", "online": false},
                {"id": "up", "name": "studybook", "kind": "computer", "online": true},
            ]},
        }))
        .unwrap()
    }

    fn list() -> Vec<Device> {
        let group = group();
        device_list(&ListInput {
            local_available: true,
            local_name: "",
            group: &group,
            game_counts: HashMap::from([("local".into(), 3), ("up".into(), 12)]),
            session: "Portal 2",
        })
    }

    #[test]
    fn this_device_then_every_other_member_with_one_line() {
        let rows: Vec<_> = list()
            .into_iter()
            .map(|d| (d.key, d.name, d.state, d.device_type, d.line))
            .collect();
        use DeviceType::*;
        assert_eq!(
            rows,
            [
                (
                    "local".into(),
                    "GamingPc".into(),
                    State::Online,
                    ThisHost,
                    "3 games".into()
                ),
                (
                    "member:ph".into(),
                    "Pixel".into(),
                    State::Online,
                    Phone,
                    "Connected".into()
                ),
                (
                    "member:den".into(),
                    "Den".into(),
                    State::Offline,
                    Computer,
                    "Not connected".into()
                ),
                (
                    "member:up".into(),
                    "studybook".into(),
                    State::Online,
                    Computer,
                    "12 games".into()
                ),
            ]
        );
        let all = list();
        assert_eq!(all[0].playing, "Portal 2");
        assert_eq!(
            (all[3].host_ids.as_slice(), all[3].client_id.as_str()),
            (&["up".to_owned()][..], "up")
        );
        assert!(!all[1].can_host && all[1].wake_profile.is_none());
    }

    #[test]
    fn with_hosting_off_this_device_says_so() {
        let mut group = group();
        group.offline = true;
        let input = |local_available| ListInput {
            local_available,
            local_name: "",
            group: &group,
            game_counts: HashMap::new(),
            session: "",
        };
        assert_eq!(device_list(&input(true))[0].state, State::HostingOff);
        assert_eq!(device_list(&input(false))[0].state, State::Offline);
    }

    #[test]
    fn members_online_first() {
        let (local, members) = device_sections(&list());
        assert_eq!(local.map(|d| d.key).as_deref(), Some("local"));
        let keys: Vec<_> = members.into_iter().map(|d| d.key).collect();
        assert_eq!(keys, ["member:ph", "member:up", "member:den"]);
    }

    #[test]
    fn a_member_offers_wake_browse_and_remove_never_rename() {
        let all = list();
        let ids = |d: &Device| {
            device_actions(d)
                .into_iter()
                .map(|a| a.id)
                .collect::<Vec<_>>()
        };
        use ActionId::*;
        assert_eq!(ids(&all[0]), [Browse, Rename]);
        assert_eq!(ids(&all[1]), [Remove]);
        assert_eq!(ids(&all[2]), [Wake, Browse, Remove]);
        assert_eq!(ids(&all[3]), [Browse, Remove]);
        assert!(device_actions(&all[3]).last().unwrap().danger);
        assert_eq!(
            member_details(&all[3]),
            [("Connection", "Connected".into()), ("Games", "12".into())]
        );
        assert!(member_details(&all[2]).is_empty(), "offline");
    }

    #[test]
    fn draws_tiles_and_hardware_names() {
        let tiles: Vec<_> = host_metric_tiles(&metrics())
            .into_iter()
            .map(|t| (t.label, t.value, t.temperature, t.hot))
            .collect();
        assert_eq!(
            tiles,
            [
                ("Processor", "3".into(), "44 °C".into(), false),
                ("Graphics", "61".into(), "86 °C".into(), true),
                ("Memory", "14.0".into(), String::new(), false),
                ("Video memory", "0.5".into(), String::new(), false),
            ]
        );
        assert_eq!(hardware_names(&metrics()).len(), 2);
        assert!(hardware_names(&json!({"cpu": {"name": ""}})).is_empty());
    }
}
