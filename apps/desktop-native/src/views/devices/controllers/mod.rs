//! List and live test ownership. Poll generations are separate from the open
//! reader so a refresh never closes or retargets a test.
use super::*;
use crate::i18n::{tr, tr_with};

use serde_json::json;
mod art;
mod glyphs;
pub(super) mod now;
mod players;
pub(super) mod screen;
mod sort;
mod test;
use players::Players;
pub(crate) use players::invitation_reply;
use players::joined;
pub(super) use players::{panel, place, seated};
use test::Live;

#[derive(Debug, Default)]
pub(super) struct Controllers {
    hosts: Vec<(String, String)>,
    pads: HashMap<String, Vec<Value>>,
    generation: u64,
    reader: u64,
    live: Option<Live>,
    players: Players,
    pub(super) screen: screen::Screen,
}
#[derive(Clone, Debug)]
pub enum Event {
    Pads(u64, String, Result<Value, Value>),
    Roster(u64, String, Result<Value, Value>),
    Status(u64, Value),
    Read,
    Move(&'static str),
    Pointer(bool),
    Cursor(f32),
    Animate,
    Over(usize),
    Sample(u64, Result<Value, Value>),
    Pulse(u64, u64, usize, usize),
    Sent,
    Player(players::Event),
    Screen(screen::Reply),
}
fn msg(e: Event) -> Message {
    Message::Devices(Msg::Controller(e))
}
fn feature(host: &str, path: &str) -> Value {
    json!({"hostId":host,"method":"GET","path":path})
}
const PADS: &str = "/mygs/v1/controllers";
const ROSTER: &str = "/mygs/v1/controller-session";
pub(super) fn poll(app: &mut App) -> Task<Message> {
    let all = list(app);
    let c = &mut app.devices.controllers;
    c.generation += 1;
    let generation = c.generation;
    c.hosts.clear();
    if app.library.local_available {
        c.hosts.push(("local".into(), tr("This device").into()));
    }
    for d in all {
        if d.state != State::Offline
            && let Some(id) = d.host_ids.first()
        {
            c.hosts.push((id.clone(), d.name))
        }
    }
    c.pads.retain(|k, _| c.hosts.iter().any(|(id, _)| id == k));
    c.players
        .rosters
        .retain(|k, _| c.hosts.iter().any(|(id, _)| id == k));
    let revision = c.players.revision;
    let mut tasks = vec![Task::perform(
        bridge::call("controllers.status", json!({})),
        move |r| msg(Event::Status(revision, r.unwrap_or_default())),
    )];
    tasks.push(screen::poll(&c.screen));
    for (host, _) in &c.hosts {
        let h = host.clone();
        tasks.push(Task::perform(
            bridge::call("feature", feature(host, PADS)),
            move |r| msg(Event::Pads(generation, h.clone(), r)),
        ));
        let h = host.clone();
        tasks.push(Task::perform(
            bridge::call("feature", feature(host, ROSTER)),
            move |r| msg(Event::Roster(generation, h.clone(), r)),
        ));
    }
    Task::batch(tasks)
}
pub(super) fn update(app: &mut App, e: Event) -> Task<Message> {
    let now = app.now();
    let c = &mut app.devices.controllers;
    match e {
        Event::Pads(id, host, Ok(r)) if id == c.generation => {
            c.pads
                .insert(host, r["pads"].as_array().cloned().unwrap_or_default());
            // The page opened before anybody had said which pads there are.
            if app.devices.waits
                && on_page(app)
                && app.devices.detail.is_none()
                && app.focus.focused.as_deref() == Some("device:local")
                && let Some(first) = first(app)
            {
                app.devices.waits = false;
                app.focus.focus(first);
            }
        }
        Event::Roster(id, host, r) if id == c.generation => {
            c.players.roster(host, r.unwrap_or_default());
            return players::restore(app);
        }
        Event::Status(id, r) if id == c.players.revision => c.players.status = r,
        Event::Move(action) => return players::alt(app, action),
        Event::Cursor(y) => c.players.sort.pointer(y),
        Event::Animate => c.players.sort.frame(now),
        Event::Pointer(pressed) => return players::pointer(app, pressed),
        Event::Over(i) => players::over(app, i),
        Event::Read => return c.read(),
        Event::Sample(id, r) if id == c.reader => {
            let Some(live) = c.live.as_mut() else {
                return Task::none();
            };
            if live.sample(r, now) {
                return close(app);
            }
        }
        Event::Pulse(id, seq, index, step) if id == c.reader => {
            if let Some(l) = &mut c.live
                && seq == l.seq
            {
                return l.pulse(id, index, step);
            }
        }
        Event::Screen(e) => return c.screen.update(e),
        Event::Player(e) => return players::update(app, e),
        _ => {}
    }
    Task::none()
}
pub(super) fn close(app: &mut App) -> Task<Message> {
    let visible = on_page(app);
    let c = &mut app.devices.controllers;
    let Some(l) = c.live.take() else {
        return Task::none();
    };
    app.route.device_detail = None;
    if visible {
        app.focus.focus(l.key.clone());
    }
    c.reader += 1;
    if l.effect != "off" {
        l.send(json!({"trigger":"off"}))
    } else {
        Task::none()
    }
}
pub(super) fn navigate(app: &mut App, action: &str) -> Option<Task<Message>> {
    if !on_page(app) || !app.route.modal.is_empty() {
        return None;
    }
    if let Some(live) = &app.devices.controllers.live {
        // The pad under test leaves by holding B. No other pad can, and it can't once it is gone.
        if app.input.mode == InputMode::Controller && (action != "back" || live.here()) {
            return Some(Task::none());
        }
        if action == "back" {
            return Some(close(app));
        }
    }
    players::navigate(app, action)
}
pub(super) fn confirm(app: &mut App, key: &str) -> Option<Task<Message>> {
    let c = &mut app.devices.controllers;
    if key == "devinfo:disconnect" {
        return Some(c.screen.disconnect());
    }
    if key.starts_with("pad:") {
        let pad = c.cards().into_iter().find(|v| v.key == key)?;
        c.reader += 1;
        c.live = Some(Live::new(pad));
        app.route.device_detail = Some(key.into());
        app.focus.focus(test::RESET);
        return Some(c.read());
    }
    if let Some(live) = &mut c.live {
        if key == BACK {
            return Some(close(app));
        }
        return Some(live.press(c.reader, key));
    }
    players::confirm(app, key)
}
struct Pad {
    key: String,
    host: String,
    location: String,
    data: Value,
}
impl Pad {
    fn model(&self) -> &'static Value {
        art::model(&self.data)
    }
    /// The kind of pad: a name, or the word for one that is not known.
    fn title(&self) -> &'static str {
        match self.model()["title"].as_str().unwrap() {
            "Controller" => tr("Controller"),
            name => name,
        }
    }
    fn connection(&self) -> &'static str {
        if self.data["connection"] == "usb" {
            "USB"
        } else {
            "Bluetooth"
        }
    }
    fn battery(&self) -> String {
        if self.data["charging"] == true {
            tr("Charging").into()
        } else {
            self.data["battery"]
                .as_u64()
                .map(|v| format!("{v}%"))
                .unwrap_or_default()
        }
    }
    /// Where it is and how it is connected, and what it plays.
    fn place(&self) -> String {
        let mut line = format!("{} · {}", self.location, self.connection());
        if let Some(title) = self.data["playing"].as_str().filter(|v| !v.is_empty()) {
            line = tr_with("Playing {game}", &[("game", &title)]) + " · " + &line;
        }
        line
    }
}
impl std::fmt::Debug for Pad {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Pad")
    }
}
impl Controllers {
    pub(super) fn close_panel(&mut self) {
        self.players.close_panel()
    }
    pub(in super::super) fn invitation(&mut self, host: String) {
        self.players.invitation = Some(host);
    }
    pub(super) fn joined(&self) -> bool {
        self.players.joined().is_some()
    }
    pub(super) fn testing(&self) -> bool {
        self.live.is_some()
    }
    pub(super) fn game(&self) -> &str {
        self.players
            .rosters
            .get("local")
            .and_then(|r| r["game"].as_str())
            .unwrap_or_default()
    }
    fn read(&mut self) -> Task<Message> {
        let Some(l) = &mut self.live else {
            return Task::none();
        };
        if l.reading {
            return Task::none();
        }
        l.reading = true;
        let id = self.reader;
        Task::perform(bridge::call("feature", l.request()), move |r| {
            msg(Event::Sample(id, r))
        })
    }
    fn cards(&self) -> Vec<Pad> {
        let mut cards = vec![];
        for (id, location) in &self.hosts {
            for data in self.pads.get(id).into_iter().flatten() {
                if let Some(key) = data["id"].as_str() {
                    cards.push(Pad {
                        key: format!("pad:{id}:{key}"),
                        host: id.clone(),
                        location: location.clone(),
                        data: data.clone(),
                    })
                }
            }
        }
        cards
    }
}
pub(super) fn subscription(app: &App) -> Option<Subscription<Message>> {
    if app.devices.controllers.testing() {
        return Some(iced::time::every(Duration::from_millis(16)).map(|_| msg(Event::Read)));
    }
    if !on_page(app) || !app.route.modal.is_empty() || app.devices.detail.is_none() {
        return None;
    }
    let events = iced::event::listen_with(players::event);
    Some(if app.devices.controllers.players.sort.moving() {
        Subscription::batch([events, iced::window::frames().map(|_| msg(Event::Animate))])
    } else {
        events
    })
}
pub(super) fn layout(app: &App) -> Option<Vec<(String, Rect, &'static str)>> {
    let live = app.devices.controllers.live.as_ref()?;
    Some(live.layout(app))
}
/// Where the page opens: the first controller.
pub(super) fn first(app: &App) -> Option<String> {
    let pads = app.devices.controllers.cards();
    pads.into_iter().next().map(|pad| pad.key)
}
pub(super) fn list_keys(app: &App, y: &mut f32, out: &mut Vec<(String, Rect, &'static str)>) {
    let pads = app.devices.controllers.cards();
    let keys = pads.into_iter().map(|pad| pad.key).collect();
    super::shelf_keys(app, keys, "pads", y, out);
    if first(app).is_none() {
        *y += tokens::SECTION_HEIGHT;
    }
}
pub(super) fn view(app: &App, p: Palette) -> Option<Element<'_, Message>> {
    app.devices
        .controllers
        .live
        .as_ref()
        .map(|l| l.view(app, p))
}
/// The ones that play on another device, and every pad on its card, those elsewhere dimmed.
pub(super) fn shelf(app: &App, p: Palette) -> (Option<Element<'_, Message>>, Element<'_, Message>) {
    let pads = app.devices.controllers.cards();
    if pads.is_empty() {
        let none = line(tr("No controller connected").into(), p.muted);
        return (
            joined(app, p),
            container(none).center_y(tokens::SECTION_HEIGHT).into(),
        );
    }
    let cards = pads.into_iter().map(|pad| {
        let lifted = lit(app, &pad.key) || app.input.hovering(&pad.key);
        let alpha = if pad.host == "local" || lifted {
            1.
        } else {
            0.55
        };
        let low = pad.data["battery"].as_u64().is_some_and(|n| n <= 20);
        let p = faded(p, alpha);
        let art = art::draw(pad.model(), &Value::Null, tokens::DEVICE_ART, None, None, p);
        let battery = text(pad.battery())
            .font(tokens::FONT_BOLD)
            .size(tokens::TYPE_14)
            .color(if low { p.warn } else { p.muted });
        let words = pad.data["name"].as_str().unwrap_or_default().to_owned();
        super::shelf_card(
            app,
            &pad.key,
            art,
            (words, pad.place()),
            (battery.into(), pad.battery()),
            p,
        )
    });
    (joined(app, p), super::shelf(app, cards.collect()))
}

#[cfg(test)]
impl Controllers {
    pub(super) fn generation(&self) -> u64 {
        self.generation
    }
    pub(super) fn revision(&self) -> u64 {
        self.players.revision
    }
    pub(super) fn reader(&self) -> u64 {
        self.reader
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn sample_app() -> App {
        let mut app = App::default();
        app.library.local_available = true;
        let _ = app.update(Message::Open(Section::Devices));
        let id = app.devices.controllers.generation;
        let _=app.update(msg(Event::Pads(id,"local".into(),Ok(json!({"pads":[{"id":"138","family":"dualsense","name":"DualSense Wireless Controller","charging":true,"connection":"usb"}]})))));
        app
    }
    #[test]
    fn controller_list_and_reader_lifetime() {
        let mut a = sample_app();
        let pad = a.devices.controllers.cards().remove(0);
        assert_eq!(pad.place(), "This device · USB");
        assert_eq!(pad.battery(), "Charging");
        assert!(!a.devices.controllers.testing());
        let _ = a.update(press(&pad.key));
        assert_eq!(a.focus.focused.as_deref(), Some(test::RESET));
        let c = &mut a.devices.controllers;
        assert_eq!(
            c.live.as_ref().unwrap().request()["path"],
            "/mygs/v1/controllers/138/test"
        );
        assert!(c.read().units() == 0);
        let id = c.reader;
        let generation = c.generation;
        let _ = a.update(msg(Event::Pads(
            generation,
            "local".into(),
            Ok(json!({"pads":[]})),
        )));
        assert!(a.devices.controllers.testing());
        let _ = a.update(msg(Event::Sample(
            id,
            Ok(json!({"state":"live","buttons":[1]})),
        )));
        let _ = a.update(press("devices:trigger:2"));
        assert_eq!(
            a.devices.controllers.live.as_ref().unwrap().effect,
            "weapon"
        );
        let _ = a.update(Message::Navigate(InputMode::Keyboard, "back"));
        assert!(!a.devices.controllers.testing());
        assert_eq!(a.focus.focused.as_deref(), Some(pad.key.as_str()));
        let _ = a.update(msg(Event::Sample(id, Ok(json!({"state":"live"})))));
        assert!(!a.devices.controllers.testing());
    }
    #[test]
    fn short_b_releases_and_long_b_leaves() {
        let mut a = sample_app();
        let _ = a.update(press("pad:local:138"));
        let live = a.devices.controllers.live.as_mut().unwrap();
        for (ms, value, want) in [
            (0, 1, false),
            (1999, 0, false),
            (2000, 1, false),
            (3999, 1, false),
            (4000, 1, true),
        ] {
            assert_eq!(
                live.sample(
                    Ok(json!({"state":"live","buttons":[0,value]})),
                    Duration::from_millis(ms)
                ),
                want
            );
        }
    }
    #[test]
    fn b_leaves_the_test_of_a_pad_that_is_elsewhere_or_gone() {
        for (host, reply, leaves) in [
            ("local", Ok(json!({"state":"live","buttons":[]})), false),
            ("den", Ok(json!({"state":"live","buttons":[]})), true),
            ("local", Err(json!({"code":"in-game"})), true),
            ("local", Err(json!({"code":"not-found"})), true),
        ] {
            let mut a = sample_app();
            let c = &mut a.devices.controllers;
            if host != "local" {
                c.hosts.push((host.into(), "Den".into()));
                c.pads.insert(host.into(), vec![json!({"id":"138"})]);
            }
            let _ = a.update(press(&format!("pad:{host}:138")));
            let id = a.devices.controllers.reader;
            let _ = a.update(msg(Event::Sample(id, reply)));
            let _ = a.update(Message::Navigate(InputMode::Controller, "down"));
            assert!(a.devices.controllers.testing());
            let _ = a.update(Message::Navigate(InputMode::Controller, "back"));
            assert_eq!(a.devices.controllers.testing(), !leaves, "{host}");
        }
    }
    #[test]
    fn stale_list_and_failed_refresh_preserve_newer_pads() {
        let mut a = sample_app();
        let generation = a.devices.controllers.generation;
        for (id, r) in [
            (generation - 1, Ok(json!({"pads":[]}))),
            (generation, Err(Value::Null)),
        ] {
            let _ = a.update(msg(Event::Pads(id, "local".into(), r)));
            assert_eq!(a.devices.controllers.cards().len(), 1);
        }
    }
}
