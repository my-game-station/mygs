//! `Action::AttachControllers`: a trusted device brings its controllers to a running game
//! on a connection of their own. Admission, the connection role and epochs live
//! here; seating the controllers on host players is `controller_seats` (A2).
//!
//! An attached connection has the controllers role for the rest of its life: it may attach
//! again (announce controllers, or retry after a lost reply) and leave, nothing else. The
//! role is checked before any other handler, so a credential that also owns the game cannot
//! close, stream, resume, pair or trust from it.
use crate::Action;
use mss_transport::MediaKind;
use myinput::{ControllerArrival, EmulatorKind, MAX_CONTROLLER_SLOTS};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Listed in `Reply::server_capabilities` by a host that takes `AttachControllers`.
pub const CAPABILITY: &str = "controller_attach";

/// Whether a host's Status reply lists controller attachments.
pub fn supported(server_capabilities: Option<&[String]>) -> bool {
    server_capabilities.is_some_and(|caps| caps.iter().any(|c| c == CAPABILITY))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Role {
    /// Every connection until it attaches controllers.
    #[default]
    Plain,
    /// Attached controllers, for the rest of the connection.
    Controllers,
}

/// Default deny: what a connection in `role` may send.
pub fn permits(role: Role, action: &Action) -> bool {
    match role {
        Role::Plain => true,
        Role::Controllers => matches!(
            action,
            Action::AttachControllers { .. }
                | Action::DepartControllers { .. }
                | Action::Disconnect
        ),
    }
}

/// The datagram lanes a connection may use: the screen sends all three, attached
/// controllers only pad input. `screen` is whether the connection owns the session.
pub fn datagram_allowed(role: Role, screen: bool, kind: MediaKind) -> bool {
    match role {
        Role::Controllers => matches!(kind, MediaKind::Input | MediaKind::HidInput),
        Role::Plain => {
            screen
                && matches!(
                    kind,
                    MediaKind::Input
                        | MediaKind::HidInput
                        | MediaKind::Control
                        | MediaKind::Microphone
                )
        }
    }
}

/// The close reason of an attachment whose game ended or whose device lost trust.
pub const ENDED: &[u8] = b"controllers attachment ended";

/// Why an attachment was refused. Stable codes: the app picks its words from them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Refusal {
    /// The host is not hosting (stopping or turned off).
    HostingOff,
    /// No streamed game runs on the host.
    NoGame,
    /// The game named is not the one running (it ended or another started).
    StaleSession,
    /// The device has no trusted identity on this host.
    Untrusted,
    /// Another live connection of this device already holds controllers in this game.
    Busy,
    /// This connection shows the game: its controllers come with Launch and Controllers.
    Screen,
    /// The request is malformed (more than four arrivals).
    Invalid,
    /// The action is not allowed on an attached controllers connection.
    Role,
}

/// Why one arrival was not admitted; the others still are.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArrivalRefusal {
    /// The arrival record is invalid or repeats a slot.
    Invalid,
    /// The game's controller plan cannot emulate it.
    Unsupported,
    /// Four controllers already play.
    Full,
    /// Its device could not be set up, or the attachment ended meanwhile.
    Failed,
}

/// The reply to `AttachControllers` (and to anything refused on an attached connection).
/// Its own type, so nothing about the screen or the session leaks to a controllers device.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachReply {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<Refusal>,
    /// Names this attachment; a replacement after a lost connection gets a new one. Its pad
    /// input datagrams carry it as their epoch, and its feedback comes back with it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub epoch: Option<u64>,
    /// Local slot and the emulator the game gets for it.
    #[serde(flatten, with = "crate::controller_reply_kinds::admitted")]
    pub admitted: Vec<(u8, EmulatorKind)>,
    /// The local slot whose raw lane was accepted; any other raw offer plays typed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw: Option<u8>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub refused: Vec<(u8, ArrivalRefusal)>,
}
impl AttachReply {
    pub fn refused(reason: Refusal) -> Self {
        Self {
            reason: Some(reason),
            ..Self::default()
        }
    }
    pub fn left() -> Self {
        Self {
            ok: true,
            ..Self::default()
        }
    }
}

/// The running streamed game, as admission needs it.
pub struct Game<'a> {
    /// The game instance id (`RunningGame::instance_id`), not the screen's session id.
    pub session_id: &'a str,
    /// The game's controller plan (`emulator_for`).
    pub plan: &'a [String],
    /// The owner's forced virtual pad (`input.virtual_pad`).
    pub virtual_pad: Option<myinput::arrival::EmulatorKind>,
    /// The pad kinds the game accepts; empty when any works.
    pub supported: &'a [EmulatorKind],
    /// The screen's own controllers already hold the session's one raw lane.
    pub raw_held: bool,
}

/// One attach request, after authentication.
pub struct Ask<'a> {
    pub device: &'a str,
    pub connection: usize,
    /// The game instance the device names (the roster's `instance`).
    pub session_id: &'a str,
    pub arrivals: &'a [ControllerArrival],
    /// The device has a trusted identity on this host.
    pub trusted: bool,
    pub hosting: bool,
    /// This connection owns the session's screen.
    pub screen: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attachment {
    pub connection: usize,
    pub epoch: u64,
    pub session: String,
    pub admitted: Vec<(u8, EmulatorKind)>,
    pub raw: Option<u8>,
}

/// Live attachments, one per source device.
#[derive(Debug, Default)]
pub struct Attachments {
    last_epoch: u64,
    by_device: BTreeMap<String, Attachment>,
}
impl Attachments {
    /// Admits or refuses `ask`. `live` says whether a connection is still open: a dead
    /// attachment is replaced with a new epoch, a live one on another connection is
    /// `Busy`, and a retry on the same connection keeps its epoch.
    pub fn attach(
        &mut self,
        ask: Ask<'_>,
        game: Option<Game<'_>>,
        live: impl Fn(usize) -> bool,
    ) -> AttachReply {
        let refusal = if !ask.hosting {
            Some(Refusal::HostingOff)
        } else if ask.arrivals.len() > MAX_CONTROLLER_SLOTS {
            Some(Refusal::Invalid)
        } else if !ask.trusted {
            Some(Refusal::Untrusted)
        } else if ask.screen {
            Some(Refusal::Screen)
        } else {
            None
        };
        if let Some(reason) = refusal {
            return AttachReply::refused(reason);
        }
        let Some(game) = game else {
            return AttachReply::refused(Refusal::NoGame);
        };
        if ask.session_id != game.session_id {
            return AttachReply::refused(Refusal::StaleSession);
        }
        let epoch = match self.live(ask.device, game.session_id) {
            Some(held) if held.connection == ask.connection => held.epoch,
            Some(held) if live(held.connection) => return AttachReply::refused(Refusal::Busy),
            _ => {
                self.last_epoch += 1;
                self.last_epoch
            }
        };
        // The session's one raw lane: the screen's, another device's, or this request's first.
        let raw_taken = game.raw_held
            || self.by_device.iter().any(|(device, other)| {
                device != ask.device && other.session == game.session_id && other.raw.is_some()
            });
        let mut reply = AttachReply {
            ok: true,
            epoch: Some(epoch),
            ..AttachReply::default()
        };
        for (i, arrival) in ask.arrivals.iter().enumerate() {
            let repeated = ask.arrivals[..i].iter().any(|a| a.slot == arrival.slot);
            if repeated || arrival.validate().is_err() {
                reply.refused.push((arrival.slot, ArrivalRefusal::Invalid));
                continue;
            }
            let motion = arrival.capabilities.motion;
            match myinput::output::emulator_for(
                game.plan,
                game.virtual_pad,
                game.supported,
                arrival.kind,
                motion,
            ) {
                Ok(kind) => reply.admitted.push((arrival.slot, kind)),
                Err(_) => {
                    reply
                        .refused
                        .push((arrival.slot, ArrivalRefusal::Unsupported));
                    continue;
                }
            }
            // The raw offer must match the kind selected for typed input.
            let typed = arrival.raw.as_ref().is_some_and(|offer| {
                myinput::raw_family::raw_refused(game.plan, game.virtual_pad, game.supported, offer)
            });
            if arrival.raw.is_some() && !typed && !raw_taken && reply.raw.is_none() {
                reply.raw = Some(arrival.slot);
            }
        }
        // A later request of the same attachment (a pad plugged in) keeps the raw claim.
        let kept = self.by_device.get(ask.device).filter(|a| a.epoch == epoch);
        let raw = reply.raw.or(kept.and_then(|a| a.raw));
        self.by_device.insert(
            ask.device.to_owned(),
            Attachment {
                connection: ask.connection,
                epoch,
                session: game.session_id.to_owned(),
                admitted: reply.admitted.clone(),
                raw,
            },
        );
        reply
    }
    /// Drops attachments to a game that is no longer running, or of a device no longer
    /// trusted. Returns the dropped device and epoch of each.
    pub fn fence(
        &mut self,
        session: Option<&str>,
        trusted: impl Fn(&str) -> bool,
    ) -> Vec<(String, u64, usize)> {
        let mut dropped = vec![];
        self.by_device.retain(|device, attachment| {
            let keep = session == Some(attachment.session.as_str()) && trusted(device);
            if !keep {
                dropped.push((device.clone(), attachment.epoch, attachment.connection));
            }
            keep
        });
        dropped
    }
    /// The device and attachment on `connection`, if it holds one.
    pub fn on_connection(&self, connection: usize) -> Option<(&str, &Attachment)> {
        self.by_device
            .iter()
            .find(|(_, attachment)| attachment.connection == connection)
            .map(|(device, attachment)| (device.as_str(), attachment))
    }
    /// The raw pad in `slot` of attachment `epoch` left, or was not seated raw: the
    /// session's raw lane is free for another device.
    pub fn drop_raw(&mut self, device: &str, epoch: u64, slot: u8) {
        if let Some(attachment) = self
            .by_device
            .get_mut(device)
            .filter(|a| a.epoch == epoch && a.raw == Some(slot))
        {
            attachment.raw = None;
        }
    }
    /// Removes `device`'s attachment only if it is still `epoch`; a newer one stays.
    pub fn release(&mut self, device: &str, epoch: u64) -> bool {
        let current = self.by_device.get(device).is_some_and(|a| a.epoch == epoch);
        if current {
            self.by_device.remove(device);
        }
        current
    }
    /// The devices attached to game instance `session`.
    pub fn devices<'a>(&'a self, session: &'a str) -> impl Iterator<Item = &'a str> + 'a {
        self.by_device
            .iter()
            .filter(move |(_, attachment)| attachment.session == session)
            .map(|(device, _)| device.as_str())
    }
    /// The device's attachment to `session`, if any.
    pub fn live(&self, device: &str, session: &str) -> Option<&Attachment> {
        self.by_device
            .get(device)
            .filter(|attachment| attachment.session == session)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use myinput::{ArrivalCapabilities, ControllerType};

    fn arrival(slot: u8, kind: ControllerType) -> ControllerArrival {
        ControllerArrival {
            slot,
            generation: 1,
            kind,
            identity: format!("{slot:x}").repeat(64),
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
    fn ask<'a>(device: &'a str, connection: usize, arrivals: &'a [ControllerArrival]) -> Ask<'a> {
        Ask {
            device,
            connection,
            session_id: "s1",
            arrivals,
            trusted: true,
            hosting: true,
            screen: false,
        }
    }
    fn game() -> Option<Game<'static>> {
        Some(Game {
            session_id: "s1",
            plan: &[],
            virtual_pad: None,
            supported: &[],
            raw_held: false,
        })
    }
    fn raw(slot: u8) -> ControllerArrival {
        let mut a = arrival(slot, ControllerType::Dualsense);
        // The synthetic offer the wire tests use; no device is touched.
        a.raw = Some(myinput::virtual_dualsense::synthetic_offer(
            "ab".repeat(32),
            [2, 3, 4, 5, 6, 7],
        ));
        a
    }
    const ALIVE: fn(usize) -> bool = |_| true;

    #[test]
    fn a_trusted_device_attaches_to_the_running_game() {
        let mut attachments = Attachments::default();
        let pads = [
            arrival(0, ControllerType::Xbox),
            arrival(1, ControllerType::Dualsense),
        ];
        let reply = attachments.attach(ask("phone", 7, &pads), game(), ALIVE);
        assert!(reply.ok);
        assert_eq!(reply.reason, None);
        assert_eq!(reply.epoch, Some(1));
        assert_eq!(
            reply.admitted,
            vec![(0, EmulatorKind::Xbox), (1, EmulatorKind::Dualsense)]
        );
        assert!(reply.refused.is_empty());
        let live = attachments.live("phone", "s1").expect("attached");
        assert_eq!((live.connection, live.epoch), (7, 1));
    }

    #[test]
    fn attach_is_refused_without_a_game_hosting_trust_or_the_right_instance() {
        let pads = [arrival(0, ControllerType::Xbox)];
        let cases: [(Ask, Option<Game>, Refusal); 5] = [
            (ask("phone", 7, &pads), None, Refusal::NoGame),
            (
                Ask {
                    hosting: false,
                    ..ask("phone", 7, &pads)
                },
                game(),
                Refusal::HostingOff,
            ),
            (
                Ask {
                    trusted: false,
                    ..ask("phone", 7, &pads)
                },
                game(),
                Refusal::Untrusted,
            ),
            (
                Ask {
                    session_id: "s0",
                    ..ask("phone", 7, &pads)
                },
                game(),
                Refusal::StaleSession,
            ),
            (
                Ask {
                    screen: true,
                    ..ask("phone", 7, &pads)
                },
                game(),
                Refusal::Screen,
            ),
        ];
        for (ask, game, reason) in cases {
            let mut attachments = Attachments::default();
            let reply = attachments.attach(ask, game, ALIVE);
            assert_eq!(reply, AttachReply::refused(reason), "{reason:?}");
            assert!(attachments.live("phone", "s1").is_none(), "{reason:?}");
        }
        let five: Vec<_> = (0..17)
            .map(|n| arrival(n % 16, ControllerType::Xbox))
            .collect();
        let mut attachments = Attachments::default();
        assert_eq!(
            attachments.attach(ask("phone", 7, &five), game(), ALIVE),
            AttachReply::refused(Refusal::Invalid)
        );
    }

    #[test]
    fn a_second_live_join_is_busy_and_a_dead_one_is_replaced_with_a_new_epoch() {
        let mut attachments = Attachments::default();
        let pads = [arrival(0, ControllerType::Xbox)];
        assert_eq!(
            attachments
                .attach(ask("phone", 7, &pads), game(), ALIVE)
                .epoch,
            Some(1)
        );
        assert_eq!(
            attachments.attach(ask("phone", 8, &pads), game(), ALIVE),
            AttachReply::refused(Refusal::Busy)
        );
        assert_eq!(attachments.live("phone", "s1").unwrap().connection, 7);
        // Another device joins on its own.
        assert_eq!(
            attachments
                .attach(ask("laptop", 9, &pads), game(), ALIVE)
                .epoch,
            Some(2)
        );
        // Connection 7 died before its cleanup ran: the new connection replaces it.
        let reply = attachments.attach(ask("phone", 8, &pads), game(), |c| c != 7);
        assert_eq!(reply.epoch, Some(3));
        let live = attachments.live("phone", "s1").unwrap();
        assert_eq!((live.connection, live.epoch), (8, 3));
    }

    #[test]
    fn a_retry_after_a_lost_reply_keeps_the_epoch() {
        let mut attachments = Attachments::default();
        let pads = [arrival(0, ControllerType::Xbox)];
        let first = attachments.attach(ask("phone", 7, &pads), game(), ALIVE);
        let again = attachments.attach(ask("phone", 7, &pads), game(), ALIVE);
        assert_eq!(first, again);
        // Announcing one more controller on the same attachment keeps the epoch too.
        let more = [
            arrival(0, ControllerType::Xbox),
            arrival(2, ControllerType::Generic),
        ];
        let reply = attachments.attach(ask("phone", 7, &more), game(), ALIVE);
        assert_eq!(reply.epoch, first.epoch);
        assert_eq!(
            reply.admitted,
            vec![(0, EmulatorKind::Xbox), (2, EmulatorKind::Plain)]
        );
    }

    #[test]
    fn cleanup_releases_only_the_closing_epoch() {
        let mut attachments = Attachments::default();
        let pads = [arrival(0, ControllerType::Xbox)];
        attachments.attach(ask("phone", 7, &pads), game(), ALIVE);
        attachments.attach(ask("phone", 8, &pads), game(), |c| c != 7);
        assert!(
            !attachments.release("phone", 1),
            "the old connection's late EOF"
        );
        assert_eq!(attachments.live("phone", "s1").unwrap().epoch, 2);
        assert!(attachments.release("phone", 2));
        assert!(attachments.live("phone", "s1").is_none());
        // Numbering continues: an epoch is never reused.
        assert_eq!(
            attachments
                .attach(ask("phone", 9, &pads), game(), ALIVE)
                .epoch,
            Some(3)
        );
    }

    #[test]
    fn a_game_change_or_lost_trust_fences_attachments() {
        let mut attachments = Attachments::default();
        let pads = [arrival(0, ControllerType::Xbox)];
        attachments.attach(ask("phone", 7, &pads), game(), ALIVE);
        attachments.attach(ask("laptop", 8, &pads), game(), ALIVE);
        attachments.fence(Some("s1"), |device| device != "laptop");
        assert!(attachments.live("phone", "s1").is_some());
        assert!(attachments.live("laptop", "s1").is_none(), "revoked");
        attachments.fence(Some("s2"), |_| true);
        assert!(attachments.live("phone", "s1").is_none(), "another game");
        attachments.attach(ask("phone", 7, &pads), game(), ALIVE);
        // The caller closes the connection it names, so the device hears the game ended.
        let dropped = attachments.fence(None, |_| true);
        assert_eq!(dropped.iter().map(|d| d.2).collect::<Vec<_>>(), [7]);
        assert!(attachments.live("phone", "s1").is_none(), "the game ended");
        // A stale attach after the game changed is refused, not admitted to the new one.
        let next = Some(Game {
            session_id: "s2",
            plan: &[],
            virtual_pad: None,
            supported: &[],
            raw_held: false,
        });
        assert_eq!(
            attachments.attach(ask("phone", 7, &pads), next, ALIVE),
            AttachReply::refused(Refusal::StaleSession)
        );
    }

    #[test]
    fn bad_arrivals_are_refused_one_by_one() {
        let mut attachments = Attachments::default();
        let mut zero = arrival(1, ControllerType::Xbox);
        zero.generation = 0;
        let pads = [
            arrival(0, ControllerType::Xbox),
            zero,
            arrival(0, ControllerType::Generic),
        ];
        let reply = attachments.attach(ask("phone", 7, &pads), game(), ALIVE);
        assert!(reply.ok);
        assert_eq!(reply.admitted, vec![(0, EmulatorKind::Xbox)]);
        assert_eq!(
            reply.refused,
            vec![(1, ArrivalRefusal::Invalid), (0, ArrivalRefusal::Invalid)]
        );
        let plan = ["no-such-emulator".to_owned()];
        let unsupported = Some(Game {
            session_id: "s1",
            plan: &plan,
            virtual_pad: None,
            supported: &[],
            raw_held: false,
        });
        let reply = attachments.attach(ask("laptop", 8, &pads[..1]), unsupported, ALIVE);
        assert_eq!(reply.refused, vec![(0, ArrivalRefusal::Unsupported)]);
    }

    #[test]
    fn one_raw_lane_per_session_and_competing_offers_play_typed() {
        let mut attachments = Attachments::default();
        let reply = attachments.attach(ask("phone", 7, &[raw(0), raw(1)]), game(), ALIVE);
        assert_eq!(reply.raw, Some(0));
        assert_eq!(reply.admitted.len(), 2, "the second plays typed");
        let reply = attachments.attach(ask("laptop", 8, &[raw(0)]), game(), ALIVE);
        assert_eq!(reply.raw, None, "another attachment holds the raw lane");
        assert_eq!(reply.admitted, vec![(0, EmulatorKind::Dualsense)]);
        let held = Some(Game {
            session_id: "s1",
            plan: &[],
            virtual_pad: None,
            supported: &[],
            raw_held: true,
        });
        let mut attachments = Attachments::default();
        assert_eq!(
            attachments
                .attach(ask("phone", 7, &[raw(0)]), held, ALIVE)
                .raw,
            None
        );
    }

    #[test]
    fn a_raw_claim_survives_a_typed_hotplug_and_ends_with_its_pad() {
        let mut attachments = Attachments::default();
        let first = attachments.attach(ask("phone", 7, &[raw(0)]), game(), ALIVE);
        let epoch = first.epoch.unwrap();
        // A typed pad plugged in later keeps the phone's claim.
        attachments.attach(
            ask("phone", 7, &[arrival(1, ControllerType::Xbox)]),
            game(),
            ALIVE,
        );
        let reply = attachments.attach(ask("laptop", 8, &[raw(0)]), game(), ALIVE);
        assert_eq!(reply.raw, None);
        // Another slot's departure keeps it; the raw pad's frees the lane.
        attachments.drop_raw("phone", epoch, 1);
        assert_eq!(
            attachments
                .attach(ask("laptop", 8, &[raw(0)]), game(), ALIVE)
                .raw,
            None
        );
        attachments.drop_raw("phone", epoch, 0);
        let reply = attachments.attach(ask("laptop", 8, &[raw(0)]), game(), ALIVE);
        assert_eq!(reply.raw, Some(0));
    }

    #[test]
    fn a_game_set_to_xbox_takes_no_raw_lane() {
        let xbox = Some(Game {
            session_id: "s1",
            plan: &[],
            virtual_pad: Some(EmulatorKind::Xbox),
            supported: &[],
            raw_held: false,
        });
        let reply = Attachments::default().attach(ask("phone", 7, &[raw(0)]), xbox, ALIVE);
        assert_eq!(reply.raw, None);
        assert_eq!(reply.admitted, vec![(0, EmulatorKind::Xbox)]);
    }

    #[test]
    fn the_controllers_role_may_only_attach_and_leave() {
        let allowed = [
            Action::AttachControllers {
                session_id: "s1".into(),
                arrivals: vec![],
            },
            Action::DepartControllers {
                departures: vec![(0, 1)],
            },
            Action::Disconnect,
        ];
        let refused = [
            Action::Close,
            Action::Resume {
                controller_identity: None,
            },
            Action::Stream {
                capabilities: Default::default(),
            },
            Action::Launch {
                game: "g".into(),
                take_over: false,
                take_over_from: None,
                preparation_progress: false,
                preparation_stages: false,
                game_ready_progress: false,
                update_progress: false,
                stream_target: None,
                host_output: None,
                controller: None,
                controllers: vec![],
                capture: Default::default(),
                launch_action: None,
            },
            Action::Controllers { arrivals: vec![] },
            Action::Status,
            Action::List,
        ];
        for action in &allowed {
            assert!(permits(Role::Controllers, action));
            assert!(permits(Role::Plain, action));
        }
        for action in &refused {
            assert!(!permits(Role::Controllers, action));
            assert!(permits(Role::Plain, action));
        }
    }

    #[test]
    fn only_the_screen_sends_screen_control_and_a_plain_connection_sends_no_input() {
        use MediaKind::*;
        for kind in [Input, HidInput] {
            assert!(datagram_allowed(Role::Controllers, false, kind));
            assert!(datagram_allowed(Role::Plain, true, kind));
            assert!(
                !datagram_allowed(Role::Plain, false, kind),
                "Status/Feature only"
            );
        }
        assert!(datagram_allowed(Role::Plain, true, Control));
        // The microphone is the playing device's alone.
        assert!(datagram_allowed(Role::Plain, true, Microphone));
        assert!(!datagram_allowed(Role::Plain, false, Microphone));
        assert!(!datagram_allowed(Role::Controllers, false, Microphone));
        assert!(!datagram_allowed(Role::Controllers, false, Control));
        for kind in [Video, Audio, Feedback, Parity, ControllerAudio] {
            assert!(!datagram_allowed(Role::Controllers, false, kind));
            assert!(!datagram_allowed(Role::Plain, true, kind));
        }
    }

    #[test]
    fn status_lists_the_capability_and_an_old_host_does_not() {
        assert!(supported(Some(&[CAPABILITY.to_owned()])));
        assert!(!supported(Some(&["feature_rpc".to_owned()])));
        assert!(!supported(None));
    }
}
