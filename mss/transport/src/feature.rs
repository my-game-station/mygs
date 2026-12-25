//! Independently authored feature RPC wire contract, shared with non-Linux clients.
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub const FEATURE_RPC_CAPABILITY: &str = "feature-rpc";
pub const MAX_FEATURE_HEADER: usize = 64 * 1024;
pub const MAX_FEATURE_REQUEST_BODY: usize = 16 * 1024;
pub const MAX_FEATURE_BODY: usize = 32 * 1024 * 1024;
pub const MAX_FEATURE_IN_FLIGHT: usize = 4;
pub const FEATURE_TIMEOUT: Duration = Duration::from_secs(20);
/// Worker stop, cleanup planning, cleanup deadline and guardian teardown.
pub const JOB_CANCEL_TIMEOUT: Duration = Duration::from_secs(90);
/// An answer can upload a game's saves: a store has 300 s for one transfer, and a conflict
/// first fetches the cloud's copy. The rest is for its lookups.
pub const ASK_ANSWER_TIMEOUT: Duration = Duration::from_secs(720);

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct FeatureRequest {
    pub request_id: u64,
    pub method: String,
    pub path: String,
    pub body: Option<serde_json::Value>,
    pub if_none_match: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct FeatureReplyHeader {
    pub request_id: u64,
    pub status: u16,
    pub content_type: String,
    pub length: u32,
    pub etag: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeatureResponse {
    pub header: FeatureReplyHeader,
    pub body: Vec<u8>,
}
pub const CLIENT_UPDATE_PREFIX: &str = "/mygs/v1/client-updates/";
pub const CLIENT_UPDATE_CHUNK: usize = 1024 * 1024;
pub const CLIENT_UPDATE_MAX_APK: u64 = 512 * 1024 * 1024;

pub fn update_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

pub enum ClientUpdateRoute<'a> {
    Info {
        package: &'a str,
        signer: &'a str,
        installed: u64,
    },
    Chunk {
        package: &'a str,
        sha256: &'a str,
        offset: u64,
    },
}

impl<'a> ClientUpdateRoute<'a> {
    pub fn parse(method: &str, path: &'a str) -> Option<Self> {
        if method != "GET" {
            return None;
        }
        let mut parts = path.strip_prefix(CLIENT_UPDATE_PREFIX)?.split('/');
        let package = parts.next()?;
        if !matches!(package, "app.mygs.tv" | "app.mygs.phone") {
            return None;
        }
        let operation = parts.next()?;
        let digest = parts.next()?;
        let number = parts.next()?;
        if !update_digest(digest)
            || parts.next().is_some()
            || !number.bytes().all(|byte| byte.is_ascii_digit())
        {
            return None;
        }
        let number: u64 = number.parse().ok()?;
        match operation {
            "info" if number > 0 && number <= i64::MAX as u64 => Some(Self::Info {
                package,
                signer: digest,
                installed: number,
            }),
            "apk"
                if number < CLIENT_UPDATE_MAX_APK
                    && number.is_multiple_of(CLIENT_UPDATE_CHUNK as u64) =>
            {
                Some(Self::Chunk {
                    package,
                    sha256: digest,
                    offset: number,
                })
            }
            _ => None,
        }
    }
}

impl FeatureRequest {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.path.len() <= 256 && !self.path.chars().any(char::is_control),
            "invalid feature path"
        );
        let route = self.path.strip_prefix("/mygs/v1/").unwrap_or("");
        let parts: Vec<_> = route.split('/').collect();
        let game_id = |s: &str| {
            s.len() == 64
                && s.bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        };
        let read = self.method == "GET";
        let extension_id = |s: &str| {
            // The host's extension manifest grammar requires an alphanumeric first byte.
            s.len() <= 32
                && s.bytes()
                    .next()
                    .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
                && s.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        };
        // A page item id (mygs-page's id grammar, 1 to 64 characters).
        let page_item = |s: &str| {
            (1..=64).contains(&s.len())
                && s.bytes()
                    .next()
                    .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
                && s.bytes().all(|b| {
                    b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')
                })
        };
        // A host job id: a lowercase UUID.
        let uuid = |s: &str| {
            s.len() == 36
                && s.bytes().enumerate().all(|(i, b)| match i {
                    8 | 13 | 18 | 23 => b == b'-',
                    _ => b.is_ascii_digit() || (b'a'..=b'f').contains(&b),
                })
        };
        let allowed = match parts.as_slice() {
            ["client-updates", ..] => ClientUpdateRoute::parse(&self.method, &self.path).is_some(),
            ["extensions"] => read,
            // An icon: the key is the first 16 hex digits of the file's SHA-256.
            ["extensions", id, "icon", key] => {
                read && extension_id(id)
                    && key.len() == 16
                    && key
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            }
            ["games", id, "page"] => read && game_id(id),
            // Clears the game's "New" mark (MyGS Launcher).
            ["games", id, "seen"] => self.method == "POST" && game_id(id),
            // The game's page was opened or left: its host gets it ready ahead of Play.
            ["games", id, "opened"] => {
                matches!(self.method.as_str(), "POST" | "DELETE") && game_id(id)
            }
            ["games", id, "values"] => self.method == "PUT" && game_id(id),
            // The calling device's own values for one game.
            ["games", id, "device-values"] => (read || self.method == "PUT") && game_id(id),
            // The game's own values on its host that a paired device may set.
            ["games", id, "game-values"] => (read || self.method == "PUT") && game_id(id),
            ["games", id, "controller-layouts"] => read && game_id(id),
            ["games", id, "controller-layouts", "active"] => self.method == "PUT" && game_id(id),
            ["games", id, "controller-layouts", layout] => {
                game_id(id)
                    && (1..=40).contains(&layout.len())
                    && layout
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-_".contains(&b))
                    && if *layout == "keyboard-and-mouse" {
                        read
                    } else {
                        read || matches!(self.method.as_str(), "PUT" | "DELETE")
                    }
            }
            // MyGS's own Settings as pages; the host re-checks every write's reach.
            ["settings", "pages"] => read,
            ["settings", "pages", page] => {
                (read || self.method == "PUT")
                    && (1..=32).contains(&page.len())
                    && page
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_-".contains(&b))
            }
            ["extensions", id, "page"] => read && extension_id(id),
            ["extensions", id, "values"] => self.method == "PUT" && extension_id(id),
            // The running game's players and its instance id (AttachControllers' session_id).
            ["controller-session"] => read,
            // What every host of the group plays now: a long poll on its etag.
            ["now-playing"] => read,
            // The controllers connected to the host: names, families and batteries.
            ["controllers"] => read,
            // The host's open notifications (kind, text and action kind; no targets).
            ["notifications"] => read,
            // Dismiss one event, as the owner's Dismiss does.
            ["notifications", id, "dismiss"] => self.method == "POST" && uuid(id),
            // Try the next controller type on a "Not using the controller" item.
            ["notifications", id, "try"] => self.method == "POST" && uuid(id),
            // The host's questions and an answer; the host checks who may read and take what.
            ["asks"] => read,
            // Before Play: the question of the game's extension.
            ["asks", "launch"] => self.method == "POST",
            ["asks", id] => read && uuid(id),
            ["asks", id, "answer"] => self.method == "POST" && uuid(id),
            // The host's redacted diagnostic report (log lines without paths or secrets).
            ["host", "log"] => read,
            // One controller's test: its live state, and one output command.
            ["controllers", id, "test"] => {
                (read || self.method == "POST")
                    && (1..=10).contains(&id.len())
                    && id.bytes().all(|b| b.is_ascii_digit())
            }
            // A page button and a page job of one game (milestones 2 and 3).
            ["games", id, "actions", item] => {
                self.method == "POST" && game_id(id) && page_item(item)
            }
            ["games", id, "jobs", item] => self.method == "POST" && game_id(id) && page_item(item),
            // The host's job view and the cancel of one job (milestone 3).
            ["jobs", job, "cancel"] => self.method == "POST" && uuid(job),
            // A device asks to forward one of its USB devices; the host's owner decides.
            ["usb", "forward"] => self.method == "POST",
            // The play record: every game's summary, one game's record, its status and
            // rating, and one screenshot (16 hex digits).
            ["play"] => read,
            ["play", id] => read && game_id(id),
            ["play", id, "status" | "rating"] => self.method == "PUT" && game_id(id),
            ["play", "screenshots", shot] => {
                read && shot.len() == 16
                    && shot
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            }
            ["library"] | ["host", "metrics"] | ["jobs"] => read,
            [
                "jobs",
                "install" | "uninstall" | "pause" | "resume" | "cancel",
            ] => self.method == "POST",
            [
                "art",
                id,
                "icon" | "cover" | "background" | "logo" | "thumb" | "backdrop" | "mark" | "title",
            ] => read && game_id(id),
            // The owner's favorite and hidden marks of one game.
            ["games", id, "marks"] => self.method == "PUT" && game_id(id),
            _ => false,
        };
        ensure!(allowed, "feature route or method not allowed");
        if let Some(etag) = &self.if_none_match {
            ensure!(
                etag.len() <= 1024 && !etag.chars().any(char::is_control),
                "invalid conditional ETag"
            );
        }
        fn no_identity(value: &serde_json::Value) -> bool {
            match value {
                serde_json::Value::Object(fields) => fields.iter().all(|(key, value)| {
                    !matches!(
                        key.as_str(),
                        "client" | "client_id" | "client_name" | "client_uuid"
                    ) && no_identity(value)
                }),
                serde_json::Value::Array(values) => values.iter().all(no_identity),
                _ => true,
            }
        }
        if let Some(body) = &self.body {
            ensure!(no_identity(body), "client identity is host-owned");
            ensure!(
                crate::encode_control(body)?.len() <= MAX_FEATURE_REQUEST_BODY,
                "feature request body exceeds 16KiB"
            );
        }
        ensure!(
            crate::encode_control(self)?.len() <= MAX_FEATURE_HEADER,
            "feature request exceeds 64KiB"
        );
        Ok(())
    }
    /// `POST /mygs/v1/asks/<id>/answer`.
    pub fn answers_question(&self) -> bool {
        self.method == "POST"
            && self.path.starts_with("/mygs/v1/asks/")
            && self.path.ends_with("/answer")
    }
    pub fn deadline(&self) -> Duration {
        if self.method == "POST"
            && self.path.starts_with("/mygs/v1/jobs/")
            && self.path.ends_with("/cancel")
        {
            JOB_CANCEL_TIMEOUT
        } else if self.answers_question() {
            ASK_ANSWER_TIMEOUT
        } else {
            FEATURE_TIMEOUT
        }
    }
}
impl FeatureReplyHeader {
    pub fn validate(&self) -> Result<()> {
        ensure!((100..=599).contains(&self.status), "invalid feature status");
        ensure!(
            self.length as usize <= MAX_FEATURE_BODY,
            "feature body exceeds 32MiB"
        );
        ensure!(
            !self.content_type.is_empty()
                && self.content_type.len() <= 1024
                && !self.content_type.chars().any(char::is_control),
            "invalid content type"
        );
        if let Some(etag) = &self.etag {
            ensure!(
                etag.len() <= 1024 && !etag.chars().any(char::is_control),
                "invalid ETag"
            );
        }
        ensure!(
            self.status != 304 || self.length == 0,
            "304 must have an empty body"
        );
        Ok(())
    }
}
/// Read a bounded newline JSON header without buffering any untrusted body bytes.
pub async fn read_header<R: AsyncRead + Unpin, T: serde::de::DeserializeOwned>(
    reader: &mut R,
) -> Result<T> {
    let first = reader.read_u8().await?;
    header_after(reader, first).await
}
async fn header_after<R: AsyncRead + Unpin, T: serde::de::DeserializeOwned>(
    reader: &mut R,
    first: u8,
) -> Result<T> {
    let mut bytes = Vec::new();
    let mut byte = first;
    loop {
        if byte == b'\n' {
            break;
        }
        ensure!(
            bytes.len() < MAX_FEATURE_HEADER,
            "feature header exceeds 64KiB"
        );
        bytes.push(byte);
        byte = reader.read_u8().await?;
    }
    ensure!(!bytes.is_empty(), "empty feature header");
    Ok(serde_json::from_slice(&bytes)?)
}
/// A feature header starts with `{`; a length-prefixed control reply (the host's
/// refusal of a device it removed) starts with a zero length byte.
pub async fn read_response<R: AsyncRead + Unpin>(reader: &mut R) -> Result<FeatureResponse> {
    let first = reader.read_u8().await?;
    if first == 0 {
        let mut rest = [0u8; 3];
        reader.read_exact(&mut rest).await?;
        let length = u32::from_be_bytes([0, rest[0], rest[1], rest[2]]) as usize;
        ensure!(
            length > 0 && length <= crate::MAX_CONTROL,
            "invalid control message length"
        );
        let mut data = vec![0u8; length];
        reader.read_exact(&mut data).await?;
        crate::decode_reply::<serde_json::Value>(serde_json::from_slice(&data)?)?;
        anyhow::bail!("unexpected control reply to a feature request");
    }
    let header: FeatureReplyHeader = header_after(reader, first).await?;
    header.validate()?;
    let mut body = vec![0; header.length as usize];
    reader.read_exact(&mut body).await?;
    let mut extra = [0];
    ensure!(
        reader.read(&mut extra).await? == 0,
        "extra feature response bytes"
    );
    Ok(FeatureResponse { header, body })
}
pub async fn write_response<W: AsyncWrite + Unpin>(
    writer: &mut W,
    response: &FeatureResponse,
) -> Result<()> {
    response.header.validate()?;
    ensure!(
        response.body.len() == response.header.length as usize,
        "feature length mismatch"
    );
    let header = crate::encode_control(&response.header)?;
    writer.write_all(&header).await?;
    writer.write_all(b"\n").await?;
    writer.write_all(&response.body).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn control(value: serde_json::Value) -> Vec<u8> {
        let body = serde_json::to_vec(&value).unwrap();
        let mut framed = (body.len() as u32).to_be_bytes().to_vec();
        framed.extend(body);
        framed
    }

    #[tokio::test]
    async fn a_revoked_refusal_is_read_as_revoked_not_as_a_broken_header() {
        let wire =
            control(serde_json::json!({"ok":false,"message":"device revoked","reason":"revoked"}));
        let error = read_response(&mut wire.as_slice()).await.unwrap_err();
        assert!(crate::is_revoked(&error), "{error:#}");
        // Any other control reply is an error, but not a revocation.
        let other = control(serde_json::json!({"ok":false,"reason":"closed"}));
        let error = read_response(&mut other.as_slice()).await.unwrap_err();
        assert!(!crate::is_revoked(&error));
    }

    #[tokio::test]
    async fn a_feature_response_still_reads() {
        let header =
            serde_json::json!({"request_id":1,"status":200,"content_type":"text/plain","length":2});
        let mut wire = serde_json::to_vec(&header).unwrap();
        wire.push(b'\n');
        wire.extend(b"ok");
        let response = read_response(&mut wire.as_slice()).await.unwrap();
        assert_eq!(response.body, b"ok");
    }

    fn request(method: &str, path: &str) -> FeatureRequest {
        FeatureRequest {
            request_id: 1,
            method: method.into(),
            path: path.into(),
            body: None,
            if_none_match: None,
        }
    }

    #[test]
    fn updates_are_served_for_both_app_ids() {
        let digest = "a".repeat(64);
        for package in ["app.mygs.tv", "app.mygs.phone"] {
            let path = format!("{CLIENT_UPDATE_PREFIX}{package}/info/{digest}/1");
            assert!(ClientUpdateRoute::parse("GET", &path).is_some(), "{path}");
        }
        let other = format!("{CLIENT_UPDATE_PREFIX}com.example/info/{digest}/1");
        assert!(ClientUpdateRoute::parse("GET", &other).is_none());
    }

    #[test]
    fn no_route_lets_a_device_change_device_access() {
        let id = "0123abcd-0123-4abc-8abc-0123456789ab";
        for method in ["GET", "PUT", "POST", "DELETE"] {
            for path in [
                "/mygs/v1/devices/self/access".to_string(),
                format!("/mygs/v1/devices/{id}"),
                format!("/mygs/v1/devices/{id}/access"),
                "/mygs/v1/devices/access".into(),
            ] {
                assert!(
                    request(method, &path).validate().is_err(),
                    "{method} {path}"
                );
            }
        }
    }

    #[test]
    fn no_paired_route_reaches_the_store() {
        for method in ["GET", "PUT", "POST", "DELETE"] {
            for path in [
                "/mygs/v1/extensions/store",
                "/mygs/v1/extensions/store/list",
                "/mygs/v1/extensions/store/image",
                "/mygs/v1/extensions/sources",
                "/mygs/v1/extensions/sources/add",
                "/mygs/v1/extensions/sources/remove",
            ] {
                assert!(request(method, path).validate().is_err(), "{method} {path}");
            }
        }
    }

    #[test]
    fn extension_routes_are_the_list_and_icons() {
        for (method, path, ok) in [
            ("GET", "/mygs/v1/extensions", true),
            ("POST", "/mygs/v1/extensions", false),
            ("GET", "/mygs/v1/extensions/kytyps5/settings", false),
            ("PUT", "/mygs/v1/extensions/kytyps5/settings", false),
            ("POST", "/mygs/v1/extensions/kytyps5/settings", false),
            ("GET", "/mygs/v1/extensions/KytyPS5/settings", false),
            ("GET", "/mygs/v1/extensions/../settings", false),
            ("GET", "/mygs/v1/extensions/kytyps5/install", false),
            (
                "GET",
                "/mygs/v1/extensions/kytyps5/icon/0123456789abcdef",
                true,
            ),
            (
                "POST",
                "/mygs/v1/extensions/kytyps5/icon/0123456789abcdef",
                false,
            ),
            (
                "GET",
                "/mygs/v1/extensions/kytyps5/icon/0123456789ABCDEF",
                false,
            ),
            (
                "GET",
                "/mygs/v1/extensions/kytyps5/icon/0123456789abcde",
                false,
            ),
            ("GET", "/mygs/v1/extensions/kytyps5/icon/../settings", false),
            (
                "GET",
                "/mygs/v1/extensions/KytyPS5/icon/0123456789abcdef",
                false,
            ),
        ] {
            assert_eq!(
                request(method, path).validate().is_ok(),
                ok,
                "{method} {path}"
            );
        }
    }

    #[test]
    fn page_routes_take_their_methods_and_ids() {
        let id = "ab".repeat(32);
        let mut rows = vec![];
        for (owner, id) in [("games", id.as_str()), ("extensions", "testemu")] {
            rows.extend([
                ("GET", format!("/mygs/v1/{owner}/{id}/page"), true),
                ("PUT", format!("/mygs/v1/{owner}/{id}/values"), true),
                ("POST", format!("/mygs/v1/{owner}/{id}/page"), false),
                ("PUT", format!("/mygs/v1/{owner}/{id}/page"), false),
                ("GET", format!("/mygs/v1/{owner}/{id}/values"), false),
                ("GET", format!("/mygs/v1/{owner}/{id}/page/x"), false),
            ]);
        }
        rows.extend([
            (
                "GET",
                format!("/mygs/v1/games/{}/page", "AB".repeat(32)),
                false,
            ),
            ("GET", "/mygs/v1/games/short/page".to_string(), false),
            ("PUT", "/mygs/v1/games/short/values".to_string(), false),
            ("GET", format!("/mygs/v1/games/{id}/device-values"), true),
            ("PUT", format!("/mygs/v1/games/{id}/device-values"), true),
            ("POST", format!("/mygs/v1/games/{id}/device-values"), false),
            (
                "GET",
                format!("/mygs/v1/games/{id}/controller-layouts"),
                true,
            ),
            (
                "PUT",
                format!("/mygs/v1/games/{id}/controller-layouts"),
                false,
            ),
            (
                "GET",
                format!("/mygs/v1/games/{id}/controller-layouts/keyboard-and-mouse"),
                true,
            ),
            (
                "DELETE",
                format!("/mygs/v1/games/{id}/controller-layouts/keyboard-and-mouse"),
                false,
            ),
            (
                "PUT",
                format!("/mygs/v1/games/{id}/controller-layouts/example"),
                true,
            ),
            (
                "DELETE",
                format!("/mygs/v1/games/{id}/controller-layouts/example"),
                true,
            ),
            (
                "POST",
                format!("/mygs/v1/games/{id}/controller-layouts/example"),
                false,
            ),
            (
                "PUT",
                format!("/mygs/v1/games/{id}/controller-layouts/active"),
                true,
            ),
            (
                "GET",
                format!("/mygs/v1/games/{id}/controller-layouts/active"),
                false,
            ),
            ("GET", format!("/mygs/v1/games/{id}/game-values"), true),
            ("PUT", format!("/mygs/v1/games/{id}/game-values"), true),
            ("POST", format!("/mygs/v1/games/{id}/game-values"), false),
            ("PUT", "/mygs/v1/games/short/game-values".to_string(), false),
            (
                "GET",
                "/mygs/v1/games/short/device-values".to_string(),
                false,
            ),
            ("GET", "/mygs/v1/extensions/Bad_Id/page".to_string(), false),
            (
                "GET",
                "/mygs/v1/extensions/-testemu/page".to_string(),
                false,
            ),
            (
                "PUT",
                "/mygs/v1/extensions/-testemu/values".to_string(),
                false,
            ),
            (
                "GET",
                "/mygs/v1/extensions/-testemu/icon/0123456789abcdef".to_string(),
                false,
            ),
            ("GET", "/mygs/v1/extensions/3d-emu/page".to_string(), true),
            ("GET", format!("/mygs/v1/games/{id}/actions"), false),
            ("POST", format!("/mygs/v1/games/{id}/seen"), true),
            ("GET", format!("/mygs/v1/games/{id}/seen"), false),
            ("POST", "/mygs/v1/games/short/seen".to_string(), false),
            (
                "POST",
                format!("/mygs/v1/games/{}/seen", "AB".repeat(32)),
                false,
            ),
        ]);
        for (method, path, ok) in rows {
            assert_eq!(
                request(method, &path).validate().is_ok(),
                ok,
                "{method} {path}"
            );
        }
    }

    #[test]
    fn settings_page_routes_are_allowed_with_their_methods() {
        let long = format!("/mygs/v1/settings/pages/{}", "a".repeat(33));
        for (method, path, ok) in [
            ("GET", "/mygs/v1/settings/pages", true),
            ("GET", "/mygs/v1/settings/pages/streaming", true),
            ("PUT", "/mygs/v1/settings/pages/streaming", true),
            ("GET", "/mygs/v1/settings/pages/host-output", true),
            ("PUT", "/mygs/v1/settings/pages", false),
            ("POST", "/mygs/v1/settings/pages/streaming", false),
            ("DELETE", "/mygs/v1/settings/pages/streaming", false),
            ("GET", "/mygs/v1/settings/pages/../x", false),
            ("GET", "/mygs/v1/settings/pages/Streaming", false),
            ("GET", long.as_str(), false),
            ("GET", "/mygs/v1/settings/pages/streaming/x", false),
        ] {
            assert_eq!(
                request(method, path).validate().is_ok(),
                ok,
                "{method} {path}"
            );
        }
    }

    /// Mods and profiles reach a paired device only on the game page (read); their changes are
    /// the owner's control ops, with no paired route. The host refuses a paired
    /// write to the page's mods sections as owner-only.
    #[test]
    fn a_paired_device_can_read_but_not_change_mods() {
        let id = "ab".repeat(32);
        for (method, path, ok) in [
            ("GET", format!("/mygs/v1/games/{id}/page"), true),
            ("PUT", format!("/mygs/v1/games/{id}/mods"), false),
            ("GET", format!("/mygs/v1/games/{id}/profiles"), false),
            ("POST", format!("/mygs/v1/games/{id}/profiles"), false),
            ("PUT", format!("/mygs/v1/games/{id}/profile"), false),
        ] {
            assert_eq!(
                request(method, &path).validate().is_ok(),
                ok,
                "{method} {path}"
            );
        }
    }

    #[test]
    fn generic_action_and_job_routes_take_post_and_bounded_ids() {
        let id = "ab".repeat(32);
        let job = "0b9c2f8e-2d5c-4a43-9d0e-6f1b2c3d4e5f";
        for (method, path, ok) in [
            ("POST", format!("/mygs/v1/games/{id}/actions/build"), true),
            (
                "POST",
                format!("/mygs/v1/games/{id}/jobs/astroport.build-2"),
                true,
            ),
            (
                "POST",
                format!("/mygs/v1/games/{id}/actions/{}", "a".repeat(64)),
                true,
            ),
            (
                "POST",
                format!("/mygs/v1/games/{id}/actions/{}", "a".repeat(65)),
                false,
            ),
            ("POST", format!("/mygs/v1/games/{id}/actions/"), false),
            ("POST", format!("/mygs/v1/games/{id}/actions/Build"), false),
            ("POST", format!("/mygs/v1/games/{id}/actions/.build"), false),
            ("POST", format!("/mygs/v1/games/{id}/actions/a/b"), false),
            ("GET", format!("/mygs/v1/games/{id}/actions/build"), false),
            ("PUT", format!("/mygs/v1/games/{id}/jobs/build"), false),
            (
                "POST",
                "/mygs/v1/games/short/actions/build".to_string(),
                false,
            ),
            (
                "POST",
                "/mygs/v1/extensions/testemu/actions/build".to_string(),
                false,
            ),
            ("GET", "/mygs/v1/jobs".to_string(), true),
            ("POST", "/mygs/v1/jobs".to_string(), false),
            ("POST", format!("/mygs/v1/jobs/{job}/cancel"), true),
            ("GET", format!("/mygs/v1/jobs/{job}/cancel"), false),
            (
                "POST",
                format!("/mygs/v1/jobs/{}/cancel", job.to_uppercase()),
                false,
            ),
            (
                "POST",
                "/mygs/v1/jobs/0b9c2f8e2d5c4a439d0e6f1b2c3d4e5f0000/cancel".to_string(),
                false,
            ),
            ("POST", format!("/mygs/v1/jobs/{job}/pause"), false),
        ] {
            assert_eq!(
                request(method, &path).validate().is_ok(),
                ok,
                "{method} {path}"
            );
        }
    }

    #[test]
    fn art_routes_are_reads_of_every_art_kind() {
        let id = "ab".repeat(32);
        for (method, path, ok) in [
            ("GET", format!("/mygs/v1/art/{id}/icon"), true),
            ("GET", format!("/mygs/v1/art/{id}/cover"), true),
            ("GET", format!("/mygs/v1/art/{id}/background"), true),
            ("GET", format!("/mygs/v1/art/{id}/logo"), true),
            ("GET", format!("/mygs/v1/art/{id}/thumb"), true),
            ("GET", format!("/mygs/v1/art/{id}/backdrop"), true),
            ("GET", format!("/mygs/v1/art/{id}/mark"), true),
            ("POST", format!("/mygs/v1/art/{id}/thumb"), false),
            ("POST", format!("/mygs/v1/art/{id}/logo"), false),
            ("POST", format!("/mygs/v1/art/{id}/cover"), false),
            // An unknown kind fails here, so the QUIC path answers 400 "invalid feature
            // request"; that is how a host older than thumb, backdrop and mark answers them.
            ("GET", format!("/mygs/v1/art/{id}/banner"), false),
            ("GET", "/mygs/v1/art/short/cover".to_string(), false),
        ] {
            assert_eq!(
                request(method, &path).validate().is_ok(),
                ok,
                "{method} {path}"
            );
        }
    }

    #[test]
    fn old_trust_routes_are_refused() {
        let reach = format!("/mygs/v1/reach/{}", "ab".repeat(32));
        for (method, path) in [
            ("GET", "/mygs/v1/pairing/requests"),
            ("POST", "/mygs/v1/pairing/approve"),
            ("POST", "/mygs/v1/pairing/reject"),
            ("GET", "/mygs/v1/my-devices"),
            ("GET", "/mygs/v1/my-devices/offers"),
            ("POST", "/mygs/v1/my-devices/rename"),
            ("POST", "/mygs/v1/my-devices/leave"),
            ("POST", "/mygs/v1/my-devices/qr/cancel"),
            ("POST", "/mygs/v1/my-devices/offers/decide"),
            ("GET", "/mygs/v1/devices"),
            ("DELETE", "/mygs/v1/devices/self"),
            ("PUT", "/mygs/v1/devices/self"),
            ("PUT", "/mygs/v1/devices/self/console"),
            ("GET", "/mygs/v1/trust/introductions"),
            ("GET", reach.as_str()),
        ] {
            assert!(request(method, path).validate().is_err(), "{method} {path}");
        }
    }

    #[test]
    fn now_playing_is_one_read_for_any_member() {
        for (method, path, ok) in [
            ("GET", "/mygs/v1/now-playing", true),
            ("POST", "/mygs/v1/now-playing", false),
            ("PUT", "/mygs/v1/now-playing", false),
            ("GET", "/mygs/v1/now-playing/x", false),
        ] {
            assert_eq!(
                request(method, path).validate().is_ok(),
                ok,
                "{method} {path}"
            );
        }
    }

    #[test]
    fn questions_are_read_and_answered_by_id() {
        let id = "0a1b2c3d-0000-4000-8000-00000000abcd";
        for (method, path, ok) in [
            ("GET", "/mygs/v1/asks".to_owned(), true),
            ("POST", "/mygs/v1/asks".to_owned(), false),
            ("PUT", "/mygs/v1/asks".to_owned(), false),
            ("GET", format!("/mygs/v1/asks/{id}"), true),
            ("PUT", format!("/mygs/v1/asks/{id}"), false),
            ("DELETE", format!("/mygs/v1/asks/{id}"), false),
            ("GET", "/mygs/v1/asks/x".to_owned(), false),
            ("POST", "/mygs/v1/asks/launch".to_owned(), true),
            ("GET", "/mygs/v1/asks/launch".to_owned(), false),
            ("POST", format!("/mygs/v1/asks/{id}/answer"), true),
            ("GET", format!("/mygs/v1/asks/{id}/answer"), false),
            ("PUT", format!("/mygs/v1/asks/{id}/answer"), false),
            ("POST", format!("/mygs/v1/asks/{id}/answer/x"), false),
            ("POST", "/mygs/v1/asks/x/answer".to_owned(), false),
        ] {
            let request = FeatureRequest {
                request_id: 1,
                method: method.into(),
                path: path.clone(),
                body: None,
                if_none_match: None,
            };
            assert_eq!(request.validate().is_ok(), ok, "{method} {path}");
        }
    }

    #[test]
    fn the_controller_roster_is_one_read() {
        for (method, path, ok) in [
            ("GET", "/mygs/v1/controller-session", true),
            ("POST", "/mygs/v1/controller-session", false),
            ("PUT", "/mygs/v1/controller-session", false),
            ("GET", "/mygs/v1/controller-session/join", false),
            ("POST", "/mygs/v1/usb/forward", true),
            ("GET", "/mygs/v1/usb/forward", false),
            ("POST", "/mygs/v1/usb/forward/1", false),
            ("GET", "/mygs/v1/host/log", true),
            ("POST", "/mygs/v1/host/log", false),
            ("GET", "/mygs/v1/host/log/1", false),
            ("GET", "/mygs/v1/notifications", true),
            ("POST", "/mygs/v1/notifications", false),
            ("GET", "/mygs/v1/notifications/x", false),
            (
                "POST",
                "/mygs/v1/notifications/0a1b2c3d-0000-4000-8000-00000000abcd/dismiss",
                true,
            ),
            (
                "GET",
                "/mygs/v1/notifications/0a1b2c3d-0000-4000-8000-00000000abcd/dismiss",
                false,
            ),
            ("POST", "/mygs/v1/notifications/x/dismiss", false),
            (
                "POST",
                "/mygs/v1/notifications/0a1b2c3d-0000-4000-8000-00000000abcd/try",
                true,
            ),
            (
                "GET",
                "/mygs/v1/notifications/0a1b2c3d-0000-4000-8000-00000000abcd/try",
                false,
            ),
            ("POST", "/mygs/v1/notifications/x/try", false),
            (
                "POST",
                "/mygs/v1/notifications/0A1B2C3D-0000-4000-8000-00000000ABCD/dismiss",
                false,
            ),
            ("GET", "/mygs/v1/controllers", true),
            ("POST", "/mygs/v1/controllers", false),
            ("GET", "/mygs/v1/controllers/7", false),
            ("GET", "/mygs/v1/controllers/7/test", true),
            ("POST", "/mygs/v1/controllers/7/test", true),
            ("PUT", "/mygs/v1/controllers/7/test", false),
            ("GET", "/mygs/v1/controllers/x7/test", false),
            ("GET", "/mygs/v1/controllers//test", false),
            ("GET", "/mygs/v1/controllers/12345678901/test", false),
            ("POST", "/mygs/v1/controllers/../test", false),
            ("GET", "/mygs/v1/controllers/7/test/more", false),
        ] {
            assert_eq!(
                request(method, path).validate().is_ok(),
                ok,
                "{method} {path}"
            );
        }
    }

    #[test]
    fn the_marks_route_is_a_put_of_a_game_id() {
        let id = "ab".repeat(32);
        for (method, path, ok) in [
            ("PUT", format!("/mygs/v1/games/{id}/marks"), true),
            ("GET", format!("/mygs/v1/games/{id}/marks"), false),
            ("POST", format!("/mygs/v1/games/{id}/marks"), false),
            ("PUT", "/mygs/v1/games/short/marks".to_string(), false),
            ("PUT", format!("/mygs/v1/games/{id}/marks/x"), false),
            ("PUT", "/mygs/v1/marks".to_string(), false),
        ] {
            assert_eq!(
                request(method, &path).validate().is_ok(),
                ok,
                "{method} {path}"
            );
        }
    }

    #[test]
    fn an_opened_page_is_told_with_a_post_for_one_game() {
        let id = "ab".repeat(32);
        for (method, path, ok) in [
            ("POST", format!("/mygs/v1/games/{id}/opened"), true),
            ("POST", format!("/mygs/v1/games/{id}/opened"), true),
            ("DELETE", format!("/mygs/v1/games/{id}/opened"), true),
            ("GET", format!("/mygs/v1/games/{id}/opened"), false),
            ("POST", format!("/mygs/v1/games/{id}/opened/x"), false),
            ("POST", "/mygs/v1/games/short/opened".to_string(), false),
        ] {
            assert_eq!(
                request(method, &path).validate().is_ok(),
                ok,
                "{method} {path}"
            );
        }
    }

    #[test]
    fn the_play_routes_read_and_change_only_status_and_rating() {
        let id = "ab".repeat(32);
        for (method, path, ok) in [
            ("GET", "/mygs/v1/play".to_string(), true),
            ("PUT", "/mygs/v1/play".to_string(), false),
            ("GET", format!("/mygs/v1/play/{id}"), true),
            ("PUT", format!("/mygs/v1/play/{id}"), false),
            ("PUT", format!("/mygs/v1/play/{id}/status"), true),
            ("PUT", format!("/mygs/v1/play/{id}/rating"), true),
            ("GET", format!("/mygs/v1/play/{id}/rating"), false),
            ("PUT", format!("/mygs/v1/play/{id}/screenshots"), false),
            ("PUT", "/mygs/v1/play/short/status".to_string(), false),
            (
                "GET",
                "/mygs/v1/play/screenshots/0123456789abcdef".to_string(),
                true,
            ),
            (
                "GET",
                "/mygs/v1/play/screenshots/0123456789ABCDEF".to_string(),
                false,
            ),
            ("GET", "/mygs/v1/play/screenshots/..".to_string(), false),
            (
                "DELETE",
                "/mygs/v1/play/screenshots/0123456789abcdef".to_string(),
                false,
            ),
        ] {
            assert_eq!(
                request(method, &path).validate().is_ok(),
                ok,
                "{method} {path}"
            );
        }
    }

    #[test]
    fn alias_routes_are_refused() {
        let id = "ab".repeat(32);
        for (method, path, ok) in [
            ("GET", format!("/mygs/v1/games/{id}/settings"), false),
            (
                "POST",
                format!("/mygs/v1/games/{id}/cheats/remote/fetch"),
                false,
            ),
            (
                "GET",
                "/mygs/v1/extensions/testemu/settings".to_string(),
                false,
            ),
            ("PUT", format!("/mygs/v1/games/{id}/marks"), true),
        ] {
            assert_eq!(
                request(method, &path).validate().is_ok(),
                ok,
                "{method} {path}"
            );
        }
    }

    #[test]
    fn job_cancel_deadline_includes_cleanup_and_teardown() {
        for path in [
            "/mygs/v1/jobs/0b9c2f8e-2d5c-4a43-9d0e-6f1b2c3d4e5f/cancel",
            "/mygs/v1/jobs/cancel",
        ] {
            let cancel = request("POST", path);
            assert!(cancel.validate().is_ok());
            assert_eq!(cancel.deadline(), Duration::from_secs(90));
        }
        assert_eq!(request("GET", "/mygs/v1/jobs").deadline(), FEATURE_TIMEOUT);
    }

    #[test]
    fn only_an_answer_waits_for_an_upload() {
        let id = "0a1b2c3d-0000-4000-8000-00000000abcd";
        let asks = "/mygs/v1/asks";
        let answer = request("POST", &format!("{asks}/{id}/answer"));
        assert!(answer.validate().is_ok());
        assert_eq!(answer.deadline(), ASK_ANSWER_TIMEOUT);
        let launch = format!("{asks}/launch");
        for (method, path) in [("GET", asks), ("POST", &launch)] {
            assert_eq!(request(method, path).deadline(), FEATURE_TIMEOUT, "{path}");
        }
    }

    #[test]
    fn job_routes_are_one_read_and_six_posts() {
        for (method, path, ok) in [
            ("GET", "/mygs/v1/jobs", true),
            ("POST", "/mygs/v1/jobs", false),
            ("POST", "/mygs/v1/jobs/install", true),
            ("POST", "/mygs/v1/jobs/uninstall", true),
            ("POST", "/mygs/v1/jobs/pause", true),
            ("POST", "/mygs/v1/jobs/resume", true),
            ("POST", "/mygs/v1/jobs/cancel", true),
            ("GET", "/mygs/v1/jobs/install", false),
            ("GET", "/mygs/v1/jobs/uninstall", false),
            ("POST", "/mygs/v1/jobs/uninstall/x", false),
            ("GET", "/mygs/v1/jobs/uninstall-saves", false),
            ("POST", "/mygs/v1/jobs/uninstall-saves", false),
            ("PUT", "/mygs/v1/jobs/cancel", false),
            ("POST", "/mygs/v1/jobs/reorder", false),
            ("POST", "/mygs/v1/jobs/clear-finished", false),
            ("POST", "/mygs/v1/jobs/install/x", false),
        ] {
            assert_eq!(
                request(method, path).validate().is_ok(),
                ok,
                "{method} {path}"
            );
        }
    }
}
