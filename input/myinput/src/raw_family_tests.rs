use super::*;
use crate::rawhid::{DualSenseBus, validate_descriptor_for, validate_raw_output};

const DS4_BT_INPUT: &[u8] = include_bytes!("../tests/fixtures/dualshock4/bt-input-00.bin");
const DS4_USB_INPUT: &[u8] = include_bytes!("../tests/fixtures/dualshock4/usb-input-00.bin");
const DS4_BT_CALIBRATION: &[u8] = include_bytes!("../tests/fixtures/dualshock4/bt-feature-05.bin");
const DS4_USB_CALIBRATION: &[u8] =
    include_bytes!("../tests/fixtures/dualshock4/usb-feature-02.bin");
const DS4_FIRMWARE: &[u8] = include_bytes!("../tests/fixtures/dualshock4/feature-a3.bin");
const DS4_USB_PAIRING: &[u8] = include_bytes!("../tests/fixtures/dualshock4/usb-feature-12.bin");
const DS_BT_INPUT: &[u8] = include_bytes!("../tests/fixtures/dualsense/bt-input-00.bin");
const DS_USB_DESCRIPTOR: &[u8] = include_bytes!("../tests/fixtures/dualsense/usb-descriptor.bin");

fn ds4_bt_features() -> BTreeMap<u8, Vec<u8>> {
    BTreeMap::from([
        (5, DS4_BT_CALIBRATION.to_vec()),
        (0xa3, DS4_FIRMWARE.to_vec()),
    ])
}
fn ds4_usb_features() -> BTreeMap<u8, Vec<u8>> {
    BTreeMap::from([
        (2, DS4_USB_CALIBRATION.to_vec()),
        (0x12, DS4_USB_PAIRING.to_vec()),
        (0xa3, DS4_FIRMWARE.to_vec()),
    ])
}

#[test]
fn every_family_is_found_by_its_identity_and_nothing_else() {
    for (product, name, kind, layout) in [
        (
            0x0ce6,
            "DualSense",
            ControllerType::Dualsense,
            Layout::DualSense,
        ),
        (
            0x0df2,
            "DualSense Edge",
            ControllerType::DualsenseEdge,
            Layout::DualSense,
        ),
        (
            0x05c4,
            "DualShock 4",
            ControllerType::Dualshock4,
            Layout::DualShock4,
        ),
        (
            0x09cc,
            "DualShock 4",
            ControllerType::Dualshock4,
            Layout::DualShock4,
        ),
    ] {
        let found = family(0x054c, product).unwrap();
        assert_eq!((found.name, found.kind, found.layout), (name, kind, layout));
    }
    assert!(
        family(0x054c, 0x0ba0).is_none(),
        "the DualShock 4 dongle is not relayed"
    );
    assert!(family(0x045e, 0x0b12).is_none());
    // Audio stays the DualSense's own.
    assert!(family(0x054c, 0x0ce6).unwrap().audio());
    assert!(!family(0x054c, 0x0df2).unwrap().audio());
    assert!(!family(0x054c, 0x09cc).unwrap().audio());
}

#[test]
fn uevents_name_the_family_and_bus() {
    let pad = |id: &str| uevent_pad(&format!("DRIVER=playstation\nHID_ID={id}\n"));
    let (f, product, bt) = pad("0005:0000054C:000009CC").unwrap();
    assert_eq!((f.layout, product, bt), (Layout::DualShock4, 0x09cc, true));
    let (f, product, bt) = pad("0003:0000054c:00000df2").unwrap();
    assert_eq!(
        (f.kind, product, bt),
        (ControllerType::DualsenseEdge, 0x0df2, false)
    );
    assert!(
        pad("0004:0000054C:00000CE6").is_none(),
        "neither USB nor Bluetooth"
    );
    assert!(pad("0003:0000054C:00000BA0").is_none());
    assert!(pad("garbage").is_none());
}

#[test]
fn report_sizes_follow_the_layout() {
    for layout in [Layout::DualSense, Layout::DualShock4] {
        let neutral = layout.neutral_output();
        layout.validate_output(&neutral).unwrap();
        assert_eq!(Layout::of_output(&neutral), Some(layout));
        validate_raw_output(&neutral).unwrap();
        let other = if layout == Layout::DualSense {
            Layout::DualShock4
        } else {
            Layout::DualSense
        };
        assert!(other.validate_output(&neutral).is_err());
        assert_eq!(layout.neutral_input().len(), INPUT_LEN);
        assert_eq!(layout.neutral_input()[0], 1);
        let mut long = neutral.clone();
        long.resize(65, 0);
        assert!(layout.validate_output(&long).is_err());
        // The descriptor a Bluetooth pad's host device is made with has the same shape.
        let summary = validate_descriptor_for(layout.usb_descriptor(), layout).unwrap();
        assert_eq!(summary.input_bytes, INPUT_LEN);
        assert!(layout.output_lens().contains(&summary.output_bytes));
        for &(id, length) in layout.features() {
            assert_eq!(summary.feature_bytes.get(&id), Some(&length));
        }
    }
    assert!(
        validate_descriptor_for(Layout::DualShock4.usb_descriptor(), Layout::DualSense).is_err()
    );
    assert!(validate_descriptor_for(DS_USB_DESCRIPTOR, Layout::DualShock4).is_err());
    assert_eq!(Layout::DualShock4.neutral_input()[5], 8, "hat released");
    assert_eq!(Layout::DualSense.neutral_input()[8], 8, "hat released");
}

#[test]
fn dualshock4_bluetooth_input_is_the_usb_report() {
    let usb = Layout::DualShock4.bt_input_to_usb(DS4_BT_INPUT).unwrap();
    assert_eq!(usb.as_slice(), DS4_USB_INPUT);
    assert_eq!(
        usb[33], 3,
        "four Bluetooth touch reports become the USB three"
    );
    let mut bad = DS4_BT_INPUT.to_vec();
    bad[20] ^= 1;
    assert!(Layout::DualShock4.bt_input_to_usb(&bad).is_none());
    assert!(
        Layout::DualShock4
            .bt_input_to_usb(&DS4_BT_INPUT[..77])
            .is_none()
    );
    // A DualSense report is not a DualShock 4 one, and the reverse.
    assert!(Layout::DualShock4.bt_input_to_usb(DS_BT_INPUT).is_none());
    assert!(Layout::DualSense.bt_input_to_usb(DS4_BT_INPUT).is_none());
    // The DualSense and its Edge share the recorded conversion.
    let edge = family(0x054c, 0x0df2).unwrap().layout;
    assert_eq!(
        edge.bt_input_to_usb(DS_BT_INPUT),
        crate::dualsense_bt::input_to_usb(DS_BT_INPUT)
    );
}

#[test]
fn dualshock4_output_is_framed_for_bluetooth() {
    let mut usb = Layout::DualShock4.neutral_output();
    usb[1] = 0x03;
    usb[4..9].copy_from_slice(&[10, 200, 0x11, 0x22, 0x33]);
    let bt = Layout::DualShock4.usb_output_to_bt(&usb, 7).unwrap();
    assert_eq!(bt.len(), 78);
    assert_eq!(bt[..3], [0x11, 0xc0, 0]);
    assert_eq!(bt[3..13], usb[1..11]);
    assert!(bt[13..74].iter().all(|b| *b == 0));
    assert_eq!(bt[74..], crc(0xa2, &bt[..74]).to_le_bytes());
    assert!(
        Layout::DualShock4
            .usb_output_to_bt(&Layout::DualSense.neutral_output(), 0)
            .is_err()
    );
    let ds = Layout::DualSense
        .usb_output_to_bt(&Layout::DualSense.neutral_output(), 3)
        .unwrap();
    assert_eq!(ds[..2], [0x31, 0x30]);
}

#[test]
fn dualshock4_bluetooth_features_become_the_usb_ones() {
    let usb = Layout::DualShock4
        .bt_features_to_usb(ds4_bt_features(), Some([2, 0, 0, 0, 0, 1]))
        .unwrap();
    assert_eq!(usb, ds4_usb_features());
    assert_eq!(
        Layout::DualShock4.address(&usb),
        Layout::DualShock4.address(&ds4_usb_features())
    );
    let mut corrupt = ds4_bt_features();
    corrupt.get_mut(&5).unwrap()[9] ^= 1;
    assert!(
        Layout::DualShock4
            .bt_features_to_usb(corrupt, Some([2, 0, 0, 0, 0, 1]))
            .is_err()
    );
    assert!(
        Layout::DualShock4
            .bt_features_to_usb(ds4_bt_features(), None)
            .is_err(),
        "no address, no offer"
    );
    assert_eq!(parse_address("02:00:00:00:00:01"), Some([2, 0, 0, 0, 0, 1]));
    assert_eq!(parse_address("02:00:00:00:00"), None);
    assert_eq!(parse_address("02:00:00:00:00:01:03"), None);
    assert_eq!(parse_address("serial"), None);
}

/// A DualShock 4 makes the same offer on both buses, and that offer validates.
#[test]
fn dualshock4_offers_validate_on_both_buses() {
    let offer = |product: u16, bus: DualSenseBus| {
        let (descriptor, features) = match bus {
            DualSenseBus::Usb => (
                Layout::DualShock4.usb_descriptor().to_vec(),
                ds4_usb_features(),
            ),
            DualSenseBus::Bluetooth => (vec![0x05, 1], ds4_bt_features()),
        };
        crate::rawhid::DualSenseHidOffer {
            session_id: "ab".repeat(32),
            vendor: 0x054c,
            product,
            usb_version: 0x100,
            descriptor,
            features: match bus {
                DualSenseBus::Usb => features,
                DualSenseBus::Bluetooth => Layout::DualShock4
                    .bt_features_to_usb(features, Some([2, 0, 0, 0, 0, 1]))
                    .unwrap(),
            },
        }
    };
    let usb = offer(0x09cc, DualSenseBus::Usb);
    usb.validate().unwrap();
    assert_eq!(usb.family().unwrap().kind, ControllerType::Dualshock4);
    assert_eq!(usb.address(), Some(&[1u8, 0, 0, 0, 0, 2][..]));
    let mut bt = offer(0x09cc, DualSenseBus::Bluetooth);
    bt.descriptor = Layout::DualShock4.usb_descriptor().to_vec();
    assert_eq!(bt, usb);
    // The same reports under another identity are refused.
    let mut dualsense = usb.clone();
    dualsense.product = 0x0ce6;
    assert!(dualsense.validate().is_err());
    let mut other = usb;
    other.product = 0x0ba0;
    assert!(other.validate().is_err());
}

#[test]
fn raw_feedback_carries_each_layouts_output_report() {
    for layout in [Layout::DualSense, Layout::DualShock4] {
        let report = layout.neutral_output();
        assert!(crate::Feedback::RawHid { report }.validate().is_ok());
    }
    for report in [vec![5; 48], vec![2; 32], vec![1; 64]] {
        assert!(crate::Feedback::RawHid { report }.validate().is_err());
    }
}

#[test]
fn dualshock4_neutral_and_untouched_input_release_every_contact() {
    let neutral = Layout::DualShock4.neutral_input();
    let mut touching = DS4_USB_INPUT.to_vec();
    touching[33] = 2;
    touching[35] = 0x05; // contact 0 down
    let relayed = Layout::DualShock4.relay_input(&touching, false);
    for report in [&neutral[..], &relayed[..]] {
        assert_eq!(report[33], 1, "one sample the driver reads");
        assert!(TOUCH_CONTACTS.iter().all(|&c| report[c] == 0x80));
    }
}

#[test]
fn a_raw_offer_plays_typed_unless_the_game_gets_its_own_family() {
    use crate::arrival::EmulatorKind as E;
    let offer = |product| {
        let mut offer = crate::virtual_dualsense::synthetic_offer("ab".repeat(32), [1; 6]);
        offer.product = product;
        offer
    };
    let (dualsense, edge, ds4) = (offer(0x0ce6), offer(0x0df2), offer(0x09cc));
    let plan = vec!["dualsense".to_string()];
    let list = [E::Xbox360, E::Xbox];
    // The game's type, or Automatic through its list, gives a DualSense another kind.
    assert!(raw_refused(&[], None, &list, &dualsense));
    assert!(!raw_refused(
        &[],
        None,
        &[E::Xbox, E::Dualsense],
        &dualsense
    ));
    assert!(!raw_refused(&[], None, &[], &dualsense));
    assert!(raw_refused(&[], Some(E::Xbox), &[], &dualsense));
    assert!(!raw_refused(&plan, None, &list, &dualsense));
    // An Edge plays raw wherever a DualSense does.
    assert!(!raw_refused(&[], Some(E::Dualsense), &[], &edge));
    assert!(!raw_refused(&plan, None, &[], &edge));
    assert!(raw_refused(&[], Some(E::Dualshock4), &[], &edge));
    // A DualShock 4 needs its own kind: Automatic, no plan, and a list that has it.
    assert!(!raw_refused(&[], None, &[], &ds4));
    assert!(!raw_refused(&[], Some(E::Dualshock4), &[], &ds4));
    assert!(raw_refused(&[], Some(E::Dualsense), &[], &ds4));
    assert!(raw_refused(&plan, None, &[], &ds4));
    assert!(raw_refused(&[], None, &[E::Dualsense, E::Xbox], &ds4));
    assert!(!raw_refused(&[], None, &[E::Xbox, E::Dualshock4], &ds4));
}

#[test]
fn switch_pro_plan_uses_typed_input_for_dualsense_and_edge() {
    use crate::arrival::EmulatorKind as E;
    let plan = ["switch_pro".into()];
    let mut offer = crate::virtual_dualsense::synthetic_offer("ab".repeat(32), [1; 6]);
    for product in [0x0ce6, 0x0df2] {
        offer.product = product;
        assert!(raw_refused(&plan, None, &[], &offer));
        assert!(!raw_refused(&plan, Some(E::Dualsense), &[], &offer));
    }
}

#[test]
fn a_listed_edge_can_play_raw() {
    use crate::arrival::EmulatorKind as E;
    let mut edge = crate::virtual_dualsense::synthetic_offer("ab".repeat(32), [1; 6]);
    edge.product = 0x0df2;
    assert!(!raw_refused(&[], None, &[E::Xbox, E::DualsenseEdge], &edge));
}

#[test]
fn raw_dualsense_and_edge_follow_the_emulator_plan() {
    use crate::arrival::EmulatorKind as E;
    let mut offer = crate::virtual_dualsense::synthetic_offer("ab".repeat(32), [1; 6]);
    for product in [0x0ce6, 0x0df2] {
        offer.product = product;
        let generic = ["generic".into()];
        let dualsense = ["dualsense".into()];
        assert!(raw_refused(&generic, None, &[], &offer));
        assert!(!raw_refused(&dualsense, None, &[], &offer));
        assert!(!raw_refused(&generic, Some(E::Dualsense), &[], &offer));
        assert!(raw_refused(&dualsense, Some(E::Xbox), &[], &offer));
        assert!(raw_refused(&["unknown".into()], None, &[], &offer));
    }
}
