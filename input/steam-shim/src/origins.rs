//! Steam Input's numbers as we declare them from Valve's public docs: input types, action
//! origins per pad family, and the pad controls of Steam's standard gamepad template.

use crate::pads::PadFamily;
use myinput::ControllerState;

/// `ESteamInputType`.
pub fn input_type(family: PadFamily) -> i32 {
    match family {
        PadFamily::Xbox360 => 2,
        PadFamily::Xbox => 3,
        PadFamily::Generic => 4,
        PadFamily::DualShock4 => 5,
        PadFamily::SwitchPro => 10,
        PadFamily::DualSense | PadFamily::DualSenseEdge => 13,
    }
}

/// The family Steam reports for an `ESteamInputType`, for `TranslateActionOrigin`.
pub fn family_of_type(kind: i32) -> Option<PadFamily> {
    Some(match kind {
        2 => PadFamily::Xbox360,
        3 => PadFamily::Xbox,
        4 => PadFamily::Generic,
        5 => PadFamily::DualShock4,
        10 => PadFamily::SwitchPro,
        13 => PadFamily::DualSense,
        _ => return None,
    })
}

/// A pad control. The first 28 are in `EXboxOrigin` order, so `Control(n)` is Xbox origin n.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Control(pub u8);

impl Control {
    pub const SOUTH: Self = Self(0);
    pub const EAST: Self = Self(1);
    pub const WEST: Self = Self(2);
    pub const NORTH: Self = Self(3);
    pub const LEFT_BUMPER: Self = Self(4);
    pub const RIGHT_BUMPER: Self = Self(5);
    pub const MENU: Self = Self(6);
    pub const VIEW: Self = Self(7);
    pub const LEFT_TRIGGER: Self = Self(8);
    pub const RIGHT_TRIGGER: Self = Self(10);
    pub const LEFT_STICK: Self = Self(12);
    pub const LEFT_STICK_CLICK: Self = Self(13);
    pub const RIGHT_STICK: Self = Self(18);
    pub const RIGHT_STICK_CLICK: Self = Self(19);
    pub const DPAD_NORTH: Self = Self(24);
    pub const DPAD_SOUTH: Self = Self(25);
    pub const DPAD_WEST: Self = Self(26);
    pub const DPAD_EAST: Self = Self(27);
    pub const DPAD: Self = Self(28);
    const COUNT: u8 = 29;

    /// Pressed, for a digital action bound to this control.
    pub fn pressed(self, s: &ControllerState) -> bool {
        let bit = |b: u32| s.buttons & (1 << b) != 0;
        // Stick directions as Steam's template reads them: past half way.
        let dir = |v: f32| v > 0.5;
        match self.0 {
            0..=3 => bit(u32::from(self.0)),
            4 => bit(4),
            5 => bit(5),
            6 => bit(7),
            7 => bit(6),
            8 | 9 => bit(11) || s.triggers[0] > 0.5,
            10 | 11 => bit(12) || s.triggers[1] > 0.5,
            13 => bit(9),
            19 => bit(10),
            14 => dir(-s.left_stick[1]),
            15 => dir(s.left_stick[1]),
            16 => dir(-s.left_stick[0]),
            17 => dir(s.left_stick[0]),
            20 => dir(-s.right_stick[1]),
            21 => dir(s.right_stick[1]),
            22 => dir(-s.right_stick[0]),
            23 => dir(s.right_stick[0]),
            24 => s.dpad[1] < 0,
            25 => s.dpad[1] > 0,
            26 => s.dpad[0] < 0,
            27 => s.dpad[0] > 0,
            _ => false,
        }
    }

    /// `(EInputSourceMode, x, y)` for an analog action bound to this control, y up.
    pub fn analog(self, s: &ControllerState) -> Option<(i32, f32, f32)> {
        const DPAD: i32 = 1;
        const JOYSTICK_MOVE: i32 = 6;
        const TRIGGER: i32 = 10;
        Some(match self {
            Self::LEFT_STICK => (JOYSTICK_MOVE, s.left_stick[0], -s.left_stick[1]),
            Self::RIGHT_STICK => (JOYSTICK_MOVE, s.right_stick[0], -s.right_stick[1]),
            Self::LEFT_TRIGGER => (TRIGGER, s.triggers[0], 0.),
            Self::RIGHT_TRIGGER => (TRIGGER, s.triggers[1], 0.),
            Self::DPAD => (DPAD, f32::from(s.dpad[0]), -f32::from(s.dpad[1])),
            _ => return None,
        })
    }

    /// The `EInputActionOrigin` of this control on a pad of `family`.
    pub fn origin(self, family: PadFamily) -> u32 {
        let i = u32::from(self.0);
        // The d-pad as one analog source.
        let dpad_move = |o: u32| if self == Self::DPAD { Some(o) } else { None };
        match family {
            PadFamily::Xbox => dpad_move(142).unwrap_or(114 + i),
            PadFamily::Xbox360 | PadFamily::Generic => dpad_move(181).unwrap_or(153 + i),
            PadFamily::DualShock4 => dpad_move(103).unwrap_or(playstation(i, 50, 79)),
            PadFamily::DualSense | PadFamily::DualSenseEdge => {
                dpad_move(312).unwrap_or(playstation(i, 258, 288))
            }
            // By position: the south button is Switch B, the west button Y.
            PadFamily::SwitchPro => dpad_move(225).unwrap_or(match i {
                0 => 193,
                1 => 192,
                2 => 195,
                3 => 194,
                4..=7 => 192 + i,
                _ => 193 + i, // after Capture
            }),
        }
    }

    /// The control an origin of any family names, for translating between families.
    pub fn from_origin(origin: u32) -> Option<Self> {
        const FAMILIES: [PadFamily; 5] = [
            PadFamily::Xbox,
            PadFamily::Xbox360,
            PadFamily::DualShock4,
            PadFamily::DualSense,
            PadFamily::SwitchPro,
        ];
        (0..Self::COUNT)
            .map(Self)
            .find(|c| FAMILIES.iter().any(|&f| c.origin(f) == origin))
    }
}

/// PlayStation origins: Cross, Circle, Triangle, Square, then L1, R1, Options, Share at
/// `face`; triggers, sticks and d-pad from `triggers`.
fn playstation(i: u32, face: u32, triggers: u32) -> u32 {
    match i {
        0 => face,
        1 => face + 1,
        2 => face + 3,
        3 => face + 2,
        4..=7 => face + i,
        _ => triggers + i - 8,
    }
}

/// The control a template action name reads. `loose` also takes short names (`a`, `lb`,
/// `start`): only for a game with no manifest, so a game action named `a` is never captured.
pub fn template_control(name: &str, loose: bool) -> Option<Control> {
    let name = name.to_ascii_lowercase();
    let strict = match name.as_str() {
        "button_a" => Control::SOUTH,
        "button_b" => Control::EAST,
        "button_x" => Control::WEST,
        "button_y" => Control::NORTH,
        "left_bumper" => Control::LEFT_BUMPER,
        "right_bumper" => Control::RIGHT_BUMPER,
        // Valve's names: escape is Start, menu is Back.
        "button_escape" => Control::MENU,
        "button_menu" => Control::VIEW,
        "left_trigger" => Control::LEFT_TRIGGER,
        "right_trigger" => Control::RIGHT_TRIGGER,
        "joystick" | "left_stick" => Control::LEFT_STICK,
        "right_joystick" | "right_stick" => Control::RIGHT_STICK,
        "left_stick_click" => Control::LEFT_STICK_CLICK,
        "right_stick_click" => Control::RIGHT_STICK_CLICK,
        "dpad_north" | "dpad_up" => Control::DPAD_NORTH,
        "dpad_south" | "dpad_down" => Control::DPAD_SOUTH,
        "dpad_west" | "dpad_left" => Control::DPAD_WEST,
        "dpad_east" | "dpad_right" => Control::DPAD_EAST,
        "dpad" => Control::DPAD,
        _ if loose => match name.as_str() {
            "a" => Control::SOUTH,
            "b" => Control::EAST,
            "x" => Control::WEST,
            "y" => Control::NORTH,
            "lb" => Control::LEFT_BUMPER,
            "rb" => Control::RIGHT_BUMPER,
            "start" => Control::MENU,
            "select" | "back" => Control::VIEW,
            "lt" => Control::LEFT_TRIGGER,
            "rt" => Control::RIGHT_TRIGGER,
            "ls" => Control::LEFT_STICK_CLICK,
            "rs" => Control::RIGHT_STICK_CLICK,
            _ => return None,
        },
        _ => return None,
    };
    Some(strict)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origins_follow_the_published_numbers() {
        // Values from Steamworks.NET's EInputActionOrigin and gbe_fork's isteaminput.h.
        assert_eq!(Control::SOUTH.origin(PadFamily::Xbox), 114);
        assert_eq!(Control::DPAD_EAST.origin(PadFamily::Xbox), 141);
        assert_eq!(Control::DPAD.origin(PadFamily::Xbox), 142);
        assert_eq!(Control::SOUTH.origin(PadFamily::Xbox360), 153);
        assert_eq!(Control::VIEW.origin(PadFamily::Xbox360), 160);
        assert_eq!(Control::DPAD.origin(PadFamily::Xbox360), 181);
        assert_eq!(Control::DPAD.origin(PadFamily::DualShock4), 103);
        assert_eq!(Control::DPAD.origin(PadFamily::DualSense), 312);
        assert_eq!(Control::WEST.origin(PadFamily::DualShock4), 53);
        assert_eq!(Control::LEFT_TRIGGER.origin(PadFamily::DualShock4), 79);
        assert_eq!(Control::DPAD_EAST.origin(PadFamily::DualShock4), 98);
        assert_eq!(Control::SOUTH.origin(PadFamily::DualSense), 258);
        assert_eq!(Control::VIEW.origin(PadFamily::DualSenseEdge), 265);
        assert_eq!(Control::DPAD_EAST.origin(PadFamily::DualSense), 307);
        assert_eq!(Control::EAST.origin(PadFamily::SwitchPro), 192, "Switch A");
        assert_eq!(Control::SOUTH.origin(PadFamily::SwitchPro), 193, "Switch B");
        assert_eq!(Control::MENU.origin(PadFamily::SwitchPro), 198, "Plus");
        assert_eq!(Control::VIEW.origin(PadFamily::SwitchPro), 199, "Minus");
        assert_eq!(Control::LEFT_TRIGGER.origin(PadFamily::SwitchPro), 201);
        assert_eq!(Control::DPAD_NORTH.origin(PadFamily::SwitchPro), 217);
        assert_eq!(Control::DPAD_EAST.origin(PadFamily::SwitchPro), 220);
        assert_eq!(Control::DPAD.origin(PadFamily::SwitchPro), 225);
        assert_eq!(Control::from_origin(53), Some(Control::WEST));
        assert_eq!(Control::from_origin(312), Some(Control::DPAD));
        assert_eq!(Control::from_origin(1), None);
    }

    #[test]
    fn escape_is_start_and_menu_is_back() {
        for (name, loose, control, bit) in [
            ("button_escape", false, Control::MENU, 7),
            ("start", true, Control::MENU, 7),
            ("button_menu", false, Control::VIEW, 6),
            ("back", true, Control::VIEW, 6),
            ("select", true, Control::VIEW, 6),
        ] {
            assert_eq!(template_control(name, loose), Some(control), "{name}");
            let state = ControllerState {
                buttons: 1 << bit,
                ..ControllerState::default()
            };
            assert!(control.pressed(&state), "{name}");
        }
    }
}
