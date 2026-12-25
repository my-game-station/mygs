//! The three slots of Valve's `ISteamClient` vtable that the stand-in answers, for
//! SteamClient017 to 023 (Itanium ABI: the object's first word points at slot 0;
//! `ISteamClient` has no virtual destructor). The numbers are the methods' positions in
//! Valve's public Steamworks API for each version: slots 0 to 18 are the same in all of
//! them, 018 inserts GetISteamGameSearch at 19 and appends GetISteamInput, 021 drops
//! GetISteamUnifiedMessages and GetISteamAppList, 022 drops GetISteamGameSearch and 023
//! drops GetISteamMusicRemote. Every other slot is forwarded whatever it is.

/// One `ISteamClient` version.
pub struct Layout {
    pub version: u32,
    /// GetISteamController.
    pub controller: usize,
    /// GetISteamInput, which 017 does not have.
    pub input: Option<usize>,
}

/// Slots the wrapper's table has. Past a version's last slot they still
/// forward, so a miscounted tail cannot read past our table.
pub const TABLE_SLOTS: usize = 48;

/// GetISteamGenericInterface, the same slot in every version here.
pub const GENERIC: usize = 12;

#[rustfmt::skip]
const LAYOUTS: [Layout; 7] = [
    Layout { version: 17, controller: 25, input: None },
    Layout { version: 18, controller: 26, input: Some(38) },
    Layout { version: 19, controller: 26, input: Some(38) },
    Layout { version: 20, controller: 26, input: Some(38) },
    Layout { version: 21, controller: 25, input: Some(36) },
    Layout { version: 22, controller: 24, input: Some(35) },
    Layout { version: 23, controller: 24, input: Some(34) },
];

pub fn layout(version: u32) -> Option<&'static Layout> {
    LAYOUTS.iter().find(|l| l.version == version)
}
