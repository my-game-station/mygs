//! Controllers joined to a game played on this host's own screen (`myhost local-launch`). The game sees the host's own pads directly; they are listed as the first
//! players and never move. A paired device's controllers join as virtual pads, which the
//! game sees as plugged in, in the seats after them. A joined raw pad takes the raw lane and
//! the controller sink as in a streamed game (`joined`); no compositor and no
//! game media.
//!
//! Local takeover (Steam games MyGS installs, the spec's Part 3 for them):
//! the host's own relay seats every pad at open into virtual pads of its own family, and the
//! game's device view (`take_over`) hides the physical ones, as in a stream.
use super::*;
use crate::controller_relay::RelayInput;
use std::path::{Path, PathBuf};

/// How often the host's own pads are counted again.
const RECOUNT: Duration = Duration::from_secs(1);
/// Refused when a move names one of the host's own pads (the game numbers those itself).
pub const HOST_PLAYER: &str = "the host's own controllers keep their place";

pub struct LocalPads {
    /// The local launch's reservation id: what the roster's `instance` and attachments name.
    pub instance_id: String,
    pub game: String,
    controller: Controllers,
    attached: joined::Joined,
    /// Raw feedback streams of former raw holders, draining.
    drains: Vec<JoinHandle<()>>,
    /// The controller sink's reader and where its PCM goes: the raw holder.
    controller_audio: Option<(PadAudio, JoinHandle<()>)>,
    pcm_route: output::PcmRoute,
    sink: joined::PadSink,
    /// The host's own pads, as last counted: the players before the joined ones.
    host_pads: u8,
    counted: Option<Instant>,
    roots: PadRoots,
    takeover: Option<Takeover>,
}

#[path = "runtime_local_takeover.rs"]
mod takeover;
use takeover::Takeover;

/// Games known to break under local takeover (anti-cheat, pads counted only at start): they
/// play native as before. Shipped as `host/data/local_takeover_off.json`, keyed by store
/// and store id; entries come from test results, never learned.
#[derive(Default, serde::Deserialize)]
pub struct OffList {
    games: Vec<OffGame>,
}
#[derive(serde::Deserialize)]
struct OffGame {
    store: String,
    store_id: String,
}
impl OffList {
    pub fn shipped() -> Self {
        serde_json::from_str(include_str!("../data/local_takeover_off.json"))
            .expect("host/data/local_takeover_off.json parses (tested)")
    }
    fn lists(&self, store: &str, store_id: &str) -> bool {
        self.games
            .iter()
            .any(|g| g.store == store && g.store_id == store_id)
    }
}

/// Pad families left native under local takeover (a family that misses the latency gate, or
/// one a game must read itself): never relayed, and shown to the game in its device view, while
/// the other pads are taken over. Shipped as `host/data/local_takeover_native_pads.json`, from
/// test results only. Each family is a USB vendor and its product ids, in hex.
#[derive(serde::Deserialize)]
struct NativeFamilies {
    families: Vec<NativeFamily>,
}
#[derive(serde::Deserialize)]
struct NativeFamily {
    vendor: String,
    products: Vec<String>,
}
/// The (vendor, product) pairs of `NativeFamilies`.
pub fn native_pad_ids(json: &str) -> Result<Vec<(u16, u16)>> {
    let hex = |text: &str| u16::from_str_radix(text, 16).context("invalid USB id");
    let list: NativeFamilies = serde_json::from_str(json)?;
    let mut ids = vec![];
    for family in list.families {
        let vendor = hex(&family.vendor)?;
        for product in family.products {
            ids.push((vendor, hex(&product)?));
        }
    }
    Ok(ids)
}
/// The shipped native pad families.
pub fn shipped_native_pads() -> Vec<(u16, u16)> {
    native_pad_ids(include_str!("../data/local_takeover_native_pads.json"))
        .expect("host/data/local_takeover_native_pads.json parses (tested)")
}

/// Whether a local launch takes the host's pads over: a Steam game MyGS runs itself (not a
/// Steam-app copy, `attached`), not on the off list. Every other game keeps 0159.
pub fn takeover_for(store: &str, store_id: &str, attached: bool, off: &OffList) -> bool {
    store == crate::resolver::STEAM_STORE && !attached && !off.lists(store, store_id)
}

/// Where the host's own pads are read: `/sys/class/input` and udev's database.
#[derive(Clone)]
pub struct PadRoots {
    pub input: PathBuf,
    pub udev: PathBuf,
}
impl Default for PadRoots {
    fn default() -> Self {
        Self {
            input: "/sys/class/input".into(),
            udev: "/run/udev/data".into(),
        }
    }
}

/// The physical game controllers plugged into this host
/// (`stream_controller_devices::physical_pads`).
pub fn count_host_pads(roots: &PadRoots) -> u8 {
    crate::stream_controller_devices::physical_pads(&roots.input, &roots.udev)
        .len()
        .min(LEGACY_CONTROLLER_SLOTS) as u8
}

impl LocalPads {
    /// Virtual pads follow the controller each player holds (an empty plan, Automatic).
    // shortcut: the game's own controller type, its list of accepted pads, pad
    // substitutions and the ignored-pad check are not applied in local play (the daemon's
    // `playing` names only the game and instance); send them from the daemon if a game needs
    // them.
    pub fn new(instance_id: String, game: String, roots: PadRoots) -> Self {
        let host_pads = count_host_pads(&roots);
        let mut controller = Controllers::for_session(&instance_id, vec![], None, vec![]);
        controller.set_max_controllers(
            LEGACY_CONTROLLER_SLOTS
                .saturating_sub(host_pads.into())
                .max(1) as u8,
        );
        Self {
            instance_id,
            game,
            controller,
            attached: Default::default(),
            drains: vec![],
            controller_audio: None,
            pcm_route: Default::default(),
            sink: joined::PadSink::User,
            host_pads,
            counted: Some(Instant::now()),
            roots,
            takeover: None,
        }
    }
    #[cfg(test)]
    pub fn with_controllers(instance_id: &str, host_pads: u8, make: slots::MakeEmulator) -> Self {
        let mut controller = Controllers::new(instance_id, vec![], make);
        controller.set_max_controllers(
            LEGACY_CONTROLLER_SLOTS
                .saturating_sub(host_pads.into())
                .max(1) as u8,
        );
        Self {
            instance_id: instance_id.into(),
            game: "game".into(),
            controller,
            attached: Default::default(),
            drains: vec![],
            controller_audio: None,
            pcm_route: Default::default(),
            sink: joined::PadSink::Absent,
            host_pads,
            counted: None,
            roots: PadRoots {
                input: "/nonexistent".into(),
                udev: "/nonexistent".into(),
            },
            takeover: None,
        }
    }
    // shortcut: joined pads keep controller bindings and ignore desktop actions and
    // mute_controller; the Streamscope window's EIS socket is used only by a take-over.
    // The host's directly connected pads bypass MyGS.
    pub fn set_controller_profile(&mut self, mut profile: myinput::mapping::Profile) -> Result<()> {
        crate::controller_layouts::validate_profile(&profile)?;
        profile.disable_desktop_output();
        self.controller.set_profile(profile)
    }

    pub fn controller_layouts(&self) -> &crate::controller_layouts::Active {
        self.controller.layouts()
    }

    pub fn set_controller_layouts(
        &mut self,
        mut layouts: crate::controller_layouts::Active,
    ) -> Result<()> {
        layouts.validate()?;
        layouts.disable_desktop_output();
        self.controller.set_layouts(layouts, Instant::now())
    }

    /// No virtual pad and no takeover: nothing here needs an answer within a millisecond.
    pub fn idle(&self) -> bool {
        self.takeover.is_none() && self.controller.is_empty()
    }
    /// Every 10 ms: a lost snapshot releases what an attachment's pads hold (seats stay),
    /// and the host's own pads are counted again now and then.
    pub fn tick(&mut self, now: Instant) {
        for (device, pads) in &mut self.attached {
            if pads.lane.expire(now, Duration::from_millis(250)) {
                let _ = self
                    .controller
                    .neutralize(&attached(device, pads.lane.epoch));
            }
        }
        if let Err(error) = self.controller.tick_layouts(now) {
            mygs_library::log::line(
                "host",
                &format!("local controller layout input failed: {error:#}"),
            );
        }
        if self
            .counted
            .is_some_and(|at| now.duration_since(at) >= RECOUNT)
        {
            self.host_pads = count_host_pads(&self.roots);
            self.counted = Some(now);
        }
    }
    /// Answers the virtual pads' force feedback and sends typed feedback to each holder. A
    /// failed device is dropped; the game and every other pad go on.
    pub fn pump_feedback(&mut self) {
        let now = Instant::now();
        let (routed, faults) = self.controller.poll_routed(now);
        if self.takeover.is_some() {
            self.controller.log_takeover_latency(now);
        } else {
            self.controller.log_input_latency(now, self.host_pads);
        }
        self.controller.sync_seat_file(self.host_pads, now);
        for (seat, error) in faults {
            mygs_library::log::line(
                "host",
                &format!("local game controller {seat} failed: {error:#}"),
            );
            self.controller.fault(seat);
            self.sync_output();
        }
        for (holder, slot, generation, feedback) in routed {
            if feedback.validate().is_err() {
                continue;
            }
            // Raw output goes to the raw holder only; a lost writer spares the game.
            if let Feedback::RawHid { report } = &feedback {
                let mut no_screen = None;
                if let Some((peer, writer)) =
                    output::raw_writer(&holder, (None, &mut no_screen), &mut self.attached)
                {
                    output::write_raw(peer, writer, report, &mut self.drains);
                }
                continue;
            }
            if holder == Holder::Host {
                if let Some(relay) = self.takeover.as_ref().and_then(Takeover::relay) {
                    relay.deliver(RelayInput::Feedback((slot, Some(generation), feedback)));
                }
                continue;
            }
            let Holder::Attached { device, epoch } = holder else {
                continue;
            };
            let Some(pads) = self
                .attached
                .get_mut(&device)
                .filter(|p| p.lane.epoch == epoch)
            else {
                continue;
            };
            let _ = send_feedback(
                &pads.peer,
                epoch,
                &mut pads.feedback_sequence,
                &pads.session,
                (slot, generation),
                &feedback,
                None,
            );
        }
    }
    /// The game's seat file is this writer's (false while a take-over's session owns it).
    pub fn own_seat_file(&mut self, owned: bool) {
        self.controller.own_seat_file(owned);
    }
    /// `device` takes the game over: its seats leave with their devices, neutral, for the
    /// stream session (`RunningGame::carry_in`), and its attachment stops feeding this game.
    pub fn hand_off(&mut self, device: &str) -> Vec<(u8, CarriedSeat)> {
        let carried = self.controller.hand_off(device);
        if let Some(feedback) = self
            .attached
            .remove(device)
            .and_then(|pads| pads.native_feedback)
        {
            self.drains.push(retire_native_feedback(feedback));
        }
        self.sync_output();
        carried
    }
    /// A Steam Input marker at the game's end is recorded in `learned` (the Learned file).
    pub fn learn_steam_input(&mut self, learned: PathBuf) {
        self.controller.learn_steam_input(learned, &self.game);
    }
    /// Every joined pad is let go: the game is over. No more controller PCM or raw output.
    pub fn release(&mut self) {
        self.release_waiting();
    }
    /// `release` at host shutdown: returns once the controller sink is unloaded from the
    /// user's sound server (its reader's drop unloads it).
    pub async fn close(mut self) {
        if let Some(task) = self.release_waiting() {
            let _ = task.await;
        }
    }
    fn release_waiting(&mut self) -> Option<JoinHandle<()>> {
        // The relay's thread and the view's task stop on drop.
        self.takeover = None;
        let _ = self.controller.release();
        let audio = self.stop_controller_audio();
        self.pcm_route.set(None);
        output::retire_former(None, &mut self.attached, &mut self.drains);
        audio
    }
    /// The aborted reader: awaiting it waits for its sink to be dropped.
    fn stop_controller_audio(&mut self) -> Option<JoinHandle<()>> {
        let (_, task) = self.controller_audio.take()?;
        task.abort();
        Some(task)
    }
    /// After any change of seats: the raw lane's output and the controller sink follow the
    /// raw holder, as in a streamed game (`RunningGame::sync_output`).
    fn sync_output(&mut self) {
        let playing = !self.attached.is_empty();
        let mode = joined::route_output(
            &self.controller,
            &mut self.attached,
            &mut self.drains,
            &self.pcm_route,
            None,
            None,
            playing,
        );
        if self.controller_audio.as_ref().map(|(mode, _)| *mode) == mode {
            return;
        }
        self.stop_controller_audio();
        self.controller_audio = joined::start_pad_audio(
            mode,
            self.controller.haptics(),
            self.sink.clone(),
            self.pcm_route.clone(),
        );
    }
}

impl AttachedSeats for LocalPads {
    fn instance(&self) -> &str {
        &self.instance_id
    }
    fn join_pads(&mut self, device: &str, epoch: u64, session: &str, peer: &quinn::Connection) {
        if let Some(old) = self.attached.get(device).map(|pads| pads.lane.epoch)
            && old != epoch
        {
            self.leave_pads(device, old);
        }
        self.attached
            .entry(device.to_owned())
            .or_insert_with(|| AttachedPads {
                lane: PadLane::new(epoch, session.to_owned()),
                session: session.to_owned(),
                peer: peer.clone(),
                feedback_sequence: 0,
                native_feedback: None,
            });
    }
    fn plan_pads(
        &mut self,
        device: &str,
        epoch: u64,
        arrivals: Vec<ControllerArrival>,
        raw: Option<u8>,
    ) -> (LateArrivals, Vec<(u8, anyhow::Error)>) {
        joined::plan(
            &mut self.controller,
            &self.attached,
            &self.instance_id,
            (device, epoch),
            arrivals,
            raw,
        )
    }
    fn seat_pads(&mut self, built: BuiltArrivals) -> Result<Vec<(u8, EmulatorKind)>> {
        let seated = joined::seat(
            &mut self.controller,
            &mut self.attached,
            &mut self.drains,
            &self.instance_id,
            built,
        );
        self.sync_output();
        seated
    }
    fn depart_pads(&mut self, device: &str, epoch: u64, departures: &[(u8, u64)]) {
        for &(slot, generation) in departures {
            let _ = self
                .controller
                .depart(&attached(device, epoch), slot, generation);
        }
        self.sync_output();
    }
    fn leave_pads(&mut self, device: &str, epoch: u64) {
        joined::leave(
            &mut self.controller,
            &mut self.attached,
            &mut self.drains,
            device,
            epoch,
        );
        self.sync_output();
    }
    fn pad_input(
        &mut self,
        device: &str,
        epoch: u64,
        packet: &InputEnvelope,
        arrived: Instant,
    ) -> Result<()> {
        let pads = self.attached.get_mut(device).context("not attached")?;
        let holder = attached(device, pads.lane.epoch);
        let snapshots = pads.lane.accept(epoch, packet, Instant::now())?;
        self.controller.pads(&holder, snapshots, Some(arrived))
    }
    fn pad_native_input(
        &mut self,
        device: &str,
        frame: &MediaFrame,
        arrived: Instant,
    ) -> Result<()> {
        joined::native_input(&mut self.controller, &self.attached, device, frame, arrived)
    }
    /// The host's own pads first, then the joined seats after them.
    fn players(&self) -> Vec<(u8, Holder, EmulatorKind)> {
        (0..self.host_pads)
            .map(|n| (n, Holder::Host, EmulatorKind::Plain))
            .chain(
                self.controller
                    .players()
                    .into_iter()
                    .map(|(n, holder, kind)| (n + self.host_pads, holder, kind)),
            )
            .collect()
    }
    fn controller_roster(&self) -> u64 {
        // A change in the host's own pads renumbers the joined players too.
        self.controller.roster() + u64::from(self.host_pads) * (1 << 48)
    }
    fn controller_slots(&self) -> usize {
        usize::from(self.host_pads) + self.controller.max_controllers()
    }
    fn controller_plan(&self) -> &[String] {
        self.controller.session_plan()
    }
    fn controller_virtual_pad(&self) -> Option<EmulatorKind> {
        self.controller.virtual_pad()
    }
    fn controller_supported(&self) -> &[EmulatorKind] {
        self.controller.supported()
    }
    fn raw_held(&self) -> bool {
        self.controller.raw_held()
    }
    fn swap_players(
        &mut self,
        session_id: &str,
        seats: [u8; 2],
        roster: u64,
    ) -> Result<Option<SwapPending>> {
        ensure!(
            session_id == self.instance_id && roster == self.controller_roster(),
            crate::controller_seats::STALE_ROSTER
        );
        let [a, b] = seats;
        ensure!(a >= self.host_pads && b >= self.host_pads, HOST_PLAYER);
        self.controller.swap(
            a - self.host_pads,
            b - self.host_pads,
            self.controller.roster(),
        )
    }
    fn finish_swap(&mut self, built: SwapBuilt) -> Result<()> {
        self.controller.finish_swap(built)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Pad(EmulatorKind);
    impl slots::Emulator for Pad {
        fn kind(&self) -> EmulatorKind {
            self.0
        }
        fn apply(&mut self, _: &ControllerState) -> Result<()> {
            Ok(())
        }
        fn release(&mut self) -> Result<()> {
            Ok(())
        }
        fn feedback(&mut self) -> Result<Vec<Feedback>> {
            Ok(vec![])
        }
    }
    fn local(host_pads: u8) -> LocalPads {
        LocalPads::with_controllers("i1", host_pads, Arc::new(|kind, _| Ok(Box::new(Pad(kind)))))
    }
    fn arrival(who: &str) -> ControllerArrival {
        ControllerArrival {
            slot: 0,
            generation: 1,
            kind: ControllerType::Xbox,
            identity: format!("{:064x}", who.len()),
            capabilities: ArrivalCapabilities {
                motion: false,
                touchpad: false,
                rumble: true,
                trigger_rumble: false,
                lights: false,
                battery: false,
                paddles: 0,
                trackpads: 0,
            },
            raw: None,
        }
    }
    async fn join(pads: &mut LocalPads, device: &str) -> Result<Vec<(u8, EmulatorKind)>> {
        let (late, refused) = pads.plan_pads(device, 1, vec![arrival(device)], Some(0));
        if let Some((_, error)) = refused.into_iter().next() {
            return Err(error);
        }
        let built = late.build().await;
        pads.seat_pads(built)
    }

    #[tokio::test]
    async fn joined_controllers_play_after_the_hosts_own_pads() -> Result<()> {
        let mut pads = local(2);
        join(&mut pads, "phone").await?;
        join(&mut pads, "laptop").await?;
        let players: Vec<_> = pads.players().into_iter().map(|(n, h, _)| (n, h)).collect();
        let attached = |d: &str| Holder::Attached {
            device: d.into(),
            epoch: 1,
        };
        assert_eq!(
            players,
            vec![
                (0, Holder::Host),
                (1, Holder::Host),
                (2, attached("phone")),
                (3, attached("laptop"))
            ]
        );
        assert_eq!(pads.controller_slots(), 4);
        // No pad holds the raw lane yet: a joined raw pad may take it.
        assert!(!pads.raw_held());
        pads.leave_pads("phone", 1);
        assert_eq!(pads.players().len(), 3);
        Ok(())
    }

    /// A take-over hands off only the taking device's seats; one that never joined has none.
    #[tokio::test]
    async fn hand_off_takes_only_the_taking_devices_seats() -> Result<()> {
        let mut pads = local(0);
        join(&mut pads, "phone").await?;
        join(&mut pads, "laptop").await?;
        let before = pads.players();
        assert!(pads.hand_off("tv").is_empty());
        assert_eq!(pads.players(), before);
        assert_eq!(pads.hand_off("phone").len(), 1);
        let laptop = Holder::Attached {
            device: "laptop".into(),
            epoch: 1,
        };
        assert_eq!(
            pads.players(),
            vec![(1, laptop, EmulatorKind::Xbox)],
            "the laptop keeps its seat"
        );
        Ok(())
    }

    #[tokio::test]
    async fn keyboard_template_keeps_joined_local_pad_usable() -> Result<()> {
        struct RecordingPad(EmulatorKind, Arc<std::sync::Mutex<ControllerState>>);
        impl slots::Emulator for RecordingPad {
            fn kind(&self) -> EmulatorKind {
                self.0
            }
            fn apply(&mut self, state: &ControllerState) -> Result<()> {
                *self.1.lock().unwrap() = state.clone();
                Ok(())
            }
            fn release(&mut self) -> Result<()> {
                Ok(())
            }
            fn feedback(&mut self) -> Result<Vec<Feedback>> {
                Ok(vec![])
            }
        }

        let output = Arc::new(std::sync::Mutex::new(ControllerState::default()));
        let received = output.clone();
        let mut pads = LocalPads::with_controllers(
            "i1",
            0,
            Arc::new(move |kind, _| Ok(Box::new(RecordingPad(kind, received.clone())))),
        );
        let link = output::tests::link().await?;
        pads.join_pads("phone", 1, "i1", &link.host);
        join(&mut pads, "phone").await?;
        let template = myinput::mapping::Profile::keyboard_and_mouse();
        pads.set_controller_layouts(serde_json::from_value(serde_json::json!({
            "default": template,
        }))?)?;
        let state = ControllerState {
            buttons: 1,
            left_stick: [0., -1.],
            right_stick: [1., 0.],
            ..Default::default()
        };
        let packet = InputEnvelope {
            session_id: "i1".into(),
            sequence: 1,
            state: InputState {
                controllers: vec![ControllerSnapshot {
                    slot: 0,
                    generation: 1,
                    state: state.clone(),
                }],
                ..Default::default()
            },
        };
        pads.pad_input("phone", 1, &packet, Instant::now())?;
        pads.tick(Instant::now());
        assert_eq!(*output.lock().unwrap(), state);
        assert_eq!(
            pads.controller.layout_desktop(&InputState::default()),
            InputState::default()
        );
        Ok(())
    }

    #[tokio::test]
    async fn joined_players_move_but_the_hosts_own_pads_keep_their_place() -> Result<()> {
        let mut pads = local(1);
        join(&mut pads, "phone").await?;
        join(&mut pads, "laptop").await?;
        let roster = pads.controller_roster();
        let error = pads.swap_players("i1", [0, 1], roster).err().unwrap();
        assert_eq!(error.to_string(), HOST_PLAYER);
        let stale = pads.swap_players("i1", [1, 2], roster + 1).err().unwrap();
        assert_eq!(stale.to_string(), crate::controller_seats::STALE_ROSTER);
        assert!(
            pads.swap_players("i1", [1, 2], roster)?.is_none(),
            "same kind: done at once"
        );
        let laptop = Holder::Attached {
            device: "laptop".into(),
            epoch: 1,
        };
        assert_eq!(pads.players()[1].1, laptop);
        Ok(())
    }

    fn off(entries: serde_json::Value) -> OffList {
        serde_json::from_value(serde_json::json!({"version": 1, "games": entries})).unwrap()
    }

    #[test]
    fn steam_game_gets_takeover() {
        assert!(takeover_for("steam", "105600", false, &OffList::shipped()));
        // A Steam-app copy plays through the Steam app, which keeps its own input.
        assert!(!takeover_for("steam", "105600", true, &OffList::shipped()));
    }

    #[test]
    fn off_listed_game_stays_native() {
        let list = off(serde_json::json!([{"store": "steam", "store_id": "105600",
            "name": "Terraria", "reason": "test"}]));
        assert!(!takeover_for("steam", "105600", false, &list));
        assert!(takeover_for("steam", "322330", false, &list));
    }

    #[test]
    fn native_pad_families_list_their_ids() -> Result<()> {
        assert!(shipped_native_pads().is_empty());
        let json = r#"{"version": 1, "families": [{"name": "DualSense", "vendor": "054c",
            "products": ["0ce6", "0df2"], "reason": "test"}]}"#;
        assert_eq!(native_pad_ids(json)?, [(0x054c, 0x0ce6), (0x054c, 0x0df2)]);
        assert!(native_pad_ids(r#"{"families": [{"vendor": "zz", "products": []}]}"#).is_err());
        Ok(())
    }

    #[test]
    fn non_steam_game_stays_native() {
        let list = OffList::shipped();
        for store in ["epic", "gog", "amazon", "extension", "local"] {
            assert!(!takeover_for(store, "105600", false, &list), "{store}");
        }
    }

    #[test]
    fn only_physical_joysticks_count_as_the_hosts_own_pads() -> Result<()> {
        let root = tempfile::tempdir()?;
        let (input, udev) = (root.path().join("class/input"), root.path().join("udev"));
        std::fs::create_dir_all(&input)?;
        std::fs::create_dir_all(&udev)?;
        let node = |parent: &str, name: &str, dev: &str, joystick: bool| -> Result<()> {
            let real = root.path().join(parent).join(name);
            std::fs::create_dir_all(&real)?;
            std::fs::write(real.join("dev"), format!("{dev}\n"))?;
            std::os::unix::fs::symlink(&real, input.join(name))?;
            let id = if joystick {
                "E:ID_INPUT_JOYSTICK=1"
            } else {
                "E:ID_INPUT_KEYBOARD=1"
            };
            std::fs::write(
                udev.join(format!("c{dev}")),
                format!("E:ID_INPUT=1\n{id}\n"),
            )?;
            Ok(())
        };
        node("devices/pci0000:00/usb1", "event3", "13:67", true)?;
        node("devices/pci0000:00/usb1", "event4", "13:68", false)?;
        // A MyGS or Steam Input pad (uinput) is not the host's own.
        node("devices/virtual/input/input40", "event9", "13:73", true)?;
        assert_eq!(count_host_pads(&PadRoots { input, udev }), 1);
        assert_eq!(
            count_host_pads(&PadRoots {
                input: "/nonexistent".into(),
                udev: "/nonexistent".into()
            }),
            0
        );
        Ok(())
    }

    /// A raw DualSense relay that asks once for a light bar (raw output report 2).
    struct LightBar(std::sync::Mutex<Vec<String>>, bool);
    impl slots::Relay for LightBar {
        fn capabilities(&self, _: bool) -> ControllerCapabilities {
            ControllerCapabilities::default()
        }
        fn input(&mut self, frame: &MediaFrame, epoch: u64) -> Result<Instant> {
            let event = format!("input:{epoch}:{}", frame.frame_id);
            self.0.lock().unwrap().push(event);
            Ok(Instant::now())
        }
        fn release(&mut self) -> Result<()> {
            Ok(())
        }
        fn new_attachment(&mut self) -> Result<()> {
            Ok(())
        }
        fn poll_feedback(&mut self, _: Instant) -> Result<Vec<Feedback>> {
            let mut report = vec![0; 48];
            report[0] = 2;
            Ok(std::mem::take(&mut self.1)
                .then_some(Feedback::RawHid { report })
                .into_iter()
                .collect())
        }
        fn send_input(&mut self, _: &[u8]) -> Result<()> {
            Ok(())
        }
        fn outputs(&mut self) -> Result<Vec<Vec<u8>>> {
            Ok(vec![])
        }
        fn remembered(&self) -> Vec<Vec<u8>> {
            vec![]
        }
        fn idle(&self) -> bool {
            false
        }
    }
    fn raw_arrival(generation: u64) -> ControllerArrival {
        ControllerArrival {
            generation,
            kind: ControllerType::Dualsense,
            raw: Some(slots::seats_tests::offer()),
            ..arrival("phone")
        }
    }
    /// The phone's raw DualSense seated on a local game, its relay a fake; the feedback
    /// stream opened as `LateArrivals::build` would.
    async fn seat_raw(
        pads: &mut LocalPads,
        link: &output::tests::Link,
    ) -> Result<Vec<(u8, EmulatorKind)>> {
        pads.join_pads("phone", 5, "i1", &link.host);
        let (late, refused) = pads.plan_pads("phone", 5, vec![raw_arrival(1)], Some(0));
        assert!(refused.is_empty(), "{refused:?}");
        let (peer, epoch) = late.lane.clone().expect("a raw lane's feedback stream");
        let relay = Box::new(LightBar(Default::default(), true));
        let built = BuiltArrivals {
            devices: late.pending.build_with(relay),
            lane: Some((open_feedback(&peer, epoch).await?, epoch)),
        };
        pads.seat_pads(built)
    }

    #[tokio::test]
    async fn a_joined_raw_pad_plays_raw_with_its_feedback_and_audio() -> Result<()> {
        let link = output::tests::link().await?;
        let mut pads = local(1);
        assert!(pads.idle(), "no virtual pad to answer for");
        assert_eq!(
            seat_raw(&mut pads, &link).await?,
            [(0, EmulatorKind::Dualsense)]
        );
        assert!(!pads.idle(), "its relay is answered every millisecond");
        let phone = attached("phone", 5);
        assert_eq!(
            pads.players()[1],
            (1, phone.clone(), EmulatorKind::Dualsense)
        );
        assert_eq!(pads.controller.raw_holder(), Some(phone));
        // Raw input reaches its relay, only with its attachment's epoch.
        let frame = |epoch| MediaFrame {
            kind: MediaKind::HidInput,
            epoch,
            frame_id: 1,
            pts_ns: None,
            payload: vec![],
        };
        pads.pad_native_input("phone", &frame(5), Instant::now())?;
        assert!(
            pads.pad_native_input("phone", &frame(4), Instant::now())
                .is_err()
        );
        assert!(
            pads.pad_native_input("laptop", &frame(5), Instant::now())
                .is_err()
        );
        // The game's raw output goes back on the phone's own stream.
        let mut raw = output::tests::reader(&link.device, 5).await?;
        pads.pump_feedback();
        assert_eq!(
            output::tests::next_report(&mut raw).await.map(|r| r[0]),
            Some(2)
        );
        // The controller sink is read and its PCM goes to the phone with its epoch.
        assert_eq!(
            pads.controller_audio.as_ref().map(|(mode, _)| *mode),
            Some(PadAudio::Stream)
        );
        pads.pcm_route.deliver(0, &[7; 64]);
        let got = output::tests::frame(&link.device)
            .await
            .expect("controller PCM");
        assert_eq!((got.kind, got.epoch), (MediaKind::ControllerAudio, 5));
        // Leave: no more PCM, the stream ends, the sink is no longer read.
        pads.leave_pads("phone", 5);
        assert!(pads.controller_audio.is_none());
        pads.pcm_route.deliver(1, &[7; 64]);
        assert!(output::tests::frame(&link.device).await.is_none());
        assert_eq!(output::tests::next_report(&mut raw).await, None);
        Ok(())
    }

    /// A raw pad's relay cannot be rebuilt in another seat: moving it is refused, as in a
    /// streamed game; typed joined players still move.
    #[tokio::test]
    async fn a_joined_raw_pad_keeps_its_place() -> Result<()> {
        let link = output::tests::link().await?;
        let mut pads = local(1);
        seat_raw(&mut pads, &link).await?;
        join(&mut pads, "laptop").await?;
        let roster = pads.controller_roster();
        let error = pads.swap_players("i1", [1, 2], roster).err().unwrap();
        assert_eq!(error.to_string(), crate::controller_seats::RAW_PLAYER);
        pads.close().await;
        Ok(())
    }

    /// USB to Bluetooth and back through a short typed spell: the same seat and relay, so
    /// the game keeps the player.
    #[tokio::test]
    async fn a_bus_switch_keeps_the_local_player() -> Result<()> {
        let link = output::tests::link().await?;
        let mut pads = local(1);
        seat_raw(&mut pads, &link).await?;
        let typed = ControllerArrival {
            raw: None,
            ..raw_arrival(2)
        };
        let mut bluetooth = raw_arrival(3);
        bluetooth.raw.as_mut().unwrap().usb_version ^= 1;
        for (arrival, raw) in [(typed, None), (bluetooth, Some(0))] {
            let (late, refused) = pads.plan_pads("phone", 5, vec![arrival], raw);
            assert!(refused.is_empty(), "{refused:?}");
            assert!(!late.pending.builds_anything(), "the relay stays");
            let built = late.build().await;
            assert_eq!(pads.seat_pads(built)?, [(0, EmulatorKind::Dualsense)]);
            assert_eq!(pads.players()[1].0, 1, "still player two");
        }
        assert_eq!(pads.players().len(), 2);
        assert_eq!(pads.controller.raw_holder(), Some(attached("phone", 5)));
        Ok(())
    }
}
