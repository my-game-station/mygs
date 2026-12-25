use myinput::rawhid::*;
use std::collections::BTreeMap;
fn descriptor() -> Vec<u8> {
    offer().descriptor
}
fn offer() -> DualSenseHidOffer {
    myinput::virtual_dualsense::synthetic_offer("ab".repeat(32), [2, 0, 0, 0, 0, 1])
}
#[test]
fn rejects_keyboard_mouse_and_report_budget_abuse() {
    assert_eq!(validate_descriptor(&descriptor()).unwrap().input_bytes, 64);
    let mut keyboard = descriptor();
    keyboard[3] = 6;
    assert!(validate_descriptor(&keyboard).is_err());
    let mut mouse = descriptor();
    mouse[3] = 2;
    assert!(validate_descriptor(&mouse).is_err());
    let mut embedded = descriptor();
    embedded.splice(6..6, [0x05, 7, 0x09, 4]);
    assert!(validate_descriptor(&embedded).is_err());
    let mut ranged = descriptor();
    ranged.splice(6..6, [0x05, 1, 0x19, 0, 0x29, 48]);
    assert!(validate_descriptor(&ranged).is_err());
    let mut oversized = descriptor();
    oversized[14] = 255;
    assert!(validate_descriptor(&oversized).is_err());
    assert!(validate_descriptor(&vec![0; 4097]).is_err());
}
#[test]
fn rejects_identity_features_and_malformed_raw_report() {
    let offer = offer();
    assert!(offer.validate().is_ok());
    let mut bad = offer.clone();
    bad.vendor = 0x1234;
    assert!(bad.validate().is_err());
    bad = offer.clone();
    bad.features.get_mut(&5).unwrap().pop();
    assert!(bad.validate().is_err());
    bad = offer.clone();
    bad.features.get_mut(&9).unwrap()[0] = 7;
    assert!(bad.validate().is_err());
    bad = offer.clone();
    bad.features.get_mut(&5).unwrap()[19..23].fill(0);
    assert!(bad.validate().is_err());
    assert!(validate_raw_input(&[0; 64]).is_err());
    let mut input = [0; 64];
    input[0] = 1;
    assert!(validate_raw_input(&input).is_ok());
    assert!(validate_raw_output(&[2; 65]).is_err());
    assert!(validate_raw_output(&[3; 48]).is_err());
}

#[test]
fn native_identity_excludes_session_nonce_but_includes_controller_features() {
    let first = offer();
    let mut resumed = first.clone();
    resumed.session_id = "cd".repeat(32);
    assert_eq!(
        first.identity_fingerprint().unwrap(),
        resumed.identity_fingerprint().unwrap()
    );
    resumed.features.get_mut(&9).unwrap()[6] ^= 1;
    assert_ne!(
        first.identity_fingerprint().unwrap(),
        resumed.identity_fingerprint().unwrap()
    );
}

#[test]
fn offer_json_preserves_feature_keys_bytes_and_identity() {
    let original = offer();
    let bytes = serde_json::to_vec(&original).unwrap();
    let decoded: DualSenseHidOffer = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(decoded.features, original.features);
    assert_eq!(decoded.descriptor, original.descriptor);
    assert_eq!(decoded.session_id, original.session_id);
    assert_eq!(
        decoded.identity_fingerprint().unwrap(),
        original.identity_fingerprint().unwrap()
    );
    assert_eq!(serde_json::to_vec(&decoded).unwrap(), bytes);
}

#[test]
fn offer_json_rejects_malformed_ambiguous_and_unbounded_features() {
    // Insert raw JSON to retain duplicate keys instead of losing them in Value.
    let mut base = offer();
    base.features.clear();
    let wire = serde_json::to_string(&base).unwrap();
    for features in [
        r#"{"5":[5],"5":[5]}"#.to_owned(),
        r#"{"5":[5],"05":[5]}"#.to_owned(),
        r#"{"05":[5]}"#.to_owned(),
        r#"{"+5":[5]}"#.to_owned(),
        r#"{"-1":[5]}"#.to_owned(),
        r#"{"0":[0]}"#.to_owned(),
        r#"{"256":[5]}"#.to_owned(),
        r#"{"1.0":[5]}"#.to_owned(),
        r#"{" 5":[5]}"#.to_owned(),
        r#"{"x":[5]}"#.to_owned(),
        r#"{"5":["5"]}"#.to_owned(),
        r#"{"5":[256]}"#.to_owned(),
        r#"{"5":[-1]}"#.to_owned(),
        r#"{"5":[5.0]}"#.to_owned(),
        r#"{"5":null}"#.to_owned(),
        r#"{"5":[5],"9":[9],"32":[32],"33":[33]}"#.to_owned(),
        format!(
            r#"{{"5":{}}}"#,
            serde_json::to_string(&vec![5; 65]).unwrap()
        ),
    ] {
        let malformed = wire.replace("\"features\":{}", &format!("\"features\":{features}"));
        assert!(
            serde_json::from_str::<DualSenseHidOffer>(&malformed).is_err(),
            "accepted invalid features {features}"
        );
    }
}

// Policy review fixture: data only. Never create UHID or submit a report.
fn input_usage_descriptor(page: u16, usage: u16) -> Vec<u8> {
    let mut data = vec![
        0x05,
        1,
        0x09,
        5,
        0xa1,
        1,
        0x06,
        page as u8,
        (page >> 8) as u8,
        0x85,
        1,
        0x75,
        8,
        0x95,
        63,
        0x0a,
        usage as u8,
        (usage >> 8) as u8,
        0x81,
        2,
        0x06,
        0,
        0xff,
    ];
    for (id, count, main) in [
        (2, 47, 0x91),
        (5, 40, 0xb1),
        (9, 19, 0xb1),
        (0x20, 63, 0xb1),
    ] {
        data.extend([0x85, id, 0x75, 8, 0x95, count, 0x09, 1, main, 2]);
    }
    data.push(0xc0);
    data
}
#[test]
fn rejects_unscoped_consumer_system_and_out_of_profile_button_fields() {
    // Consumer Volume Increment and Generic Desktop System Power Down.
    for (page, usage) in [
        (0x0c, 0xe9),
        (1, 0x80),
        (1, 0x81),
        (1, 0x8f),
        (9, 0),
        (9, 16),
        (9, 0x100),
        (0xff7f, 1),
    ] {
        let descriptor = input_usage_descriptor(page, usage);
        assert!(
            validate_descriptor(&descriptor).is_err(),
            "accepted page{page:x}/usage{usage:x}"
        );
        let mut malicious = offer();
        malicious.descriptor = descriptor;
        assert!(malicious.validate().is_err());
    }
}

// Independent shape assembled from USB-IF usage definitions and the documented
// six axes / hat / fifteen buttons / vendor fields of Sony CFI-ZCT1W USB reports.
fn canonical_gamepad_descriptor() -> Vec<u8> {
    let mut data = vec![0x05, 1, 0x09, 5, 0xa1, 1, 0x85, 1, 0x75, 8, 0x95, 6];
    for usage in 0x30..=0x35 {
        data.extend([0x09, usage]);
    }
    data.extend([0x81, 2]);
    data.extend([0x06, 0, 0xff, 0x09, 0x20, 0x95, 1, 0x81, 2]); // one vendor byte
    data.extend([0x05, 1, 0x09, 0x39, 0x75, 4, 0x95, 1, 0x81, 0x42]); // hat
    data.extend([0x05, 9, 0x19, 1, 0x29, 15, 0x75, 1, 0x95, 15, 0x81, 2]);
    data.extend([0x06, 0, 0xff, 0x09, 0x21, 0x75, 13, 0x95, 1, 0x81, 2]);
    data.extend([0x09, 0x22, 0x75, 8, 0x95, 52, 0x81, 2]);
    for (id, count, main) in [
        (2, 47, 0x91),
        (5, 40, 0xb1),
        (9, 19, 0xb1),
        (0x20, 63, 0xb1),
    ] {
        data.extend([0x85, id, 0x75, 8, 0x95, count, 0x09, 1, main, 2]);
    }
    data.push(0xc0);
    data
}
#[test]
fn preserves_canonical_axes_hat_fifteen_buttons_vendor_and_cached_features() {
    let mut good = offer();
    good.descriptor = canonical_gamepad_descriptor();
    let summary = good.validate().unwrap();
    let mut extended_vendor = descriptor();
    extended_vendor.splice(15..17, [0x0b, 0x20, 0, 0, 0xff]);
    assert!(validate_descriptor(&extended_vendor).is_ok());
    assert_eq!((summary.input_bytes, summary.output_bytes), (64, 48));
    assert_eq!(
        summary.feature_bytes,
        BTreeMap::from([(5, 41), (9, 20), (0x20, 64)])
    );
}
#[test]
fn rejects_extended_nested_and_ranged_policy_bypasses() {
    let mut extended = descriptor();
    // 32-bit Consumer usage while the global page remains vendor-defined.
    extended.splice(15..17, [0x0b, 0xe9, 0, 0x0c, 0]);
    assert!(validate_descriptor(&extended).is_err());
    let mut ranged = descriptor();
    ranged.splice(15..17, [0x1b, 0x80, 0, 1, 0, 0x2b, 0x8f, 0, 1, 0]);
    assert!(validate_descriptor(&ranged).is_err());
    let mut hole = descriptor();
    hole.splice(15..17, [0x1b, 0x30, 0, 1, 0, 0x2b, 0x39, 0, 1, 0]);
    assert!(
        validate_descriptor(&hole).is_err(),
        "range includes non-profile wheel/slider fields"
    );
    let mut nested = descriptor();
    nested.splice(6..6, [0x05, 1, 0x09, 0x80, 0xa1, 1, 0xc0]);
    assert!(validate_descriptor(&nested).is_err());
    let mut button_range = descriptor();
    button_range.splice(15..17, [0x05, 9, 0x19, 1, 0x29, 0xff]);
    assert!(validate_descriptor(&button_range).is_err());
    let mut relative = input_usage_descriptor(1, 0x30);
    let at = relative
        .windows(2)
        .position(|item| item == [0x81, 2])
        .unwrap();
    relative[at + 1] = 6;
    assert!(
        validate_descriptor(&relative).is_err(),
        "profile never permits relative pointer fields"
    );
}
