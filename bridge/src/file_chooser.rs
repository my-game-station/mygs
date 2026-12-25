//! Blocking XDG desktop portal file selection. Call from a blocking worker.
use anyhow::{Context, Result, bail, ensure};
use std::{collections::HashMap, os::unix::ffi::OsStringExt, path::PathBuf, time::Duration};
use zbus::{
    blocking::{MessageIterator, connection::Builder},
    zvariant::{OwnedObjectPath, OwnedValue, Value},
};

const PORTAL: &str = "org.freedesktop.portal.Desktop";
const REQUEST: &str = "org.freedesktop.portal.Request";
const DESKTOP: &str = "/org/freedesktop/portal/desktop";
const UNAVAILABLE: &str = "file_picker_unavailable";
const INVALID: &str = "file_picker_invalid_path";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pick {
    /// A file; with `extensions` (no dot) the dialog filters by them and offers `all_files`.
    Open {
        extensions: Vec<String>,
        all_files: String,
    },
    Folder,
    Save {
        name: &'static str,
        json: bool,
    },
}

fn handle_path(unique: &str, token: &str) -> String {
    let sender = unique.trim_start_matches(':').replace('.', "_");
    format!("{DESKTOP}/request/{sender}/{token}")
}

fn file_uri_to_path(uri: &str) -> Option<PathBuf> {
    let path = uri.strip_prefix("file://")?;
    if !path.starts_with('/') || path.contains(['?', '#']) {
        return None;
    }
    let mut bytes = path.bytes();
    let mut out = Vec::with_capacity(path.len());
    while let Some(byte) = bytes.next() {
        let decoded = if byte == b'%' {
            let mut digit = || char::from(bytes.next()?).to_digit(16);
            (digit()? * 16 + digit()?) as u8
        } else {
            byte
        };
        if decoded == 0 {
            return None;
        }
        out.push(decoded);
    }
    Some(std::ffi::OsString::from_vec(out).into())
}

/// Portal patterns are case-sensitive: `iso` becomes `*.[iI][sS][oO]`.
fn pattern(extension: &str) -> String {
    let letters = extension.chars().map(|c| {
        if c.is_ascii_alphabetic() {
            format!("[{}{}]", c.to_ascii_lowercase(), c.to_ascii_uppercase())
        } else {
            c.to_string()
        }
    });
    format!("*.{}", letters.collect::<String>())
}

fn options(kind: Pick, token: &str) -> (&'static str, HashMap<&'static str, Value<'_>>) {
    let mut options = HashMap::from([
        ("handle_token", Value::from(token)),
        ("modal", Value::from(true)),
    ]);
    let method = match kind {
        Pick::Open {
            extensions,
            all_files,
        } => {
            if !extensions.is_empty() {
                let name = extensions
                    .iter()
                    .map(|e| format!(".{e}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                let patterns = extensions.iter().map(|e| (0u32, pattern(e))).collect();
                options.insert(
                    "filters",
                    Value::from(vec![
                        (name, patterns),
                        (all_files, vec![(0u32, "*".into())]),
                    ]),
                );
            }
            "OpenFile"
        }
        Pick::Folder => {
            options.insert("directory", Value::from(true));
            "OpenFile"
        }
        Pick::Save { name, json } => {
            options.insert("current_name", Value::from(name));
            if json {
                options.insert(
                    "filters",
                    Value::from(vec![("JSON", vec![(0u32, "*.json")])]),
                );
            }
            "SaveFile"
        }
    };
    (method, options)
}

type Response = (u32, HashMap<String, OwnedValue>);

fn request(kind: Pick, title: &str) -> Result<Response> {
    let bus = Builder::session()?
        .method_timeout(Duration::from_secs(5))
        .build()?;
    let token = format!("mygs_{}", uuid::Uuid::new_v4().simple());
    let path = handle_path(
        bus.unique_name().context("no session bus name")?.as_str(),
        &token,
    );
    // Subscribe first: a fast backend can answer before the method returns. The portal leaving
    // the bus ends the wait: a dead one never answers.
    let dbus = zbus::blocking::fdo::DBusProxy::new(&bus)?;
    dbus.add_match_rule(
        zbus::MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .sender(PORTAL)?
            .interface(REQUEST)?
            .member("Response")?
            .path(path.as_str())?
            .build(),
    )?;
    dbus.add_match_rule(
        zbus::MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .sender("org.freedesktop.DBus")?
            .member("NameOwnerChanged")?
            .add_arg(PORTAL)?
            .build(),
    )?;
    let messages = MessageIterator::from(&bus);
    let (method, options) = options(kind, &token);
    // Shortcut: no parent handle yet, so the dialog is independent of the window.
    let handle: OwnedObjectPath = bus
        .call_method(
            Some(PORTAL),
            DESKTOP,
            Some("org.freedesktop.portal.FileChooser"),
            method,
            &("", title, options),
        )?
        .body()
        .deserialize()?;
    ensure!(handle.as_str() == path, "unexpected portal request handle");
    // Shortcut: no timeout while the user is choosing.
    for message in messages {
        if let Some(response) = answer(&message?, &path)? {
            return Ok(response);
        }
    }
    bail!("portal disconnected")
}

/// The dialog's answer; an error when the portal left the bus, nothing for another message.
fn answer(message: &zbus::Message, path: &str) -> Result<Option<Response>> {
    let header = message.header();
    let is = |interface: &str, member: &str| {
        header.interface().is_some_and(|i| i.as_str() == interface)
            && header.member().is_some_and(|m| m.as_str() == member)
    };
    if is(REQUEST, "Response") && header.path().is_some_and(|p| p.as_str() == path) {
        return Ok(Some(message.body().deserialize()?));
    }
    if is("org.freedesktop.DBus", "NameOwnerChanged") {
        let (name, _, owner): (String, String, String) = message.body().deserialize()?;
        ensure!(name != PORTAL || !owner.is_empty(), "the portal stopped");
    }
    Ok(None)
}

fn selected((code, mut fields): Response) -> Result<Option<PathBuf>, &'static str> {
    match code {
        0 => fields
            .remove("uris")
            .and_then(|v| Vec::<String>::try_from(v).ok())
            .and_then(|uris| file_uri_to_path(uris.first()?))
            .map(Some)
            .ok_or(INVALID),
        1 => Ok(None),
        _ => {
            mygs_library::log::line("portal", &format!("FileChooser response {code}"));
            Err(UNAVAILABLE)
        }
    }
}

/// Shortcut: a session without a FileChooser backend reports unavailable.
pub fn pick(kind: Pick, title: &str) -> Result<Option<PathBuf>, &'static str> {
    selected(request(kind, title).map_err(|error| {
        mygs_library::log::line("portal", &format!("FileChooser failed: {error:#}"));
        UNAVAILABLE
    })?)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn file_uri_decodes_spaces_and_utf8() {
        assert_eq!(
            file_uri_to_path("file:///a%20b/%C3%A9+%23"),
            Some("/a b/é+#".into())
        );
        assert_eq!(
            file_uri_to_path("file:///%FF")
                .unwrap()
                .as_os_str()
                .as_encoded_bytes(),
            b"/\xff"
        );
    }

    #[test]
    fn non_file_and_malformed_uris_are_refused() {
        for uri in [
            "https://example.org",
            "file://host/path",
            "relative",
            "file://relative",
            "file:///%G1",
            "file:///x%",
            "file:///%00",
        ] {
            assert!(file_uri_to_path(uri).is_none());
        }
    }

    #[test]
    fn predicted_handle_path_matches_portal_rule() {
        assert_eq!(
            handle_path(":1.42", "mygs_abc"),
            "/org/freedesktop/portal/desktop/request/1_42/mygs_abc"
        );
    }

    #[test]
    fn the_portal_leaving_the_bus_ends_the_wait() {
        let path = "/org/freedesktop/portal/desktop/request/1_42/mygs_abc";
        let owner = |name: &str, new: &str| {
            zbus::Message::signal(
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
                "NameOwnerChanged",
            )
            .unwrap()
            .build(&(name, ":1.7", new))
            .unwrap()
        };
        assert!(answer(&owner(PORTAL, ""), path).is_err());
        assert!(answer(&owner(PORTAL, ":1.9"), path).unwrap().is_none());
        assert!(answer(&owner("org.example", ""), path).unwrap().is_none());
        let response = |at: &str| {
            zbus::Message::signal(at.to_owned(), REQUEST, "Response")
                .unwrap()
                .build(&(1u32, HashMap::<&str, Value>::new()))
                .unwrap()
        };
        assert_eq!(answer(&response(path), path).unwrap().unwrap().0, 1);
        assert!(answer(&response("/other"), path).unwrap().is_none());
    }

    #[test]
    fn portal_modes_and_response_codes() {
        let (method, folder) = options(Pick::Folder, "token");
        assert_eq!(method, "OpenFile");
        assert_eq!(folder["directory"], Value::from(true));
        let open = |extensions: &[&str]| Pick::Open {
            extensions: extensions.iter().map(|e| (*e).to_owned()).collect(),
            all_files: "All files".into(),
        };
        let (method, file) = options(open(&["iso", "7z"]), "token");
        assert_eq!(method, "OpenFile");
        assert_eq!(
            file["filters"],
            Value::from(vec![
                (
                    ".iso, .7z",
                    vec![(0u32, "*.[iI][sS][oO]"), (0u32, "*.7[zZ]")]
                ),
                ("All files", vec![(0u32, "*")]),
            ])
        );
        assert!(!options(open(&[]), "token").1.contains_key("filters"));
        let (method, save) = options(
            Pick::Save {
                name: "x.json",
                json: true,
            },
            "token",
        );
        assert_eq!(method, "SaveFile");
        assert_eq!(save["filters"].value_signature().to_string(), "a(sa(us))");
        assert_eq!(selected((1, HashMap::new())), Ok(None));
        assert_eq!(selected((2, HashMap::new())), Err(UNAVAILABLE));
        assert_eq!(selected((0, HashMap::new())), Err(INVALID));
        let uris =
            OwnedValue::try_from(Value::from(vec!["file:///first", "file:///other"])).unwrap();
        assert_eq!(
            selected((0, HashMap::from([("uris".into(), uris)]))),
            Ok(Some("/first".into()))
        );
    }

    #[test]
    #[ignore = "desktop portal"]
    fn choose_or_cancel_on_the_desktop() {
        let open = Pick::Open {
            extensions: vec![],
            all_files: String::new(),
        };
        pick(open, "Open file").unwrap();
    }
}
