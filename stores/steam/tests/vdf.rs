#[path = "../../home_for_tests.rs"]
mod home_for_tests;

use mygs_store_steam::vdf::parse;

#[test]
fn reads_steam_keyvalues() {
    let doc = br#"
        // comment
        "AppState" { "appid" "620" "name" "Portal \"2\"" "UserConfig" { "language" "english" } }
    "#;
    let v = parse(doc).unwrap();
    assert_eq!(v["AppState"]["appid"], "620");
    assert_eq!(v["AppState"]["name"], "Portal \"2\"");
    assert_eq!(v["AppState"]["UserConfig"]["language"], "english");
}

#[test]
fn rejects_malformed() {
    let deep = format!("{}{}", "\"a\" {".repeat(18), "}".repeat(18));
    for bad in [
        &b"\"a\" \"1\" \"a\" \"2\""[..],
        b"\"a\" { \"b\" \"1\"",
        b"}",
        b"a \"1\"",
        b"\"a\" \"unterminated",
        deep.as_bytes(),
    ] {
        assert!(
            parse(bad).is_none(),
            "accepted {}",
            String::from_utf8_lossy(bad)
        );
    }
}
