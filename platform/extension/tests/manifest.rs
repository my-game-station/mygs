use mygs_extension::manifest::{Manifest, Role, expand, safe_relative};

const KYTYPS5: &str = r#"
id = "kytyps5"
name = "KytyPS5"
version = "0.9.3"
license = "GPL-2.0"
protocol = 2
roles = ["emulator"]
adapter = "bin/kytyps5-adapter"

[assets]
icon = "assets/icon.png"
logo = "assets/logo.png"
badge = "assets/badge.svg"

[install.release]
asset = "kytyps5-{version}-linux-{arch}.tar.zst"
sha256_asset = "{asset}.sha256"

[install.source]
depends = ["cmake", "ninja"]
submodules = true
build = [["cmake", "-S", ".", "-B", "build"], ["cmake", "--build", "build"]]
stage = [["cmake", "--install", "build", "--prefix", "{stage}"]]
"#;

#[test]
fn parses_the_kytyps5_example() {
    let m = Manifest::parse(KYTYPS5).unwrap();
    assert_eq!(m.id, "kytyps5");
    assert_eq!(m.protocol, 2);
    assert!(m.install.source.as_ref().unwrap().submodules);
    assert_eq!(
        m.release_asset("x86_64").unwrap(),
        (
            "kytyps5-0.9.3-linux-x86_64.tar.zst".to_string(),
            "kytyps5-0.9.3-linux-x86_64.tar.zst.sha256".to_string()
        )
    );
}

fn with(from: &str, to: &str) -> String {
    assert!(KYTYPS5.contains(from), "fixture lacks {from}");
    KYTYPS5.replacen(from, to, 1)
}

fn store3(top: &str, tables: &str) -> String {
    with(
        "protocol = 2\nroles = [\"emulator\"]",
        "protocol = 3\nroles = [\"store\"]",
    )
    .replacen("[assets]", &format!("{top}[assets]"), 1)
        + tables
}

#[test]
fn environments_are_read_and_checked() {
    let envs = "environments = [\"connect\"]\n";
    let m = Manifest::parse(&store3(envs, "")).unwrap();
    assert_eq!(m.environments, ["connect"]);
    assert!(m.declares_environment("connect") && !m.declares_environment("other"));
    assert!(m.unknown_keys().is_empty());
    // `[[launcher_for]]` is gone; an older manifest with it still parses and reports it.
    let claim =
        "[[launcher_for]]\nrequirement = \"steam_shared_app:4099820\"\nenvironment = \"connect\"\n";
    let old = Manifest::parse(&store3(envs, claim)).unwrap();
    assert_eq!(old.unknown_keys(), vec!["launcher_for"]);
    for bad in [
        store3("environments = [\"Connect\"]\n", ""),
        store3("environments = [\"a\", \"a\"]\n", ""),
        store3("environments = [\"a\", \"b\", \"c\", \"d\", \"e\"]\n", ""),
        with(
            "roles = [\"emulator\"]",
            "roles = [\"emulator\"]\nenvironments = [\"connect\"]",
        ),
    ] {
        assert!(Manifest::parse(&bad).is_err(), "accepted:\n{bad}");
    }
}

#[test]
fn rejects_bad_fields() {
    for bad in [
        with("id = \"kytyps5\"", "id = \"Kyty PS5\""),
        with("version = \"0.9.3\"", "version = \"../1\""),
        with("protocol = 2", "protocol = 4"),
        with(
            "adapter = \"bin/kytyps5-adapter\"",
            "adapter = \"/usr/bin/x\"",
        ),
        with("adapter = \"bin/kytyps5-adapter\"", "adapter = \"../x\""),
        with(
            "adapter = \"bin/kytyps5-adapter\"",
            "adapter = \"bin/./kytyps5-adapter\"",
        ),
        with("icon = \"assets/icon.png\"", "icon = \"assets/icon.svg\""),
        with("logo = \"assets/logo.png\"", "logo = \"assets/logo.gif\""),
        with(
            "stage = [[\"cmake\", \"--install\", \"build\", \"--prefix\", \"{stage}\"]]",
            "stage = [[]]",
        ),
        with("{arch}.tar.zst\"", "{arch}-{user}.tar.zst\""),
        with(
            "asset = \"kytyps5-{version}-linux-{arch}.tar.zst\"",
            "asset = \"../x-{version}.tar.zst\"",
        ),
        with(
            "asset = \"kytyps5-{version}-linux-{arch}.tar.zst\"",
            "asset = \"a/b-{version}.tar.zst\"",
        ),
        with("version = \"0.9.3\"", "version = \".\""),
        with("version = \"0.9.3\"", "version = \"data\""),
        with("version = \"0.9.3\"", "version = \".staging-x\""),
        with("version = \"0.9.3\"", "version = \".current\""),
        with("version = \"0.9.3\"", "version = \"-1\""),
        with("id = \"kytyps5\"", "id = \"steam\""),
        with("id = \"kytyps5\"", "id = \"local\""),
    ] {
        assert!(Manifest::parse(&bad).is_err(), "accepted:\n{bad}");
    }
}

#[test]
fn release_asset_rejects_bad_names_and_arch() {
    let m = Manifest::parse(KYTYPS5).unwrap();
    assert!(m.release_asset("../x").is_none());
    assert!(m.release_asset("X86_64").is_none());
    assert!(m.release_asset("").is_none());
    assert!(m.release_asset("riscv64").is_none());
    assert!(m.release_asset("aarch64").is_some());
}

#[test]
fn name_limit_counts_characters() {
    let ok = with(
        "name = \"KytyPS5\"",
        &format!("name = \"{}\"", "é".repeat(64)),
    );
    assert!(Manifest::parse(&ok).is_ok());
    let long = with(
        "name = \"KytyPS5\"",
        &format!("name = \"{}\"", "é".repeat(65)),
    );
    assert!(Manifest::parse(&long).is_err());
}

#[test]
fn needs_an_install_method() {
    let only_meta = KYTYPS5.split("[install.release]").next().unwrap();
    assert!(Manifest::parse(only_meta).is_err());
}

#[test]
fn relative_paths_and_placeholders() {
    assert_eq!(
        safe_relative("bin/a").unwrap(),
        std::path::PathBuf::from("bin/a")
    );
    for bad in ["", "/a", "a/../b", "./a", "a//b", "bin/"] {
        assert!(safe_relative(bad).is_err(), "accepted {bad:?}");
    }
    assert_eq!(expand("x-{version}", &[("version", "1")]).unwrap(), "x-1");
    assert!(expand("x-{nope}", &[("version", "1")]).is_err());
    assert!(expand("x-{version", &[("version", "1")]).is_err());
}

#[test]
fn marker_named_versions_are_plain_folders_because_markers_are_dot_files() {
    for v in ["current", "previous", "last-build.log", "1.0.0+x"] {
        assert!(
            Manifest::parse(&with("version = \"0.9.3\"", &format!("version = \"{v}\""))).is_ok(),
            "{v}"
        );
    }
    assert!(Manifest::parse(&with("id = \"kytyps5\"", "id = \"steamer\"")).is_ok());
}

#[test]
fn release_asset_for_another_version() {
    let m = Manifest::parse(KYTYPS5).unwrap();
    assert_eq!(
        m.release_asset_for("0.8.0-testing.1", "x86_64").unwrap().0,
        "kytyps5-0.8.0-testing.1-linux-x86_64.tar.zst"
    );
    assert!(m.release_asset_for("../x", "x86_64").is_none());
    assert!(m.release_asset_for("data", "x86_64").is_none());
}

#[test]
fn roles_are_required_known_and_unique_for_protocol_2() {
    let m = Manifest::parse(KYTYPS5).unwrap();
    assert_eq!(m.roles(), vec![Role::Emulator]);
    let both = with(
        "roles = [\"emulator\"]",
        "roles = [\"launcher\", \"painter\", \"emulator\"]",
    );
    assert_eq!(
        Manifest::parse(&both).unwrap().roles(),
        vec![Role::Emulator, Role::Launcher]
    );
    for bad in [
        with("roles = [\"emulator\"]\n", ""),
        with("roles = [\"emulator\"]", "roles = []"),
        with("roles = [\"emulator\"]", "roles = [\"painter\"]"),
        with(
            "roles = [\"emulator\"]",
            "roles = [\"emulator\", \"emulator\"]",
        ),
    ] {
        assert!(Manifest::parse(&bad).is_err(), "accepted:\n{bad}");
    }
}

#[test]
fn a_protocol_3_manifest_with_role_store_is_usable() {
    let m = Manifest::parse(&with(
        "protocol = 2\nroles = [\"emulator\"]",
        "protocol = 3\nroles = [\"store\"]",
    ))
    .unwrap();
    assert_eq!((m.protocol, m.roles()), (3, vec![Role::Store]));
    assert!(m.usable());
    assert!(
        Manifest::parse(KYTYPS5).unwrap().usable(),
        "protocol 2 stays usable"
    );
    let digit = with(
        "protocol = 2\nroles = [\"emulator\"]",
        "protocol = 3\nroles = [\"store\"]",
    )
    .replacen("id = \"kytyps5\"", "id = \"2k-games\"", 1);
    assert!(
        Manifest::parse(&digit).is_err(),
        "a store id starts with a letter"
    );
    let p2_store = with("roles = [\"emulator\"]", "roles = [\"store\"]");
    assert!(
        Manifest::parse(&p2_store).is_err(),
        "the store type needs protocol 3"
    );
}

#[test]
fn roles_are_required_known_and_unique_for_protocol_3() {
    let p3 = |roles: &str| {
        with(
            "protocol = 2\nroles = [\"emulator\"]\n",
            &format!("protocol = 3\n{roles}"),
        )
    };
    let all = p3("roles = [\"launcher\", \"painter\", \"store\", \"emulator\"]\n");
    assert_eq!(
        Manifest::parse(&all).unwrap().roles(),
        vec![Role::Emulator, Role::Launcher, Role::Store]
    );
    for bad in [
        p3(""),
        p3("roles = []\n"),
        p3("roles = [\"painter\"]\n"),
        p3("roles = [\"store\", \"store\"]\n"),
    ] {
        assert!(Manifest::parse(&bad).is_err(), "accepted:\n{bad}");
    }
}

#[test]
fn a_protocol_1_manifest_still_parses() {
    let old = with("protocol = 2\nroles = [\"emulator\"]", "protocol = 1");
    let m = Manifest::parse(&old).unwrap();
    assert_eq!((m.protocol, m.roles()), (1, vec![]));
}

#[test]
fn unknown_keys_are_kept_and_named() {
    let text = with(
        "badge = \"assets/badge.svg\"",
        "badge = \"assets/badge.svg\"\nbanner = \"assets/b.png\"",
    )
    .replacen("name = \"KytyPS5\"", "name = \"KytyPS5\"\ncolour = 1", 1)
        + "[[channels]]\nid = \"stable\"\nname = \"Stable\"\nglow = true\n";
    let m = Manifest::parse(&text).unwrap();
    assert_eq!(
        m.unknown_keys(),
        vec!["assets.banner", "channels[0].glow", "colour"]
    );
}
