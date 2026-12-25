use super::*;
use crate::i18n::{self, later, tr, tr_with};
use iced::widget::column;
const PLAYER: &str = "devinfo:player:";
#[derive(Debug, Default)]
pub(super) struct Players {
    pub(super) status: Value,
    pub(super) rosters: HashMap<String, Value>,
    pub(super) revision: u64,
    pub(super) invitation: Option<String>,
    pub(super) error: HashMap<String, String>,
    picked: Option<(String, Vec<u64>, usize)>,
    busy: bool,
    armed: bool,
    arm_revision: u64,
    arm_task: Option<iced::task::Handle>,
    drag: Option<String>,
    dragged: bool,
    pub(super) sort: super::sort::Sort,
}
#[derive(Clone, Debug)]
pub enum Event {
    Reply(u64, String, &'static str, Value, Value),
}
pub(crate) fn invitation_reply(app: &mut App, result: Result<Value, Value>) -> Task<Message> {
    let p = &mut app.devices.controllers.players;
    let host = p.invitation.take();
    let r = result.unwrap_or_else(|_| json!({"ok":false}));
    if r["ok"] == false {
        let message = failure(
            app.language,
            r["error"].as_str().unwrap_or_default(),
            host.as_ref()
                .and_then(|id| p.rosters.get(id))
                .map_or(4, seats),
        );
        if let Some(host) = host {
            p.error.insert(host, message.clone());
        }
        app.devices.invitation_banner = app.banners.add(
            &message,
            crate::state::banners::Severity::Warning,
            None,
            app.now(),
            app.playing,
        );
    }
    poll(app)
}
fn seats(r: &Value) -> usize {
    r["slots"].as_u64().filter(|n| *n > 0).unwrap_or(4).min(16) as usize
}
fn failure(language: Language, code: &str, count: usize) -> String {
    let key = match code {
        "full" => {
            let count = count.to_string();
            return i18n::t_with(language, "players.full", &[("count", &count)]);
        }
        "stale_session" | "no_game" | "not_owner" => "players.ended",
        "busy" => "players.elsewhere",
        "timeout" | "host_lost" | "hosting_off" => "players.hostOffline",
        "stale_roster" | "absent_player" => "players.changed",
        "swap_failed" => "players.swapFailed",
        "leave_failed" => "players.leaveFailed",
        _ => "players.joinFailed",
    };
    i18n::t(language, key)
}
fn player_name(player: &Value) -> String {
    let family = match player["family"].as_str().unwrap_or_default() {
        "dualsense" => "DualSense",
        "dualsense_edge" => "DualSense Edge",
        "dualshock4" => "DualShock 4",
        "switch_pro" => "Switch Pro",
        "xbox" => "Xbox",
        "xbox_360" => "Xbox 360",
        _ => tr("Controller"),
    };
    let device = if player["yours"] == true {
        tr("This device")
    } else {
        player["device"].as_str().unwrap_or_default()
    };
    if device.is_empty() {
        family.into()
    } else {
        format!("{family} · {device}")
    }
}
fn swap_payload(host: &str, r: &Value, pair: [u64; 2]) -> Value {
    json!({"hostId":host,"sessionId":r["instance"],"players":pair,"roster":r["roster"].as_u64().unwrap_or_default()})
}
fn swaps(order: &[u64]) -> Vec<[u64; 2]> {
    let mut seats = order.to_vec();
    seats.sort_unstable();
    let mut current = seats.clone();
    let mut result = vec![];
    for (i, target) in order.iter().enumerate() {
        if current[i] == *target {
            continue;
        }
        if let Some(j) = current.iter().position(|n| n == target) {
            result.push([seats[i], seats[j]]);
            current.swap(i, j)
        }
    }
    result
}
fn ids(r: &Value) -> Vec<u64> {
    r["players"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| p["player"].as_u64())
        .collect()
}
impl Players {
    pub(super) fn close_panel(&mut self) {
        self.drag = None;
        self.sort.end();
        self.picked = None;
        if let Some(task) = self.arm_task.take() {
            task.abort();
            self.armed = false;
            self.busy = false;
            self.arm_revision += 1;
            self.revision += 1;
        }
    }
    pub(super) fn roster(&mut self, host: String, r: Value) {
        if let Some((h, _, _)) = &self.picked
            && h == &host
            && self
                .rosters
                .get(h)
                .is_none_or(|old| old["roster"] != r["roster"] || ids(old) != ids(&r))
        {
            self.sort.end();
            self.drag = None;
            self.picked = None;
        }
        if r["state"] == "running" && r["instance"].is_string() {
            self.rosters.insert(host, r);
        } else {
            self.rosters.remove(&host);
        }
    }
    pub(super) fn joined(&self) -> Option<&str> {
        if self.status["state"] == "joined" || self.status["state"] == "joining" {
            self.status["host"].as_str()
        } else {
            None
        }
    }
    fn action(&self, h: &str, r: &Value) -> Option<&'static str> {
        if self.joined() == Some(h) {
            return Some(tr("Leave"));
        }
        if ids(r).len() >= seats(r)
            || if h == "local" {
                r["local"] == true
            } else {
                r["screen_yours"] == true
            }
        {
            return None;
        }
        Some(if self.armed && h == "local" {
            tr("Press a button on the controller")
        } else {
            tr("Join with controller")
        })
    }
}
fn host(d: &Device) -> Option<&str> {
    if d.kind == Kind::Local {
        Some("local")
    } else {
        d.host_ids.first().map(String::as_str)
    }
}
/// The panel's controls with their boxes, from `y` down, where the page goes on after it.
pub(in super::super) fn place(
    app: &App,
    d: &Device,
    left: f32,
    width: f32,
    y: &mut f32,
    out: &mut Vec<(String, Rect, &'static str)>,
) {
    let p = &app.devices.controllers.players;
    let Some((h, r)) = host(d).and_then(|h| Some((h, p.rosters.get(h)?))) else {
        return;
    };
    let row = tokens::ROW_HEIGHT + tokens::SPACE_4;
    *y += tokens::SPACE_8;
    let players = r["players"].as_array().map_or(&[][..], Vec::as_slice);
    if !players.is_empty() {
        *y += tokens::SPACE_6;
    }
    for player in players {
        let id = &player["player"];
        let mut wide = width;
        let mut leave = None;
        if frees(h, r, player) {
            let button = ui::button::width(tr("Leave"), true, Look::Secondary);
            wide -= button + tokens::SPACE_2;
            let top = *y + (tokens::ROW_HEIGHT - tokens::BUTTON_HEIGHT) / 2.;
            let rect = Rect::new(left + width - button, top, button, tokens::BUTTON_HEIGHT);
            leave = Some((format!("devinfo:free:{id}"), rect, "players"));
        }
        let rect = Rect::new(left, *y, wide, tokens::ROW_HEIGHT);
        out.push((format!("{PLAYER}{id}"), rect, "players"));
        out.extend(leave);
        *y += row;
    }
    if !players.is_empty() {
        *y -= tokens::SPACE_4;
    }
    if p.error.contains_key(h) {
        *y += tokens::SPACE_6 + ui::empty::ERROR_HEIGHT;
    }
    if let Some(label) = p.action(h, r) {
        *y += tokens::SPACE_5;
        let look = if p.joined() == Some(h) {
            Look::Secondary
        } else {
            Look::Primary
        };
        let wide = ui::button::width(label, true, look);
        let rect = Rect::new(left, *y, wide, tokens::BUTTON_HEIGHT);
        out.push((JOIN.into(), rect, "session-actions"));
        *y += tokens::BUTTON_HEIGHT;
    } else if players.len() >= seats(r) {
        *y += tokens::SPACE_6 + TEXT_LINE;
    }
    *y += tokens::SPACE_6;
}
/// This device has a seat in the game on `d`: the button that joins it leaves it now.
pub(in super::super) fn seated(app: &App, d: &Device) -> bool {
    host(d).is_some_and(|h| app.devices.controllers.players.joined() == Some(h))
}
/// Whether this device's own seat can be given up beside its row.
fn frees(h: &str, r: &Value, player: &Value) -> bool {
    h == "local" && r["local"] != true && player["host"] == true
}
pub(super) fn restore(app: &mut App) -> Task<Message> {
    if !on_page(app) || !app.route.modal.is_empty() {
        return Task::none();
    }
    let Some(key) = app.focus.focused.as_deref() else {
        return Task::none();
    };
    if key == JOIN || key.starts_with(PLAYER) || key.starts_with("devinfo:free:") {
        let Some(d) = opened(app, &list(app)) else {
            return Task::none();
        };
        let mut keys = vec![];
        place(app, &d, 0., 0., &mut 0., &mut keys);
        if !keys.iter().any(|(k, ..)| k == key) {
            match keys.into_iter().next() {
                Some((first, ..)) => app.focus.focus(first),
                None => initial_focus(app),
            }
        }
    }
    Task::none()
}
pub(in super::super) fn joined(app: &App, p: Palette) -> Option<Element<'_, Message>> {
    let j = &app.devices.controllers.players;
    let h = j.joined()?;
    let roster = j.rosters.get(h);
    let host = roster
        .and_then(|r| r["host"].as_str())
        .or_else(|| {
            app.library
                .profiles
                .iter()
                .find(|(id, _)| id == h)
                .map(|x| x.1.as_str())
        })
        .unwrap_or(tr("this host"));
    let game = roster.and_then(|r| r["game"].as_str());
    let game = game.unwrap_or(tr("a game"));
    let words = if j.status["state"] == "joining" {
        later("Joining {game} on {host}")
    } else {
        later("Controller connected to {game} on {host}")
    };
    let words = tr_with(words, &[("game", &game), ("host", &host)]);
    let key = "devices:unjoin";
    Some(
        container(
            row![
                ui::icon("gamepad-2", tokens::TYPE_20, p.info),
                container(ui::line::Line {
                    font: tokens::face(650),
                    ink: Some(p.info),
                    ..ui::line::Line::around(game, &words)
                })
                .width(Length::Fill),
                hot(
                    ui::button::plain(
                        tr("Leave").into(),
                        Some("unplug"),
                        false,
                        lit(app, key),
                        p,
                        press(key)
                    ),
                    key
                )
            ]
            .spacing(tokens::SPACE_3)
            .align_y(iced::Alignment::Center),
        )
        .padding([
            tokens::SPACE_3 + tokens::LINE,
            tokens::SPACE_4 + tokens::LINE,
        ])
        .style(move |_| container::Style {
            background: Some(p.accent_soft.into()),
            border: Border {
                radius: tokens::RADIUS_CARD.into(),
                width: tokens::LINE,
                color: p.accent.scale_alpha(0.3),
            },
            ..Default::default()
        })
        .into(),
    )
}
pub(in super::super) fn panel<'a>(
    app: &'a App,
    d: &Device,
    p: Palette,
) -> Option<Element<'a, Message>> {
    let j = &app.devices.controllers.players;
    let h = host(d)?;
    let r = j.rosters.get(h)?;
    let seats_now = ids(r);
    let order = j
        .picked
        .as_ref()
        .filter(|v| v.0 == h)
        .map(|v| &v.1)
        .unwrap_or(&seats_now);
    let mut panel = column![ui::page::section_header(
        tr("Players").into(),
        (!order.is_empty()).then_some(order.len()),
        None,
        p
    )]
    .spacing(0);
    let mut rows = column![].spacing(tokens::SPACE_4);
    let mut overlay = None;
    for (i, id) in order.iter().enumerate() {
        let player = r["players"]
            .as_array()?
            .iter()
            .find(|v| v["player"] == *id)?;
        let key = format!("{PLAYER}{id}");
        let mut line = row![hot(
            Row {
                tag: j
                    .picked
                    .as_ref()
                    .filter(|v| v.2 == i && j.drag.is_none())
                    .map(|_| ui::row::tag(tr("Moving"), p)),
                ..Row::new(
                    tr_with("Player {n}", &[("n", &seats_now[i])]),
                    End::value(player_name(player)),
                    app.focus.focused.as_ref() == Some(&key)
                        && (j.drag.is_some() || !j.sort.moving())
                )
            }
            .view(p, (order.len() > 1).then(|| press(&key))),
            &key
        )]
        .align_y(iced::Alignment::Center);
        if frees(h, r, player) && j.picked.is_none() {
            let k = format!("devinfo:free:{id}");
            line = line.spacing(tokens::SPACE_2).push(hot(
                ui::button::plain(
                    tr("Leave").into(),
                    Some("unplug"),
                    false,
                    lit(app, &k),
                    p,
                    press(&k),
                ),
                &k,
            ));
        }
        let original = seats_now.iter().position(|seat| seat == id).unwrap_or(i);
        let offset = j
            .sort
            .translation(*id, original, i, j.drag.as_ref() == Some(&key));
        let step = tokens::ROW_HEIGHT + tokens::SPACE_4;
        let offset = offset.clamp(-(i as f32) * step, (order.len() - i - 1) as f32 * step);
        // Keep hit boxes in seat order. The dragged row paints last,
        // including after it crosses a row with a higher seat number.
        if j.dragged && j.drag.as_ref() == Some(&key) {
            overlay = Some(ui::motion::baseline(line, i as f32 * step + offset));
            rows = rows.push(
                mouse_area(Space::new().width(Length::Fill).height(tokens::ROW_HEIGHT))
                    .on_enter(msg(super::Event::Over(i))),
            );
        } else {
            rows = rows.push(
                mouse_area(ui::motion::baseline(line, offset)).on_enter(msg(super::Event::Over(i))),
            );
        }
    }
    if !order.is_empty() {
        panel = panel
            .push(Space::new().height(tokens::SPACE_6))
            .push(iced::widget::stack![rows].extend(overlay));
    }
    if let Some(error) = j.error.get(h) {
        panel = panel
            .push(Space::new().height(tokens::SPACE_6))
            .push(ui::empty::error_line(error.clone(), None))
    }
    if let Some(label) = j.action(h, r) {
        let leaves = j.joined() == Some(h);
        panel = panel.push(Space::new().height(tokens::SPACE_5));
        // Leave takes the place of Join under one key: a press for one is not for the other.
        let action = hot(
            ui::button::plain(
                label.into(),
                Some(if leaves { "unplug" } else { "gamepad-2" }),
                !leaves,
                lit(app, JOIN),
                p,
                press(JOIN),
            ),
            JOIN,
        );
        panel = panel.push(ui::motion::entry(label, action));
    } else if order.len() >= seats(r) {
        panel = panel
            .push(Space::new().height(tokens::SPACE_6))
            .push(line(failure(app.language, "full", seats(r)), p.muted))
    }
    Some(panel.into())
}
pub(super) fn navigate(app: &mut App, action: &str) -> Option<Task<Message>> {
    if action == "back" && app.devices.controllers.players.picked.is_some() {
        let key = app.focus.focused.clone()?;
        return confirm(app, &key);
    }
    let p = &mut app.devices.controllers.players;
    let (_, order, i) = p.picked.as_mut()?;
    let next = match action {
        "up" => i.saturating_sub(1),
        "down" => (*i + 1).min(order.len() - 1),
        "confirm" => return None,
        _ => return Some(Task::none()),
    };
    order.swap(*i, next);
    *i = next;
    Some(Task::none())
}
pub(super) fn confirm(app: &mut App, key: &str) -> Option<Task<Message>> {
    let d = opened(app, &list(app));
    let p = &mut app.devices.controllers.players;
    let h = if key == "devices:unjoin" {
        p.joined()?
    } else {
        host(d.as_ref()?)?
    }
    .to_owned();
    let r = p.rosters.get(&h).cloned().unwrap_or_default();
    let mut changes = vec![];
    let (op, body) = if key == "devices:unjoin" || key == JOIN && p.joined() == Some(h.as_str()) {
        ("controllers.leave", json!({}))
    } else if key == JOIN && p.action(&h, &r).is_some() && !p.busy && !p.armed {
        if h == "local" {
            p.armed = true;
            ("controllers.join_host", json!({"sessionId":r["instance"]}))
        } else {
            (
                "controllers.join",
                json!({"hostId":h,"instance":r["instance"]}),
            )
        }
    } else if let Some(id) = key.strip_prefix("devinfo:free:") {
        (
            "controllers.leave_host",
            json!({"sessionId":r["instance"],"player":id.parse::<u64>().ok()?}),
        )
    } else {
        let id = key.strip_prefix(PLAYER)?;
        if p.busy {
            return Some(Task::none());
        }
        if let Some((_, order, pos)) = p.picked.take() {
            app.focus.focus(format!("{PLAYER}{}", ids(&r).get(pos)?));
            changes = swaps(&order);
            if changes.is_empty() {
                return Some(Task::none());
            }
            ("controllers.swap", Value::Null)
        } else {
            let players = ids(&r);
            let index = players.iter().position(|v| v.to_string() == id)?;
            if players.len() > 1 {
                p.picked = Some((h, players, index))
            }
            return Some(Task::none());
        }
    };
    p.busy = op != "controllers.join_host";
    p.error.remove(&h);
    p.revision += 1;
    let revision = p.revision;
    if op == "controllers.join_host" {
        p.arm_revision = revision;
    }
    app.devices.controllers.generation += 1;
    let (task, handle) = Task::perform(
        async move {
            let roster = || async {
                bridge::call("feature", feature(&h, ROSTER))
                    .await
                    .unwrap_or_default()
            };
            let mut current = r;
            let mut result = if op == "controllers.swap" {
                json!({"ok":true})
            } else {
                bridge::call(op, body)
                    .await
                    .unwrap_or_else(|_| json!({"ok":false}))
            };
            for pair in changes {
                let payload = swap_payload(&h, &current, pair);
                result = bridge::call(op, payload)
                    .await
                    .unwrap_or_else(|_| json!({"ok":false,"error":"swap_failed"}));
                let next = roster().await;
                if result["ok"] == false || next["instance"] != current["instance"] {
                    current = next;
                    break;
                }
                current = next;
            }
            if op == "controllers.join_host" && result["ok"] != false {
                let count = |r: &Value| {
                    r["players"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter(|p| p["host"] == true)
                        .count()
                };
                let before = count(&current);
                let instance = current["instance"].clone();
                let mut left = result["window_ms"].as_u64().unwrap_or(20000);
                while left > 0 && current["instance"] == instance && count(&current) <= before {
                    let wait = left.min(1000);
                    tokio::time::sleep(Duration::from_millis(wait)).await;
                    left -= wait;
                    current = roster().await;
                }
            }
            if matches!(op, "controllers.join" | "controllers.leave") && result["ok"] != false {
                for _ in 0..100 {
                    result = bridge::call("controllers.status", json!({}))
                        .await
                        .unwrap_or_default();
                    if result["state"] != "joining" {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(250)).await;
                }
            }
            if op != "controllers.swap" {
                current = roster().await;
            }
            Event::Reply(revision, h, op, result, current)
        },
        |event| msg(super::Event::Player(event)),
    )
    .abortable();
    if op == "controllers.join_host" {
        p.arm_task = Some(handle)
    }
    Some(task)
}
pub(super) fn update(app: &mut App, Event::Reply(id, h, op, r, roster): Event) -> Task<Message> {
    let p = &mut app.devices.controllers.players;
    // Leave is independent of the host's admission window. A late
    // admission reply can disarm it, but must never restore a freed seat.
    if op == "controllers.join_host" && p.arm_revision == id {
        p.armed = false;
        p.arm_task = None;
    }
    if id != p.revision {
        return Task::none();
    }
    p.busy = false;
    if r["ok"] == false || op == "controllers.join" && r["state"] != "joined" {
        p.error.insert(
            h.clone(),
            failure(
                app.language,
                r["error"]
                    .as_str()
                    .or(r["failure"].as_str())
                    .unwrap_or_default(),
                seats(&roster),
            ),
        );
    }
    if matches!(op, "controllers.join" | "controllers.leave") && r["state"].is_string() {
        p.status = r;
    }
    p.roster(h, roster);
    if op == "controllers.leave" && app.focus.focused.as_deref() == Some("devices:unjoin") {
        settle(app);
    }
    restore(app)
}

pub(super) fn event(
    e: iced::Event,
    status: iced::event::Status,
    _: iced::window::Id,
) -> Option<Message> {
    use iced::{keyboard, mouse};
    use keyboard::key::Named;
    match e {
        iced::Event::Keyboard(keyboard::Event::KeyPressed {
            key: keyboard::Key::Named(key),
            modifiers,
            ..
        }) if modifiers.alt() && status == iced::event::Status::Ignored => match key {
            Named::ArrowUp => Some(msg(super::Event::Move("up"))),
            Named::ArrowDown => Some(msg(super::Event::Move("down"))),
            _ => None,
        },
        iced::Event::Mouse(mouse::Event::CursorMoved { position }) => {
            Some(msg(super::Event::Cursor(position.y)))
        }
        iced::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
            Some(msg(super::Event::Pointer(true)))
        }
        iced::Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
            Some(msg(super::Event::Pointer(false)))
        }
        _ => None,
    }
}
pub(super) fn alt(app: &mut App, action: &str) -> Task<Message> {
    let Some(key) = app.focus.focused.clone().filter(|k| k.starts_with(PLAYER)) else {
        return Task::none();
    };
    let already = app.devices.controllers.players.picked.is_some();
    if !already {
        let _ = confirm(app, &key);
    }
    let _ = navigate(app, action);
    if already {
        return Task::none();
    }
    confirm(app, &key).unwrap_or_else(Task::none)
}
pub(super) fn pointer(app: &mut App, pressed: bool) -> Task<Message> {
    let now = app.now();
    let p = &mut app.devices.controllers.players;
    if !pressed {
        p.sort.end()
    }
    if pressed {
        p.sort.begin();
        p.dragged = false;
        p.drag = app
            .input
            .hovered
            .clone()
            .filter(|k| k.starts_with(PLAYER) && p.picked.is_none() && !p.busy);
        if let Some(k) = &p.drag {
            app.focus.focus(k.clone());
        }
    } else if let Some(key) = p.drag.take()
        && p.dragged
        && let Some((_, order, _)) = &p.picked
        && app.focus.focused.as_ref() == Some(&key)
    {
        p.sort.settle(order, now);
        return confirm(app, &key).unwrap_or_else(Task::none);
    }
    Task::none()
}
pub(super) fn over(app: &mut App, i: usize) {
    let Some(key) = app.devices.controllers.players.drag.clone() else {
        return;
    };
    if app.devices.controllers.players.picked.is_none() {
        let Some(d) = opened(app, &list(app)) else {
            return;
        };
        let Some(h) = host(&d) else { return };
        let Some(r) = app.devices.controllers.players.rosters.get(h) else {
            return;
        };
        let seats = ids(r);
        if seats.get(i).is_none_or(|n| format!("{PLAYER}{n}") == key) {
            return;
        }
        app.focus.focus(key.clone());
        let _ = confirm(app, &key);
    }
    let now = app.now();
    let players = &mut app.devices.controllers.players;
    if let Some((_, order, pos)) = &mut players.picked
        && i < order.len()
        && *pos != i
    {
        // The sortable uses its own transition, independent of the
        // application's CSS reduced-motion class.
        players.sort.change(order, *pos, i, now);
        let item = order.remove(*pos);
        order.insert(i, item);
        *pos = i;
        app.devices.controllers.players.dragged = true;
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn controller_and_pointer_move_the_same_row() {
        for mode in ["alt", "drag", "pad"] {
            let mut app = App::default();
            let _ = app.update(Message::Open(Section::Devices));
            let r = json!({"state":"running","instance":"game","roster":9,"players":[{"player":1},{"player":2}]});
            app.devices
                .controllers
                .players
                .roster("local".into(), r.clone());
            let _ = app.update(super::super::super::press("device:local"));
            let first = "devinfo:player:1";
            app.focus.focus(first);
            let task = match mode {
                "alt" => alt(&mut app, "down"),
                "drag" => {
                    app.input.hovered = Some(first.into());
                    let _ = pointer(&mut app, true);
                    over(&mut app, 1);
                    pointer(&mut app, false)
                }
                _ => {
                    let _ = confirm(&mut app, first);
                    let _ = navigate(&mut app, "down");
                    navigate(&mut app, "back").unwrap()
                }
            };
            assert_eq!(task.units(), 1);
            assert_eq!(app.focus.focused.as_deref(), Some("devinfo:player:2"));
            assert!(app.devices.controllers.players.picked.is_none());
        }
    }
    #[test]
    fn replacing_a_roster_cancels_a_move() {
        let mut p = Players::default();
        let mut r = json!({"state":"running","instance":"game","roster":1,"players":[{"player":1},{"player":2}]});
        p.roster("local".into(), r.clone());
        p.picked = Some(("local".into(), vec![2, 1], 1));
        p.drag = Some("devinfo:player:1".into());
        p.sort.change(&[1, 2], 0, 1, Duration::ZERO);
        r["roster"] = json!(2);
        p.roster("local".into(), r);
        assert!(p.picked.is_none());
        assert!(p.drag.is_none() && !p.sort.moving());
    }
    #[test]
    fn closing_a_panel_stops_waiting_for_a_host_controller() {
        let mut app = App::default();
        let _ = app.update(Message::Open(Section::Devices));
        app.devices
            .controllers
            .players
            .roster("local".into(), json!({"state":"running","instance":"game"}));
        let _ = app.update(press("device:local"));
        let _ = confirm(&mut app, JOIN);
        assert!(app.devices.controllers.players.armed);
        let _ = app.update(press(BACK));
        assert!(!app.devices.controllers.players.armed);
    }
    #[test]
    fn leave_does_not_end_admission_or_allow_a_late_reply_to_restore_the_player() {
        let mut app = App::default();
        let p = &mut app.devices.controllers.players;
        p.armed = true;
        p.arm_revision = 1;
        p.revision = 2;
        let response = |id, op, players| {
            Event::Reply(
                id,
                "local".into(),
                op,
                json!({"ok":true}),
                json!({"state":"running","instance":"test","players":players}),
            )
        };
        let _ = update(&mut app, response(2, "controllers.leave_host", json!([])));
        assert!(app.devices.controllers.players.armed);
        let _ = update(
            &mut app,
            response(1, "controllers.join_host", json!([{"player":3}])),
        );
        let p = &app.devices.controllers.players;
        assert!(!p.armed);
        assert!(ids(&p.rosters["local"]).is_empty());
    }
    #[test]
    fn order_uses_occupied_seats_only() {
        assert_eq!(swaps(&[3, 4, 1]), [[1, 3], [3, 4]]);
        assert!(swaps(&[1, 3]).is_empty());
    }
    #[test]
    fn slot_limits_and_words() {
        for (n, want) in [(0, 4), (1, 1), (9, 9), (22, 16)] {
            assert_eq!(seats(&json!({"slots":n})), want)
        }
        assert_eq!(
            failure(Language::En, "full", 8),
            "8 controllers are already playing"
        );
        assert_eq!(failure(Language::En, "stale_session", 4), "The game ended");
        assert_eq!(
            player_name(&json!({"family":"xbox","yours":true,"device":"Den"})),
            "Xbox · This device"
        );
    }
}
