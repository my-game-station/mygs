//! Epic sign-in by device code: MyGS asks Epic for a device code with the borrowed
//! Fortnite Switch client, shows its activation page as a QR code and a link, polls once per
//! `Continue`, then turns the approved Switch session into a session of Legendary's launcher
//! client (an exchange code redeemed with `token_type=eg1`). That response is exactly what
//! Legendary stores as `user.json`. The Switch session is always killed afterwards.
//!
//! Behaviour references only (nothing copied): Legendary's `egs.py` (launcher client and the
//! exchange-code grant) and the community notes of Epic's account service (EpicResearch,
//! `grant_types/device_code.md`, `auth_clients.md`).
//!
//! HTTP goes through curl with everything (URL, credentials, body) on its stdin, the pattern
//! of `host/src/host_library/files.rs` (`curl_command`, `curl_config`); the Epic store cannot
//! depend on the host, so it has its own copy, behind `EpicHttp` so tests use a script.
use crate::files::read_json_limited;
use mygs_store_contract::{
    ErrorCategory, StoreError,
    codes::{CONNECTION_REQUIRED, SIGNIN_EXPIRED, SIGNIN_REJECTED},
};
use serde::Deserialize;
use serde_json::Value;
use std::{
    future::Future,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::Path,
    pin::Pin,
    time::{Duration, Instant},
};

pub const OAUTH: &str = "https://account-public-service-prod03.ol.epicgames.com/account/api/oauth";
/// The host-owned override of the client ids and secrets, in the Epic root.
pub const CLIENT_FILE: &str = "device-client.json";
/// Seconds curl may take for one request in all.
const MAX_TIME: u64 = 15;
const BODY_LIMIT: u64 = 1024 * 1024;
/// RFC 8628: a `slow_down` adds 5 s to the interval for this and all later polls.
const SLOW_DOWN: u64 = 5;

/// How a request authenticates. Both forms are written only into curl's stdin.
#[derive(Clone, PartialEq, Eq)]
pub enum Auth {
    Basic { id: String, secret: String },
    Bearer(String),
}

impl std::fmt::Debug for Auth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Basic { .. } => "Basic(..)",
            Self::Bearer(_) => "Bearer(..)",
        })
    }
}

/// One request to Epic's account service. `Debug` shows the method only: URLs and bodies
/// carry tokens.
#[derive(Clone, PartialEq, Eq)]
pub struct HttpRequest {
    pub method: &'static str,
    pub url: String,
    pub auth: Auth,
    /// `application/x-www-form-urlencoded` fields; a request with fields is a POST.
    pub form: Vec<(&'static str, String)>,
}

impl std::fmt::Debug for HttpRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "HttpRequest({} ..)", self.method)
    }
}

pub struct HttpResponse {
    pub status: u16,
    pub body: Vec<u8>,
}

pub type HttpFuture<'a> = Pin<Box<dyn Future<Output = anyhow::Result<HttpResponse>> + Send + 'a>>;

/// Sends one request. An `Err` is a transport failure (no answer from Epic).
pub trait EpicHttp: Send + Sync {
    fn send(&self, request: HttpRequest) -> HttpFuture<'_>;
}

/// The real transport: curl.
pub struct Curl;

impl EpicHttp for Curl {
    fn send(&self, request: HttpRequest) -> HttpFuture<'_> {
        Box::pin(async move {
            use tokio::io::AsyncWriteExt;
            let config = curl_config(&request)
                .ok_or_else(|| anyhow::anyhow!("Epic request could not be written"))?;
            let mut child = tokio::process::Command::new("curl")
                .args(curl_args())
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .kill_on_drop(true)
                .spawn()?;
            // curl reads the whole configuration before it connects; closing stdin ends it.
            let mut stdin = child.stdin.take().expect("piped stdin");
            stdin.write_all(config.as_bytes()).await?;
            drop(stdin);
            // Both pipes are drained together; on timeout the dropped child is killed.
            let output =
                tokio::time::timeout(Duration::from_secs(MAX_TIME + 5), child.wait_with_output())
                    .await??;
            anyhow::ensure!(output.status.success(), "curl failed");
            let status = String::from_utf8_lossy(&output.stderr)
                .trim()
                .parse::<u16>()?;
            anyhow::ensure!(status != 0, "no answer");
            Ok(HttpResponse {
                status,
                body: output.stdout,
            })
        })
    }
}

/// curl's arguments: the configuration on stdin, then the safety options again (later
/// options win). Nothing secret or request-specific is here. `-q` must come first.
pub(crate) fn curl_args() -> Vec<String> {
    let mut args: Vec<String> = [
        "-q",
        "--config",
        "-",
        "--proto",
        "=https",
        "--max-redirs",
        "0",
    ]
    .map(String::from)
    .into();
    args.extend(["--connect-timeout".into(), "5".into()]);
    args.extend(["--max-time".into(), MAX_TIME.to_string()]);
    args.extend(["--max-filesize".into(), BODY_LIMIT.to_string()]);
    args
}

/// curl's configuration for `request`, or `None` when it cannot be written safely (not
/// https, an unknown method, or a value with a control character).
pub(crate) fn curl_config(request: &HttpRequest) -> Option<String> {
    if !request.url.starts_with("https://") || !matches!(request.method, "GET" | "POST" | "DELETE")
    {
        return None;
    }
    if !request.form.is_empty() && request.method != "POST" {
        return None;
    }
    let mut config = format!(
        "silent\nshow-error\ngloboff\nproto = \"=https\"\nconnect-timeout = 5\nmax-time = {MAX_TIME}\n\
         max-filesize = {BODY_LIMIT}\nwrite-out = \"%{{stderr}}%{{http_code}}\"\nurl = {}\nrequest = \"{}\"\n",
        quoted(&request.url)?,
        request.method,
    );
    match &request.auth {
        Auth::Basic { id, secret } => {
            config.push_str(&format!("user = {}\n", quoted(&format!("{id}:{secret}"))?));
        }
        Auth::Bearer(token) => {
            config.push_str(&format!(
                "header = {}\n",
                quoted(&format!("Authorization: bearer {token}"))?
            ));
        }
    }
    if request.method == "POST" {
        config.push_str("header = \"Content-Type: application/x-www-form-urlencoded\"\n");
        config.push_str(&format!("data-raw = {}\n", quoted(&form(&request.form))?));
    }
    Some(config)
}

/// `text` in double quotes with curl's config escapes, or `None` for a control character.
fn quoted(text: &str) -> Option<String> {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            c if c.is_control() => return None,
            c => out.push(c),
        }
    }
    out.push('"');
    Some(out)
}

fn form(fields: &[(&str, String)]) -> String {
    let encode = |text: &str| {
        text.bytes()
            .map(|b| match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                    (b as char).to_string()
                }
                b => format!("%{b:02X}"),
            })
            .collect::<String>()
    };
    fields
        .iter()
        .map(|(k, v)| format!("{}={}", encode(k), encode(v)))
        .collect::<Vec<_>>()
        .join("&")
}

/// The OAuth clients: compiled-in public defaults, each overridable by `device-client.json`.
#[derive(Clone, PartialEq, Eq)]
pub struct Clients {
    pub switch_id: String,
    pub switch_secret: String,
    pub launcher_id: String,
    pub launcher_secret: String,
}

impl std::fmt::Debug for Clients {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Clients(..)")
    }
}

impl Default for Clients {
    fn default() -> Self {
        Self {
            // Fortnite's Nintendo Switch client (fortniteNewSwitchGameClient), borrowed.
            switch_id: "98f7e42c2e3a4f86a74eb43fbb41ed39".into(),
            switch_secret: "0a2449a2-001a-451e-afec-3e812901c4d7".into(),
            // The launcher client Legendary signs in with (its egs.py, behaviour only).
            launcher_id: "34a02cf8f4414e29b15921876da36f9a".into(),
            launcher_secret: "daafbccc737745039dffe53d94fc76cf".into(),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ClientFile {
    version: u32,
    switch_client_id: Option<String>,
    switch_client_secret: Option<String>,
    launcher_client_id: Option<String>,
    launcher_client_secret: Option<String>,
}

impl Clients {
    /// The defaults with the overrides of `<root>/device-client.json`. A file that is a link,
    /// readable by others, of another owner or invalid is refused: the defaults apply and a
    /// line without any value is logged.
    pub fn load(root: &Path) -> Self {
        match Self::read(&root.join(CLIENT_FILE)) {
            Ok(clients) => clients,
            Err(reason) => {
                mygs_library::log::line(
                    "epic",
                    &format!("{CLIENT_FILE} refused ({reason}); using the built-in clients"),
                );
                Self::default()
            }
        }
    }

    fn read(path: &Path) -> Result<Self, &'static str> {
        let mut clients = Self::default();
        let meta = match std::fs::symlink_metadata(path) {
            Ok(meta) => meta,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(clients),
            Err(_) => return Err("unreadable"),
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err("not a regular file");
        }
        if meta.permissions().mode() & 0o077 != 0 {
            return Err("readable by others");
        }
        if meta.uid() != unsafe { libc::geteuid() } {
            return Err("another owner");
        }
        let file: ClientFile = read_json_limited(path, 64 * 1024)
            .ok()
            .flatten()
            .ok_or("invalid")?;
        if file.version != 1 {
            return Err("unknown version");
        }
        let valid = |v: &Option<String>| {
            v.as_ref().is_none_or(|v| {
                !v.is_empty()
                    && v.len() <= 256
                    && v.chars().all(|c| c.is_ascii_graphic() && c != ':')
            })
        };
        if ![
            &file.switch_client_id,
            &file.switch_client_secret,
            &file.launcher_client_id,
            &file.launcher_client_secret,
        ]
        .into_iter()
        .all(valid)
        {
            return Err("invalid value");
        }
        let set = |target: &mut String, value: Option<String>| {
            if let Some(value) = value {
                *target = value;
            }
        };
        set(&mut clients.switch_id, file.switch_client_id);
        set(&mut clients.switch_secret, file.switch_client_secret);
        set(&mut clients.launcher_id, file.launcher_client_id);
        set(&mut clients.launcher_secret, file.launcher_client_secret);
        Ok(clients)
    }

    fn switch(&self) -> Auth {
        Auth::Basic {
            id: self.switch_id.clone(),
            secret: self.switch_secret.clone(),
        }
    }

    fn launcher(&self) -> Auth {
        Auth::Basic {
            id: self.launcher_id.clone(),
            secret: self.launcher_secret.clone(),
        }
    }
}

/// A device code attempt in progress. `Debug` shows nothing: it holds live tokens.
pub struct Device {
    clients: Clients,
    /// The Switch client's own token, which asked for the device code.
    client_token: String,
    device_code: String,
    /// The activation page (`verification_uri_complete`), shown as the QR code and the link.
    pub url: String,
    /// Unix seconds.
    pub expires_at: u64,
    interval: Duration,
    next_poll: Instant,
}

impl std::fmt::Debug for Device {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Device(..)")
    }
}

pub enum Poll {
    Pending,
    /// The owner approved: the Switch session's access token.
    Approved(String),
}

fn connection() -> StoreError {
    StoreError::new(
        ErrorCategory::Temporary,
        CONNECTION_REQUIRED,
        "Could not reach Epic Games. Check the connection and retry",
    )
}

fn rejected() -> StoreError {
    StoreError::new(
        ErrorCategory::Account,
        SIGNIN_REJECTED,
        "Epic sign in did not complete. Sign in again",
    )
}

fn expired() -> StoreError {
    StoreError::new(
        ErrorCategory::Account,
        SIGNIN_EXPIRED,
        "The Epic code expired. Sign in again",
    )
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// The JSON body of a reply, or `None` when it is not JSON.
fn json(response: &HttpResponse) -> Option<Value> {
    serde_json::from_slice(&response.body).ok()
}

fn text(value: &Value, key: &str) -> Option<String> {
    value[key]
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 8192)
        .map(String::from)
}

/// Epic's error code, as `errorCode` (the account service's form) or `error` (OAuth's).
fn error_code(value: &Value) -> String {
    value["errorCode"]
        .as_str()
        .or_else(|| value["error"].as_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
}

async fn send(http: &dyn EpicHttp, request: HttpRequest) -> Result<HttpResponse, StoreError> {
    http.send(request).await.map_err(|error| {
        mygs_library::log::line(
            "epic",
            &format!(
                "device sign-in request failed: {}",
                mygs_library::log::redact(&format!("{error:#}"))
            ),
        );
        connection()
    })
}

/// Logs a refused reply by its status and Epic error code only.
fn refused(step: &str, response: &HttpResponse) -> StoreError {
    let code = json(response).map(|v| error_code(&v)).unwrap_or_default();
    let code: String = code
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_'))
        .take(120)
        .collect();
    mygs_library::log::line(
        "epic",
        &format!("device sign-in {step} refused: {} {code}", response.status),
    );
    if response.status >= 500 {
        connection()
    } else {
        rejected()
    }
}

/// Steps 1 and 2: the Switch client's token, then a device code for it.
pub async fn begin(http: &dyn EpicHttp, clients: Clients) -> Result<Device, StoreError> {
    let response = send(
        http,
        HttpRequest {
            method: "POST",
            url: format!("{OAUTH}/token"),
            auth: clients.switch(),
            form: vec![("grant_type", "client_credentials".into())],
        },
    )
    .await?;
    let client_token = (response.status == 200)
        .then(|| json(&response).and_then(|v| text(&v, "access_token")))
        .flatten()
        .ok_or_else(|| refused("client token", &response))?;
    let response = send(
        http,
        HttpRequest {
            method: "POST",
            url: format!("{OAUTH}/deviceAuthorization"),
            auth: Auth::Bearer(client_token.clone()),
            form: vec![("prompt", "login".into())],
        },
    )
    .await;
    let reply = response.and_then(|response| {
        let body = (response.status == 200)
            .then(|| json(&response))
            .flatten()
            .ok_or_else(|| refused("device code", &response))?;
        match (
            text(&body, "device_code"),
            text(&body, "verification_uri_complete"),
        ) {
            (Some(code), Some(url)) if url.starts_with("https://") => Ok((code, url, body)),
            _ => Err(rejected()),
        }
    });
    let (device_code, url, body) = match reply {
        Ok(reply) => reply,
        Err(error) => {
            kill(http, &client_token).await;
            return Err(error);
        }
    };
    let interval = Duration::from_secs(body["interval"].as_u64().unwrap_or(5).clamp(1, 60));
    Ok(Device {
        clients,
        client_token,
        device_code,
        url,
        expires_at: unix_now() + body["expires_in"].as_u64().unwrap_or(600).min(3600),
        interval,
        next_poll: Instant::now() + interval,
    })
}

/// Step 4: one poll. Polling before the interval is up answers `Pending` without calling
/// Epic. A terminal error is returned as is; the caller ends the attempt (`end`).
pub async fn poll(http: &dyn EpicHttp, device: &mut Device) -> Result<Poll, StoreError> {
    if unix_now() >= device.expires_at {
        return Err(expired());
    }
    let now = Instant::now();
    if now < device.next_poll {
        return Ok(Poll::Pending);
    }
    device.next_poll = now + device.interval;
    let response = send(
        http,
        HttpRequest {
            method: "POST",
            url: format!("{OAUTH}/token"),
            auth: device.clients.switch(),
            form: vec![
                ("grant_type", "device_code".into()),
                ("device_code", device.device_code.clone()),
            ],
        },
    )
    .await;
    // A lost poll (no answer, a server error, throttling) waits for the next one: only the
    // code's expiry or Epic's refusal ends the attempt.
    let Ok(response) = response else {
        return Ok(Poll::Pending);
    };
    if response.status >= 500 {
        refused("poll", &response);
        return Ok(Poll::Pending);
    }
    let body = json(&response).unwrap_or_default();
    if response.status == 200 {
        return text(&body, "access_token")
            .map(Poll::Approved)
            .ok_or_else(rejected);
    }
    let code = error_code(&body);
    if code.ends_with("authorization_pending") {
        Ok(Poll::Pending)
    } else if code.ends_with("slow_down") || code.ends_with("throttled") || response.status == 429 {
        device.interval += Duration::from_secs(SLOW_DOWN);
        device.next_poll = now + device.interval;
        Ok(Poll::Pending)
    } else if code.contains("expired") || code == "errors.com.epicgames.not_found" {
        // An expired device code is no longer found.
        Err(expired())
    } else {
        // Denied or cancelled on Epic's page, or any other refusal (a server error is a
        // connection problem).
        Err(refused("poll", &response))
    }
}

/// Step 5: the Switch session's exchange code, redeemed for Legendary's launcher client.
/// The reply is returned verbatim; it is Legendary's `user.json`.
pub async fn redeem(
    http: &dyn EpicHttp,
    clients: &Clients,
    switch_token: &str,
) -> Result<Value, StoreError> {
    let response = send(
        http,
        HttpRequest {
            method: "GET",
            url: format!("{OAUTH}/exchange"),
            auth: Auth::Bearer(switch_token.into()),
            form: vec![],
        },
    )
    .await?;
    let code = (response.status == 200)
        .then(|| json(&response).and_then(|v| text(&v, "code")))
        .flatten()
        .ok_or_else(|| refused("exchange", &response))?;
    let response = send(
        http,
        HttpRequest {
            method: "POST",
            url: format!("{OAUTH}/token"),
            auth: clients.launcher(),
            form: vec![
                ("grant_type", "exchange_code".into()),
                ("exchange_code", code),
                ("token_type", "eg1".into()),
            ],
        },
    )
    .await?;
    let user = (response.status == 200)
        .then(|| json(&response))
        .flatten()
        .filter(|v| {
            v["access_token"].is_string()
                && v["refresh_token"].is_string()
                && v["account_id"].is_string()
                && v["expires_at"].as_str().is_some_and(|at| at.ends_with('Z'))
        })
        .ok_or_else(|| refused("launcher session", &response))?;
    Ok(user)
}

/// Step 6: ends a session. A failure is logged and never fails the sign-in.
pub async fn kill(http: &dyn EpicHttp, token: &str) {
    // The token goes into the URL path: nothing that could change the path or query.
    if token.is_empty()
        || !token
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '~' | '.' | '_' | '-'))
    {
        mygs_library::log::line("epic", "Switch session not ended: unusable token");
        return;
    }
    let result = http
        .send(HttpRequest {
            method: "DELETE",
            url: format!("{OAUTH}/sessions/kill/{token}"),
            auth: Auth::Bearer(token.into()),
            form: vec![],
        })
        .await;
    match result {
        Ok(response) if (200..300).contains(&response.status) => {}
        Ok(response) => mygs_library::log::line(
            "epic",
            &format!("Switch session not ended: {}", response.status),
        ),
        Err(_) => mygs_library::log::line("epic", "Switch session not ended: no answer"),
    }
}

/// Ends an attempt: its Switch client token is killed.
pub async fn end(http: &dyn EpicHttp, device: Device) {
    kill(http, &device.client_token).await;
}

/// The whole of step 4 and 5 after an approval: redeem, then kill the Switch session and the
/// attempt whatever happened.
pub async fn finish(
    http: &dyn EpicHttp,
    device: Device,
    switch_token: String,
) -> Result<Value, StoreError> {
    let user = redeem(http, &device.clients, &switch_token).await;
    kill(http, &switch_token).await;
    end(http, device).await;
    user
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(auth: Auth) -> HttpRequest {
        HttpRequest {
            method: "POST",
            url: format!("{OAUTH}/token"),
            auth,
            form: vec![("device_code", "device secret&=".into())],
        }
    }

    #[test]
    fn secrets_go_into_curls_config_and_never_its_arguments() {
        let basic = request(Auth::Basic {
            id: "client-id".into(),
            secret: "client-secret".into(),
        });
        let config = curl_config(&basic).unwrap();
        assert!(config.contains("user = \"client-id:client-secret\""));
        assert!(config.contains("data-raw = \"device_code=device%20secret%26%3D\""));
        assert!(config.contains("proto = \"=https\""));
        let bearer = curl_config(&request(Auth::Bearer("bearer-token".into()))).unwrap();
        assert!(bearer.contains("header = \"Authorization: bearer bearer-token\""));
        let args = curl_args().join(" ");
        assert!(args.starts_with("-q --config -"), "{args}");
        for secret in ["client", "bearer", "device", "epicgames"] {
            assert!(!args.contains(secret), "{args}");
        }
        assert!(!format!("{basic:?}").contains("secret"));
    }

    #[test]
    fn unsafe_requests_are_not_written() {
        let mut plain = request(Auth::Bearer("t".into()));
        plain.url = "http://example.test/".into();
        assert!(curl_config(&plain).is_none());
        let injected = request(Auth::Bearer("t\nurl = https://evil.test".into()));
        assert!(curl_config(&injected).is_none());
        let mut get_with_body = request(Auth::Bearer("t".into()));
        get_with_body.method = "GET";
        assert!(curl_config(&get_with_body).is_none());
    }

    fn write(dir: &Path, text: &str, mode: u32) {
        let path = dir.join(CLIENT_FILE);
        let _ = std::fs::remove_file(&path);
        std::fs::write(&path, text).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    #[test]
    fn the_client_file_overrides_single_values_and_unsafe_files_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(Clients::load(dir.path()), Clients::default());
        write(
            dir.path(),
            r#"{"version":1,"switch_client_id":"other-switch","launcher_client_secret":"other-secret"}"#,
            0o600,
        );
        let clients = Clients::load(dir.path());
        assert_eq!(clients.switch_id, "other-switch");
        assert_eq!(clients.launcher_secret, "other-secret");
        assert_eq!(clients.switch_secret, Clients::default().switch_secret);
        assert_eq!(clients.launcher_id, Clients::default().launcher_id);
        // Readable by others: refused, the defaults apply.
        write(
            dir.path(),
            r#"{"version":1,"switch_client_id":"other-switch"}"#,
            0o644,
        );
        assert_eq!(Clients::load(dir.path()), Clients::default());
        // A link: refused even to a private file.
        let target = dir.path().join("target.json");
        std::fs::write(&target, r#"{"version":1,"switch_client_id":"linked"}"#).unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600)).unwrap();
        std::fs::remove_file(dir.path().join(CLIENT_FILE)).unwrap();
        std::os::unix::fs::symlink(&target, dir.path().join(CLIENT_FILE)).unwrap();
        assert_eq!(Clients::load(dir.path()), Clients::default());
        // An unknown version or a value curl could misread.
        std::fs::remove_file(dir.path().join(CLIENT_FILE)).unwrap();
        write(dir.path(), r#"{"version":2,"switch_client_id":"x"}"#, 0o600);
        assert_eq!(Clients::load(dir.path()), Clients::default());
        write(
            dir.path(),
            r#"{"version":1,"switch_client_id":"a:b"}"#,
            0o600,
        );
        assert_eq!(Clients::load(dir.path()), Clients::default());
    }
}
