//! `ISteamController` (SteamController003 to 008): thin vtables over the SteamInput core
//! (input.rs). Method names and order checked against two public sources (Proton's
//! lsteamclient vtables and gbe_fork's SDK headers, 19 Dec 2026); 007 and 008 are the same.

/// 004 appends to 003, which is the first 17 slots.
const CONTROLLER_004: &[&str] = &[
    "Init",                         // 0
    "Shutdown",                     // 1
    "RunFrame",                     // 2
    "GetConnectedControllers",      // 3
    "ShowBindingPanel",             // 4
    "GetActionSetHandle",           // 5
    "ActivateActionSet",            // 6
    "GetCurrentActionSet",          // 7
    "GetDigitalActionHandle",       // 8
    "GetDigitalActionData",         // 9
    "GetDigitalActionOrigins",      // 10
    "GetAnalogActionHandle",        // 11
    "GetAnalogActionData",          // 12
    "GetAnalogActionOrigins",       // 13
    "StopAnalogActionMomentum",     // 14
    "TriggerHapticPulse",           // 15
    "TriggerRepeatedHapticPulse",   // 16
    "GetGamepadIndexForController", // 17
    "GetControllerForGamepadIndex", // 18
    "GetMotionData",                // 19
    "ShowDigitalActionOrigins",     // 20
    "ShowAnalogActionOrigins",      // 21
];

/// 005 inserts vibration and LED before 004's additions and appends origin strings.
const CONTROLLER_005: &[&str] = &[
    "Init",                         // 0
    "Shutdown",                     // 1
    "RunFrame",                     // 2
    "GetConnectedControllers",      // 3
    "ShowBindingPanel",             // 4
    "GetActionSetHandle",           // 5
    "ActivateActionSet",            // 6
    "GetCurrentActionSet",          // 7
    "GetDigitalActionHandle",       // 8
    "GetDigitalActionData",         // 9
    "GetDigitalActionOrigins",      // 10
    "GetAnalogActionHandle",        // 11
    "GetAnalogActionData",          // 12
    "GetAnalogActionOrigins",       // 13
    "StopAnalogActionMomentum",     // 14
    "TriggerHapticPulse",           // 15
    "TriggerRepeatedHapticPulse",   // 16
    "TriggerVibration",             // 17
    "SetLEDColor",                  // 18
    "GetGamepadIndexForController", // 19
    "GetControllerForGamepadIndex", // 20
    "GetMotionData",                // 21
    "ShowDigitalActionOrigins",     // 22
    "ShowAnalogActionOrigins",      // 23
    "GetStringForActionOrigin",     // 24
    "GetGlyphForActionOrigin",      // 25
];

/// 006 adds action set layers after the action sets.
const CONTROLLER_006: &[&str] = &[
    "Init",                         // 0
    "Shutdown",                     // 1
    "RunFrame",                     // 2
    "GetConnectedControllers",      // 3
    "ShowBindingPanel",             // 4
    "GetActionSetHandle",           // 5
    "ActivateActionSet",            // 6
    "GetCurrentActionSet",          // 7
    "ActivateActionSetLayer",       // 8
    "DeactivateActionSetLayer",     // 9
    "DeactivateAllActionSetLayers", // 10
    "GetActiveActionSetLayers",     // 11
    "GetDigitalActionHandle",       // 12
    "GetDigitalActionData",         // 13
    "GetDigitalActionOrigins",      // 14
    "GetAnalogActionHandle",        // 15
    "GetAnalogActionData",          // 16
    "GetAnalogActionOrigins",       // 17
    "StopAnalogActionMomentum",     // 18
    "TriggerHapticPulse",           // 19
    "TriggerRepeatedHapticPulse",   // 20
    "TriggerVibration",             // 21
    "SetLEDColor",                  // 22
    "GetGamepadIndexForController", // 23
    "GetControllerForGamepadIndex", // 24
    "GetMotionData",                // 25
    "ShowDigitalActionOrigins",     // 26
    "ShowAnalogActionOrigins",      // 27
    "GetStringForActionOrigin",     // 28
    "GetGlyphForActionOrigin",      // 29
    "GetInputTypeForHandle",        // 30
];

/// 007 and 008 take SteamInput001's order.
const CONTROLLER_008: &[&str] = &[
    "Init",                          // 0
    "Shutdown",                      // 1
    "RunFrame",                      // 2
    "GetConnectedControllers",       // 3
    "GetActionSetHandle",            // 4
    "ActivateActionSet",             // 5
    "GetCurrentActionSet",           // 6
    "ActivateActionSetLayer",        // 7
    "DeactivateActionSetLayer",      // 8
    "DeactivateAllActionSetLayers",  // 9
    "GetActiveActionSetLayers",      // 10
    "GetDigitalActionHandle",        // 11
    "GetDigitalActionData",          // 12
    "GetDigitalActionOrigins",       // 13
    "GetAnalogActionHandle",         // 14
    "GetAnalogActionData",           // 15
    "GetAnalogActionOrigins",        // 16
    "GetGlyphForActionOrigin",       // 17
    "GetStringForActionOrigin",      // 18
    "StopAnalogActionMomentum",      // 19
    "GetMotionData",                 // 20
    "TriggerHapticPulse",            // 21
    "TriggerRepeatedHapticPulse",    // 22
    "TriggerVibration",              // 23
    "SetLEDColor",                   // 24
    "ShowBindingPanel",              // 25
    "GetInputTypeForHandle",         // 26
    "GetControllerForGamepadIndex",  // 27
    "GetGamepadIndexForController",  // 28
    "GetStringForXboxOrigin",        // 29
    "GetGlyphForXboxOrigin",         // 30
    "GetActionOriginFromXboxOrigin", // 31
    "TranslateActionOrigin",         // 32
    "GetControllerBindingRevision",  // 33
];

/// SteamController `version`'s slots, or None for a version we do not declare.
pub fn controller_slots(version: u32) -> Option<&'static [&'static str]> {
    Some(match version {
        3 => &CONTROLLER_004[..17],
        4 => CONTROLLER_004,
        5 => CONTROLLER_005,
        6 => CONTROLLER_006,
        7 | 8 => CONTROLLER_008,
        _ => return None,
    })
}
