//! Local, bounded diagnostic lines. No credentials or log text enter diagnostics exports.
use std::{
    borrow::Cow,
    future::Future,
    io::Write,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};

const LINE_LIMIT: usize = 4096;
const MARKER: &str = " [truncated]";
static PROCESS: OnceLock<String> = OnceLock::new();
/// When the last write failed, in Unix seconds; 0 while the sink works.
static SINK_FAILED: AtomicU64 = AtomicU64::new(0);
/// How long a failed sink is left alone: a full disk can have space again.
const SINK_RETRY: u64 = 60;
/// `u8::MAX` until first read: then the environment value, else normal.
static LEVEL: AtomicU8 = AtomicU8::new(u8::MAX);
/// The environment value that overrides the `hosting.log_level` setting.
pub const LEVEL_ENV: &str = "MYGS_LOG_LEVEL";

/// How much the host and its children write (`hosting.log_level`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    /// Problems only.
    Quiet,
    /// Today's output.
    Normal,
    /// Normal plus per-area traces and unthrottled child output.
    Detailed,
}
impl Level {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim() {
            "quiet" => Some(Self::Quiet),
            "normal" => Some(Self::Normal),
            "detailed" => Some(Self::Detailed),
            _ => None,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Quiet => "quiet",
            Self::Normal => "normal",
            Self::Detailed => "detailed",
        }
    }
}
fn env_level() -> Option<Level> {
    Level::parse(&std::env::var(LEVEL_ENV).ok()?)
}
pub fn level() -> Level {
    match LEVEL.load(Ordering::Relaxed) {
        0 => Level::Quiet,
        1 => Level::Normal,
        2 => Level::Detailed,
        _ => {
            let level = env_level().unwrap_or(Level::Normal);
            LEVEL.store(level as u8, Ordering::Relaxed);
            level
        }
    }
}
/// Apply the stored setting; `MYGS_LOG_LEVEL` in the environment wins over it.
pub fn set_level(setting: &str) {
    let level = env_level()
        .or_else(|| Level::parse(setting))
        .unwrap_or(Level::Normal);
    LEVEL.store(level as u8, Ordering::Relaxed);
}
/// What quiet keeps.
// shortcut: lines carry no severity, so quiet keeps panics and lines that read as a problem;
// give `line` a severity if quiet needs to be exact.
fn problem(component: &str, message: &str) -> bool {
    let message = message.to_ascii_lowercase();
    component == "panic"
        || [
            "fail",
            "error",
            "refus",
            "cannot",
            "could not",
            "unable",
            "lost",
            "timed out",
            "denied",
            "crash",
        ]
        .iter()
        .any(|word| message.contains(word))
}

pub fn account(value: &str) -> String {
    crate::sha256_hex(value)[..8].to_owned()
}

/// Redact named values before token scanning, including short secrets and account ids.
pub fn redact(value: &str) -> Cow<'_, str> {
    const SECRETS: &[&str] = &[
        "refresh_token",
        "refreshtoken",
        "access_token",
        "accesstoken",
        "token",
        "password",
        "code",
        "authorization",
        "cookie",
        "guard",
        "sentry",
        "connectcache",
    ];
    const ACCOUNTS: &[&str] = &[
        "steam_id",
        "steamid",
        "account_id",
        "accountid",
        "epicaccountid",
    ];
    let bytes = value.as_bytes();
    let mut fields = String::new();
    let mut copied = 0;
    let mut at = 0;
    while at < bytes.len() {
        if !bytes[at].is_ascii_alphabetic() {
            at += 1;
            continue;
        }
        let begin = at;
        while at < bytes.len() && (bytes[at].is_ascii_alphanumeric() || bytes[at] == b'_') {
            at += 1;
        }
        let key = value[begin..at].to_ascii_lowercase();
        if !SECRETS.contains(&key.as_str()) && !ACCOUNTS.contains(&key.as_str()) {
            continue;
        }
        let mut pos = at;
        if matches!(bytes.get(pos), Some(b'"' | b'\'')) {
            pos += 1;
        }
        while bytes.get(pos).is_some_and(u8::is_ascii_whitespace) {
            pos += 1;
        }
        if !matches!(bytes.get(pos), Some(b':' | b'=')) {
            continue;
        }
        pos += 1;
        while bytes.get(pos).is_some_and(u8::is_ascii_whitespace) {
            pos += 1;
        }
        let quote = bytes
            .get(pos)
            .copied()
            .filter(|b| matches!(b, b'"' | b'\''));
        if quote.is_some() {
            pos += 1;
        }
        let secret_start = pos;
        if let Some(quote) = quote {
            while pos < bytes.len() && bytes[pos] != quote {
                if bytes[pos] == b'\\' && pos + 1 < bytes.len() {
                    pos += 1;
                }
                pos += 1;
            }
        } else if matches!(bytes.get(pos), Some(b'{' | b'[')) {
            // Whole structured secret values, such as ConnectCache, are private.
            let opening = bytes[pos];
            let closing = if opening == b'{' { b'}' } else { b']' };
            let mut depth = 0usize;
            let mut quoted = None;
            let mut escaped = false;
            loop {
                if let Some(&byte) = bytes.get(pos) {
                    if let Some(quote) = quoted {
                        if escaped {
                            escaped = false;
                        } else if byte == b'\\' {
                            escaped = true;
                        } else if byte == quote {
                            quoted = None;
                        }
                        pos += 1;
                        continue;
                    }
                    if matches!(byte, b'"' | b'\'') {
                        quoted = Some(byte);
                        pos += 1;
                        continue;
                    }
                }
                match bytes.get(pos) {
                    Some(b) if *b == opening => depth += 1,
                    Some(b) if *b == closing => {
                        depth -= 1;
                        if depth == 0 {
                            pos += 1;
                            break;
                        }
                    }
                    None => break,
                    _ => {}
                }
                pos += 1;
            }
        } else {
            let header = matches!(key.as_str(), "authorization" | "cookie");
            while pos < bytes.len()
                && !matches!(bytes[pos], b'&' | b',' | b'}' | b'\n' | b'\r')
                && (header || !bytes[pos].is_ascii_whitespace())
            {
                pos += 1;
            }
        }
        if secret_start == pos {
            continue;
        }
        fields.push_str(&value[copied..secret_start]);
        if ACCOUNTS.contains(&key.as_str()) {
            let identity = &value[secret_start..pos];
            if identity.len() == 8 && identity.bytes().all(|b| b.is_ascii_hexdigit()) {
                fields.push_str(identity);
            } else {
                fields.push_str(&account(identity));
            }
        } else {
            fields.push_str("[redacted]");
        }
        copied = pos;
        at = pos;
    }
    fields.push_str(&value[copied..]);
    let mut private_paths = String::new();
    let mut copied = 0;
    let bytes = fields.as_bytes();
    let mut at = 0;
    while at < bytes.len() {
        if !bytes[at].is_ascii_digit() {
            at += 1;
            continue;
        }
        let begin = at;
        while at < bytes.len() && bytes[at].is_ascii_digit() {
            at += 1;
        }
        if at - begin == 17 && fields[begin..at].starts_with("7656") {
            private_paths.push_str(&fields[copied..begin]);
            private_paths.push_str(&account(&fields[begin..at]));
            copied = at;
        }
    }
    private_paths.push_str(&fields[copied..]);
    let fields = private_paths;
    let bytes = fields.as_bytes();
    let mut result = String::new();
    let mut copied = 0;
    let mut at = 0;
    while at < bytes.len() {
        if !token_byte(bytes[at]) {
            at += 1;
            continue;
        }
        let begin = at;
        while at < bytes.len() && (token_byte(bytes[at]) || bytes[at] == b'.') {
            at += 1;
        }
        let token = &fields[begin..at];
        // Keep ordinary paths useful, but never exempt long components. A leading
        // slash alone is also valid base64 and is not evidence of a filesystem path.
        let path = token.contains('/')
            && (token.contains('.')
                || [
                    "/home/", "/tmp/", "/run/", "/var/", "/usr/", "/opt/", "/etc/", "/dev/",
                ]
                .iter()
                .any(|root| token.starts_with(root)));
        let long = token.split('.').any(|part| part.len() >= 32);
        let jwt_parts: Vec<_> = token.trim_end_matches('.').split('.').collect();
        let jwt = jwt_parts.len() == 3
            && jwt_parts[0].len() >= 3
            && jwt_parts[1].len() >= 3
            && jwt_parts[2].len() >= 4
            && jwt_parts.iter().all(|part| {
                part.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
            });
        if jwt || (long && !path) {
            result.push_str(&fields[copied..begin]);
            result.push_str("[redacted]");
            copied = at;
        } else if path && long {
            let cleaned = token
                .split('/')
                .map(|component| {
                    if component.len() == 32 && component.bytes().all(|b| b.is_ascii_hexdigit()) {
                        account(component)
                    } else if component.split('.').any(|part| part.len() >= 32) {
                        "[redacted]".into()
                    } else {
                        component.into()
                    }
                })
                .collect::<Vec<String>>()
                .join("/");
            if cleaned != token {
                result.push_str(&fields[copied..begin]);
                result.push_str(&cleaned);
                copied = at;
            }
        }
    }
    result.push_str(&fields[copied..]);
    if result == value {
        Cow::Borrowed(value)
    } else {
        Cow::Owned(result)
    }
}
fn token_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'_' | b'-')
}

/// The UTC date of `now`, `YYYY-MM-DD`.
pub fn date(now: SystemTime) -> String {
    timestamp(now)[..10].to_owned()
}

fn timestamp(now: SystemTime) -> String {
    let time = now.duration_since(UNIX_EPOCH).unwrap_or_default();
    let seconds = time.as_secs();
    let days = (seconds / 86400) as i64 + 719468;
    let era = days / 146097;
    let doe = days - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    year += i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        seconds / 3600 % 24,
        seconds / 60 % 60,
        seconds % 60,
        time.subsec_millis()
    )
}
fn formatted(process: &str, pid: u32, component: &str, message: &str, now: SystemTime) -> String {
    let message = redact(message).replace(['\n', '\r'], " ");
    let mut output = format!("{} {process}[{pid}] {component} {message}", timestamp(now));
    if output.len() >= LINE_LIMIT {
        let mut end = LINE_LIMIT - MARKER.len() - 1;
        while !output.is_char_boundary(end) {
            end -= 1;
        }
        output.truncate(end);
        output.push_str(MARKER);
    }
    output.push('\n');
    output
}
/// A bounded line, written under the stderr lock. A closed/full sink must not panic.
pub fn line(component: &str, message: &str) {
    let now = SystemTime::now();
    let seconds = now.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    if sink_waits(&SINK_FAILED, seconds)
        || (level() == Level::Quiet && !problem(component, message))
    {
        return;
    }
    let process = PROCESS.get_or_init(|| {
        std::env::current_exe()
            .ok()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .unwrap_or_else(|| "mygs".into())
    });
    let output = formatted(process, std::process::id(), component, message, now);
    write_line(
        &mut std::io::stderr().lock(),
        output.as_bytes(),
        &SINK_FAILED,
        seconds,
    );
}
/// The clock can be set back, so any distance from the failure counts.
fn sink_waits(failed: &AtomicU64, now: u64) -> bool {
    let at = failed.load(Ordering::Relaxed);
    at != 0 && now.abs_diff(at) < SINK_RETRY
}
fn write_line(writer: &mut impl Write, bytes: &[u8], failed: &AtomicU64, now: u64) {
    if sink_waits(failed, now) {
        return;
    }
    // The failed write may have left a fragment: the first line after it starts a new one.
    let fresh: Vec<u8>;
    let bytes = if failed.load(Ordering::Relaxed) == 0 {
        bytes
    } else {
        fresh = [b"\n".as_slice(), bytes].concat();
        fresh.as_slice()
    };
    // A partial write must not append a second fragment between another process's lines.
    // An interrupted write wrote nothing, so retrying it keeps the line whole.
    let mut result = writer.write(bytes);
    for _ in 0..3 {
        if !matches!(&result, Err(error) if error.kind() == std::io::ErrorKind::Interrupted) {
            break;
        }
        result = writer.write(bytes);
    }
    let written = matches!(result, Ok(written) if written == bytes.len());
    failed.store(if written { 0 } else { now }, Ordering::Relaxed);
}
pub fn install_panic_hook(process: &'static str) {
    let _ = PROCESS.set(process.into());
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let message = info.to_string();
        line("panic", &message);
        // IF-LOG-5 takes precedence over invoking a prior hook with a raw secret.
        // The runtime still unwinds/aborts normally. Ordinary panic hooks are unchanged.
        if redact(&message) == message {
            previous(info);
        } else if std::env::var("RUST_BACKTRACE").is_ok_and(|value| value != "0")
            || std::env::var("RUST_LIB_BACKTRACE").is_ok_and(|value| value != "0")
        {
            line(
                "panic",
                &std::backtrace::Backtrace::force_capture().to_string(),
            );
        }
    }));
}

#[derive(Clone, Copy)]
pub struct CaptureLimits {
    window: Option<Duration>,
    skip: fn(&str) -> bool,
}
impl CaptureLimits {
    pub fn with_skip(mut self, skip: fn(&str) -> bool) -> Self {
        self.skip = skip;
        self
    }
    pub fn short_lived() -> Self {
        Self {
            window: None,
            skip: |_| false,
        }
    }
    pub fn long_lived() -> Self {
        Self {
            window: Some(Duration::from_secs(600)),
            skip: |_| false,
        }
    }
}
/// Also used by children whose existing readers parse progress before logging.
pub struct CaptureLog {
    component: String,
    context: String,
    limits: CaptureLimits,
    window: Instant,
    second: Instant,
    lines: usize,
    burst: usize,
    suppressed: usize,
    /// The last suppressed lines: a failing tool prints its error last, often in the same
    /// burst as a traceback (Legendary on ARK, 20 Dec 2026), so they are logged at the end.
    tail: std::collections::VecDeque<String>,
}
/// How many suppressed lines a capture logs when it finishes.
const CAPTURE_TAIL: usize = 8;
impl CaptureLog {
    pub fn new(
        component: impl Into<String>,
        context: impl Into<String>,
        limits: CaptureLimits,
    ) -> Self {
        let now = Instant::now();
        Self {
            component: component.into(),
            context: context.into(),
            limits,
            window: now,
            second: now,
            lines: 0,
            burst: 0,
            suppressed: 0,
            tail: std::collections::VecDeque::new(),
        }
    }
    fn accepts(&mut self, now: Instant) -> bool {
        if level() == Level::Detailed {
            return true;
        }
        if self
            .limits
            .window
            .is_some_and(|window| now.duration_since(self.window) >= window)
        {
            self.finish();
            self.window = now;
            self.lines = 0;
        }
        if now.duration_since(self.second) >= Duration::from_secs(1) {
            self.second = now;
            self.burst = 0;
        }
        if self.lines >= 200 || self.burst >= 20 {
            self.suppressed += 1;
            return false;
        }
        self.lines += 1;
        self.burst += 1;
        true
    }
    pub fn push(&mut self, message: &str) {
        if (self.limits.skip)(message) {
            return;
        }
        if self.accepts(Instant::now()) {
            line(&self.component, &format!("{} {message}", self.context));
        } else {
            if self.tail.len() == CAPTURE_TAIL {
                self.tail.pop_front();
            }
            self.tail.push_back(message.to_owned());
        }
    }
    pub fn finish(&mut self) {
        if self.suppressed != 0 {
            line(
                &self.component,
                &format!(
                    "{} suppressed {} additional stderr lines; the last {}:",
                    self.context,
                    self.suppressed,
                    self.tail.len()
                ),
            );
            for message in self.tail.drain(..) {
                line(&self.component, &format!("{} {message}", self.context));
            }
            self.suppressed = 0;
        }
    }
}
impl Drop for CaptureLog {
    fn drop(&mut self) {
        self.finish();
    }
}
/// Always drain to EOF, even after the output budget is exhausted or a line is huge.
pub async fn capture<R: AsyncRead + Unpin>(
    reader: R,
    component: &str,
    context: &str,
    limits: CaptureLimits,
) {
    let mut reader = BufReader::new(reader);
    let mut log = CaptureLog::new(component, context, limits);
    let mut pending = Vec::new();
    while let Ok(buffer) = reader.fill_buf().await {
        if buffer.is_empty() {
            if !pending.is_empty() {
                log.push(&String::from_utf8_lossy(&pending));
            }
            break;
        }
        let end = buffer
            .iter()
            .position(|b| *b == b'\n')
            .map_or(buffer.len(), |n| n + 1);
        let newline = buffer[end - 1] == b'\n';
        let keep = end.min(16 * 1024 - pending.len());
        pending.extend_from_slice(&buffer[..keep]);
        reader.consume(end);
        if newline {
            log.push(String::from_utf8_lossy(&pending).trim_end());
            pending.clear();
        }
    }
}

#[derive(Clone)]
pub struct LaunchTimeline(Arc<LaunchState>);
struct LaunchState {
    id: String,
    game: String,
    started: Instant,
    wall_started_ms: u64,
    elapsed_base: Duration,
    details: Mutex<(Duration, String)>,
    ended: AtomicBool,
    /// A warm-up, not a launch: its stages are gathered and said in one line at its end.
    warm_up: bool,
}
static SEQUENCE: AtomicU64 = AtomicU64::new(1);
tokio::task_local! { static LAUNCH: LaunchTimeline; }
impl LaunchTimeline {
    pub fn new(game: impl Into<String>) -> Self {
        Self::begin(game.into(), false)
    }
    /// The steps of getting a game ready ahead of its launch. Nothing is written until
    /// its `end` stage; one that is dropped before that says nothing.
    pub fn warm_up(game: impl Into<String>) -> Self {
        Self::begin(game.into(), true)
    }
    fn begin(game: String, warm_up: bool) -> Self {
        let now = Instant::now();
        Self(Arc::new(LaunchState {
            id: format!(
                "{}-{}",
                std::process::id(),
                SEQUENCE.fetch_add(1, Ordering::Relaxed)
            ),
            game,
            started: now,
            wall_started_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64,
            elapsed_base: Duration::ZERO,
            details: Mutex::new((Duration::ZERO, String::new())),
            ended: AtomicBool::new(false),
            warm_up,
        }))
    }
    pub fn id(&self) -> &str {
        &self.0.id
    }
    pub async fn scope<F: Future>(&self, future: F) -> F::Output {
        LAUNCH.scope(self.clone(), future).await
    }
    /// Context only travels over MyGS's existing private local sockets.
    pub fn context(&self) -> serde_json::Value {
        let state = self.0.details.lock().unwrap_or_else(|p| p.into_inner());
        serde_json::json!({"id": self.id(), "game": self.0.game, "startedMs": self.0.wall_started_ms,
            "lastElapsedMs": state.0.as_millis() as u64, "routing": state.1})
    }
    pub fn from_context(value: &serde_json::Value) -> Option<Self> {
        let id = value["id"].as_str()?;
        let game = value["game"].as_str()?;
        let routing = value["routing"].as_str()?;
        if id.len() > 64
            || !id.bytes().all(|b| b.is_ascii_digit() || b == b'-')
            || game.len() > 256
            || routing.len() > 4096
        {
            return None;
        }
        let started = value["startedMs"].as_u64()?;
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()?
            .as_millis() as u64;
        let elapsed = Duration::from_millis(now_ms.saturating_sub(started));
        let last = Duration::from_millis(value["lastElapsedMs"].as_u64()?).min(elapsed);
        Some(Self(Arc::new(LaunchState {
            id: id.into(),
            game: game.into(),
            started: Instant::now(),
            wall_started_ms: started,
            elapsed_base: elapsed,
            details: Mutex::new((last, routing.into())),
            ended: AtomicBool::new(false),
            warm_up: false,
        })))
    }
    pub fn ended(&self) -> bool {
        self.0.ended.load(Ordering::Relaxed)
    }
    pub fn stage(&self, name: &str, details: &str) {
        self.record(name, details, None);
    }
    fn record(&self, name: &str, details: &str, duration: Option<Duration>) {
        if name == "end" && self.0.ended.swap(true, Ordering::Relaxed) {
            return;
        }
        let elapsed = self.0.elapsed_base + self.0.started.elapsed();
        let Ok(mut state) = self.0.details.lock() else {
            return;
        };
        if self.0.warm_up {
            let took = duration
                .unwrap_or_else(|| elapsed.saturating_sub(state.0))
                .as_millis();
            state.0 = elapsed;
            if name == "end" {
                line(
                    "launch",
                    &format!(
                        "warmup={} game={} elapsed_ms={} {details}{}",
                        self.id(),
                        short_id(&self.0.game),
                        elapsed.as_millis(),
                        state.1
                    ),
                );
            } else {
                let name = name.strip_prefix("prepare.").unwrap_or(name);
                state.1.push_str(&format!(" {name}_ms={took}"));
            }
            return;
        }
        if name == "resolve" && !details.is_empty() {
            state.1.push(' ');
            state.1.push_str(details);
        }
        let routing = if matches!(name, "end" | "resolve") {
            state.1.as_str()
        } else {
            ""
        };
        let details = if name == "resolve" { "" } else { details };
        line(
            "launch",
            &format!(
                "launch={} game={} stage={name} elapsed_ms={} duration_ms={} {details}{routing}",
                self.id(),
                short_id(&self.0.game),
                elapsed.as_millis(),
                duration
                    .unwrap_or_else(|| elapsed.saturating_sub(state.0))
                    .as_millis()
            ),
        );
        state.0 = elapsed;
    }
}
/// Public job and game identifiers use a stable prefix, separate from secret tokens.
pub fn short_id(value: &str) -> String {
    value.chars().take(16).collect()
}

pub fn stage(name: &str, details: &str) {
    let _ = LAUNCH.try_with(|timeline| timeline.stage(name, details));
}
/// A measured aggregate may include nested stages, so its duration is explicit.
pub fn stage_with_duration(name: &str, details: &str, duration: Duration) {
    let _ = LAUNCH.try_with(|timeline| timeline.record(name, details, Some(duration)));
}
pub fn current_launch() -> Option<LaunchTimeline> {
    LAUNCH.try_with(Clone::clone).ok()
}

/// Launch stages the owner sees on the launch strip, in launch order.
pub const LAUNCH_STAGES: [&str; 8] = [
    "checking",
    "starting_steam",
    "signing_in",
    // Steam's first-run setup of a game (its install scripts): "Setting up Steam".
    "setting_up_steam",
    "installing_requirements",
    "syncing_saves",
    "starting_game",
    "playing",
];
const PROGRESS: &str = "launch-progress";
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LaunchProgress {
    Stage(&'static str),
    Stages(Vec<&'static str>),
    /// The game was prepared offline.
    Offline,
    /// What to say about the current step: `slow`, `repeat`, or `None` for nothing.
    Note(Option<&'static str>),
}
fn known_stage(name: &str) -> Option<&'static str> {
    LAUNCH_STAGES.into_iter().find(|stage| *stage == name)
}
fn known_note(code: &str) -> Option<Option<&'static str>> {
    match code {
        "slow" => Some(Some("slow")),
        "repeat" => Some(Some("repeat")),
        "none" => Some(None),
        _ => None,
    }
}
/// Launch progress announced in this process, for a stream worker that prepares the game
/// itself and so has no launcher log to read.
static PROGRESS_EVENTS: OnceLock<tokio::sync::broadcast::Sender<LaunchProgress>> = OnceLock::new();
/// Every launch progress event announced in this process from now on.
pub fn launch_progress_events() -> tokio::sync::broadcast::Receiver<LaunchProgress> {
    PROGRESS_EVENTS
        .get_or_init(|| tokio::sync::broadcast::channel(64).0)
        .subscribe()
}
fn announce(progress: LaunchProgress) {
    if let Some(events) = PROGRESS_EVENTS.get() {
        // Nobody listening is the normal case.
        let _ = events.send(progress);
    }
}
/// The launcher's current stage, read by the host from the launcher's log line.
pub fn launch_stage(stage: &str) {
    if let Some(stage) = known_stage(stage) {
        line(PROGRESS, &format!("stage={stage}"));
        announce(LaunchProgress::Stage(stage));
    }
}
/// The stages this launch goes through, announced once before the first stage.
pub fn launch_stages(stages: &[&str]) {
    line(PROGRESS, &format!("stages={}", stages.join(",")));
    if let Some(stages) = stages.iter().map(|stage| known_stage(stage)).collect() {
        announce(LaunchProgress::Stages(stages));
    }
}
/// The game plays offline; the status line says so.
pub fn launch_offline() {
    line(PROGRESS, "offline");
    announce(LaunchProgress::Offline);
}
/// The note on the current step: `slow`, `repeat` or `none`.
pub fn launch_note(code: &str) {
    if let Some(note) = known_note(code) {
        line(PROGRESS, &format!("note={code}"));
        announce(LaunchProgress::Note(note));
    }
}
/// A launch progress line written by `launch_stage`, `launch_stages`, `launch_offline` or
/// `launch_note`; other lines are `None`.
pub fn parse_launch_progress(text: &str) -> Option<LaunchProgress> {
    let mut words = text.split(' ');
    let (_time, process, component, message) =
        (words.next()?, words.next()?, words.next()?, words.next()?);
    if component != PROGRESS || !process.ends_with(']') || words.next().is_some() {
        return None;
    }
    if message == "offline" {
        return Some(LaunchProgress::Offline);
    }
    if let Some(stage) = message.strip_prefix("stage=") {
        return known_stage(stage).map(LaunchProgress::Stage);
    }
    if let Some(note) = message.strip_prefix("note=") {
        return known_note(note).map(LaunchProgress::Note);
    }
    let stages = message
        .strip_prefix("stages=")?
        .split(',')
        .map(known_stage)
        .collect::<Option<Vec<_>>>()?;
    let ordered = stages.windows(2).all(|pair| {
        LAUNCH_STAGES.iter().position(|s| *s == pair[0])
            < LAUNCH_STAGES.iter().position(|s| *s == pair[1])
    });
    (ordered && !stages.is_empty()).then_some(LaunchProgress::Stages(stages))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn launch_progress_lines_round_trip_and_reject_anything_else() {
        let now = UNIX_EPOCH + Duration::from_secs(1_762_950_000);
        let stage = formatted("myhost", 7, PROGRESS, "stage=syncing_saves", now);
        assert_eq!(
            parse_launch_progress(stage.trim_end()),
            Some(LaunchProgress::Stage("syncing_saves"))
        );
        let stages = formatted(
            "myhost",
            7,
            PROGRESS,
            "stages=checking,starting_game,playing",
            now,
        );
        assert_eq!(
            parse_launch_progress(stages.trim_end()),
            Some(LaunchProgress::Stages(vec![
                "checking",
                "starting_game",
                "playing"
            ]))
        );
        for message in [
            "stage=unknown",
            "stages=playing,checking",
            "stages=",
            "stage=playing extra",
        ] {
            let text = formatted("myhost", 7, PROGRESS, message, now);
            assert_eq!(parse_launch_progress(text.trim_end()), None, "{message}");
        }
        let offline = formatted("myhost", 7, PROGRESS, "offline", now);
        assert_eq!(
            parse_launch_progress(offline.trim_end()),
            Some(LaunchProgress::Offline)
        );
        let other = formatted("myhost", 7, "launch", "stage=playing", now);
        assert_eq!(parse_launch_progress(other.trim_end()), None);
    }
    #[test]
    fn launch_notes_round_trip_and_sign_in_is_a_stage_after_starting_steam() {
        let now = UNIX_EPOCH + Duration::from_secs(1_762_950_000);
        for (code, note) in [
            ("slow", Some("slow")),
            ("repeat", Some("repeat")),
            ("none", None),
        ] {
            let text = formatted("myhost", 7, PROGRESS, &format!("note={code}"), now);
            assert_eq!(
                parse_launch_progress(text.trim_end()),
                Some(LaunchProgress::Note(note))
            );
        }
        let unknown = formatted("myhost", 7, PROGRESS, "note=waiting", now);
        assert_eq!(parse_launch_progress(unknown.trim_end()), None);
        let stages = formatted(
            "myhost",
            7,
            PROGRESS,
            "stages=starting_steam,signing_in,syncing_saves",
            now,
        );
        assert!(parse_launch_progress(stages.trim_end()).is_some());
    }
    #[test]
    fn progress_announced_in_this_process_reaches_a_subscriber() {
        let mut events = launch_progress_events();
        launch_stage("signing_in");
        launch_stage("unknown");
        launch_note("repeat");
        launch_note("waiting");
        launch_note("none");
        launch_stages(&["checking", "playing"]);
        launch_offline();
        // Other tests share the process-wide channel: look only at this test's own events.
        let mut seen = Vec::new();
        while let Ok(event) = events.try_recv() {
            seen.push(event);
        }
        for expected in [
            LaunchProgress::Stage("signing_in"),
            LaunchProgress::Note(Some("repeat")),
            LaunchProgress::Note(None),
            LaunchProgress::Stages(vec!["checking", "playing"]),
            LaunchProgress::Offline,
        ] {
            assert!(seen.contains(&expected), "{expected:?}");
        }
    }
    #[test]
    fn log_levels_parse_and_quiet_keeps_problems() {
        for level in [Level::Quiet, Level::Normal, Level::Detailed] {
            assert_eq!(Level::parse(level.name()), Some(level));
        }
        assert_eq!(Level::parse("verbose"), None);
        assert!(problem("panic", "anything"));
        assert!(problem("host", "Capture worker Failed to start"));
        assert!(problem("stream", "connection lost"));
        assert!(!problem("host", "Quiet mode ended: scheduled work resumed"));
        // Nothing in the tests sets a level, so the process keeps today's output.
        assert_eq!(level(), Level::Normal);
    }

    #[test]
    fn secret_fields_and_token_shapes_are_redacted() {
        for field in [
            "refresh_token",
            "refreshtoken",
            "access_token",
            "accesstoken",
            "token",
            "password",
            "code",
            "authorization",
            "cookie",
            "guard",
            "sentry",
            "ConnectCache",
        ] {
            for text in [
                format!(r#"{{"{field}":"secret-value"}}"#),
                format!("{field}=secret-value"),
                format!("{field}: secret-value"),
                format!("https://example.test/?{field}=secret-value&ok=yes"),
            ] {
                assert!(!redact(&text).contains("secret-value"), "{field}");
            }
        }
        for secret in [
            "abcdef0123456789abcdef0123456789abcd",
            "abcdefghijklmnopqrstuvwxyz0123456789+/==",
            "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjMifQ.signature",
        ] {
            assert!(!redact(secret).contains(secret));
        }
        assert!(!redact("Authorization: Bearer short-secret").contains("short-secret"));
        assert!(!redact("Cookie: session=short; other=value").contains("short"));
    }
    #[test]
    fn ordinary_paths_messages_and_account_hashes_are_preserved() {
        let text = "failed to open /home/user/.local/share/mygs/game/data.dat: permission denied";
        assert_eq!(redact(text), text);
        let text = "store request failed error=signin-out-of-order";
        assert_eq!(redact(text), text);
        assert_eq!(
            redact("steam_id=76561198000000000"),
            format!("steam_id={}", account("76561198000000000"))
        );
        assert_eq!(
            redact("account_id=abcdef0123456789abcdef0123456789"),
            format!("account_id={}", account("abcdef0123456789abcdef0123456789"))
        );
    }
    #[test]
    fn line_format_bounds_utf8_and_one_write() {
        let rendered = formatted(
            "myhost",
            42,
            "launch",
            "hello\nworld",
            UNIX_EPOCH + Duration::from_millis(1794284643512),
        );
        assert_eq!(
            rendered,
            "2026-11-10T04:24:03.512Z myhost[42] launch hello world\n"
        );
        let long = formatted("myhost", 42, "launch", &"é ".repeat(4096), UNIX_EPOCH);
        assert!(long.len() <= 4096);
        assert!(long.ends_with(" [truncated]\n"));
        struct Writer {
            writes: usize,
        }
        impl Write for Writer {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.writes += 1;
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let mut writer = Writer { writes: 0 };
        write_line(&mut writer, rendered.as_bytes(), &AtomicU64::new(0), 100);
        assert_eq!(writer.writes, 1);
    }
    #[test]
    fn interrupted_line_write_is_retried_once_complete() {
        struct Interrupted(usize, Vec<u8>);
        impl Write for Interrupted {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0 += 1;
                if self.0 == 1 {
                    return Err(std::io::ErrorKind::Interrupted.into());
                }
                self.1.extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let mut sink = Interrupted(0, Vec::new());
        let failed = AtomicU64::new(0);
        write_line(&mut sink, b"first\n", &failed, 100);
        assert!(
            failed.load(Ordering::Relaxed) == 0,
            "a signal is not a broken sink"
        );
        assert_eq!(sink.1, b"first\n");
    }
    #[test]
    fn partial_line_write_disables_sink_without_retrying() {
        struct Partial(usize);
        impl Write for Partial {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0 += 1;
                Ok(bytes.len().min(1))
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let mut sink = Partial(0);
        let failed = AtomicU64::new(0);
        write_line(&mut sink, b"first\n", &failed, 100);
        assert_eq!(sink.0, 1, "a partial line must not be retried");
        assert_eq!(failed.load(Ordering::Relaxed), 100);
        write_line(&mut sink, b"second\n", &failed, 159);
        assert_eq!(sink.0, 1, "a failed sink is left alone for a minute");
    }
    #[test]
    fn a_failed_sink_is_tried_again_after_a_minute_on_a_fresh_line() {
        /// A full disk that took three bytes, then has space again.
        #[derive(Default)]
        struct Disk(Vec<u8>, bool);
        impl Write for Disk {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                let taken = if self.1 { bytes.len() } else { 3 };
                self.0.extend_from_slice(&bytes[..taken]);
                Ok(taken)
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let mut disk = Disk::default();
        let failed = AtomicU64::new(0);
        write_line(&mut disk, b"first\n", &failed, 100);
        disk.1 = true;
        write_line(&mut disk, b"lost\n", &failed, 130);
        write_line(&mut disk, b"second\n", &failed, 160);
        write_line(&mut disk, b"third\n", &failed, 161);
        assert_eq!(disk.0, b"fir\nsecond\nthird\n");
        // A clock set back does not silence the log until it catches up.
        failed.store(1_000_000, Ordering::Relaxed);
        write_line(&mut disk, b"fourth\n", &failed, 200);
        assert!(disk.0.ends_with(b"third\n\nfourth\n"));
    }
    #[test]
    fn a_capture_keeps_the_last_suppressed_lines_for_its_end() {
        let mut log = CaptureLog::new("fixture", "burst", CaptureLimits::short_lived());
        for n in 0..40 {
            log.push(&format!("line {n}"));
        }
        assert_eq!(log.suppressed, 20);
        let kept: Vec<_> = log.tail.iter().cloned().collect();
        assert_eq!(
            kept,
            (32..40).map(|n| format!("line {n}")).collect::<Vec<_>>()
        );
        log.finish();
        assert!(log.tail.is_empty());
        assert_eq!(log.suppressed, 0);
    }
    #[test]
    fn capture_caps_each_second_invocation_and_long_window() {
        let mut log = CaptureLog::new("fixture", "bounded", CaptureLimits::long_lived());
        let start = log.window;
        for second in 0..12 {
            let accepted = (0..1000)
                .filter(|_| log.accepts(start + Duration::from_secs(second)))
                .count();
            assert_eq!(accepted, if second < 10 { 20 } else { 0 });
        }
        assert_eq!(log.lines, 200);
        assert_eq!(log.suppressed, 11800);
        assert!(log.accepts(start + Duration::from_secs(600)));
        assert_eq!(log.lines, 1);
        assert_eq!(log.suppressed, 0);
        let mut short = CaptureLog::new("fixture", "short", CaptureLimits::short_lived());
        for second in 0..1000 {
            short.accepts(start + Duration::from_secs(second + 1));
        }
        assert_eq!(short.lines, 200);
    }
    #[tokio::test]
    async fn noisy_child_is_drained_past_budget_and_long_lines() {
        let mut child = tokio::process::Command::new("sh")
            .args([
                "-c",
                "i=0; while [ $i -lt 10000 ]; do echo 'password=secret' >&2; i=$((i+1)); done",
            ])
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let now = Instant::now();
        let reader = child.stderr.take().unwrap();
        let task = tokio::spawn(async move {
            capture(reader, "fixture", "noisy", CaptureLimits::short_lived()).await
        });
        assert!(child.wait().await.unwrap().success());
        task.await.unwrap();
        assert!(now.elapsed() < Duration::from_secs(1));
        capture(
            &vec![b'x'; 100_000][..],
            "fixture",
            "long",
            CaptureLimits::short_lived(),
        )
        .await;
    }
    #[tokio::test]
    async fn continuous_helper_is_drained_across_long_lived_capture_windows() {
        const CHILD: &str = "MYGS_CONTINUOUS_LOG_FIXTURE";
        if std::env::var_os(CHILD).is_some() {
            use tokio::io::AsyncWriteExt;

            let mut child = tokio::process::Command::new("python3")
                .args([
                    "-c",
                    "import sys,time\nsys.stdin.readline()\nend=time.monotonic()+2\nwhile time.monotonic()<end:\n for i in range(100): print('password=fixture-secret',file=sys.stderr)\n time.sleep(.005)",
                ])
                .stdin(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .kill_on_drop(true)
                .spawn()
                .unwrap();
            // Exercise real pipe draining and window rollover without waiting ten minutes.
            // The production per-second and per-window line budgets remain unchanged.
            let limits = CaptureLimits {
                window: Some(Duration::from_millis(250)),
                ..CaptureLimits::long_lived()
            };
            let reader = child.stderr.take().unwrap();
            let (ready, started) = tokio::sync::oneshot::channel();
            let drain = tokio::spawn(async move {
                let mut capture = Box::pin(capture(reader, "continuous-window", "helper", limits));
                let mut ready = Some(ready);
                std::future::poll_fn(move |cx| {
                    let result = capture.as_mut().poll(cx);
                    if let Some(ready) = ready.take() {
                        let _ = ready.send(());
                    }
                    result
                })
                .await;
            });
            // Start the producer's clock only after capture has initialized and polled the pipe.
            tokio::time::timeout(Duration::from_secs(2), started)
                .await
                .unwrap()
                .unwrap();
            child
                .stdin
                .take()
                .unwrap()
                .write_all(b"start\n")
                .await
                .unwrap();
            assert!(
                tokio::time::timeout(Duration::from_secs(4), child.wait())
                    .await
                    .unwrap()
                    .unwrap()
                    .success()
            );
            tokio::time::timeout(Duration::from_secs(1), drain)
                .await
                .unwrap()
                .unwrap();
            return;
        }
        let output = tokio::time::timeout(
            Duration::from_secs(8),
            tokio::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "log::tests::continuous_helper_is_drained_across_long_lived_capture_windows",
                    "--nocapture",
                ])
                .env(CHILD, "1")
                .kill_on_drop(true)
                .output(),
        )
        .await
        .unwrap()
        .unwrap();
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(output.status.success(), "{stderr}");
        let mut captured = 0;
        let mut total = 0;
        let mut summaries = 0;
        for line in stderr
            .lines()
            .filter(|line| line.contains(" continuous-window "))
        {
            if line.contains(" suppressed ") {
                assert!(captured <= 200, "{stderr}");
                captured = 0;
                summaries += 1;
            } else {
                captured += 1;
                total += 1;
            }
        }
        assert!(captured <= 200, "{stderr}");
        assert!(
            summaries >= 3,
            "continuous output must cross windows: {stderr}"
        );
        // Rate reset is covered with a deterministic clock in the cap unit test.
        assert!(
            total > 0,
            "continuous helper must produce captured lines: {stderr}"
        );
        assert!(!stderr.contains("fixture-secret"), "{stderr}");
    }
    #[test]
    fn failed_sink_is_only_attempted_once() {
        struct Broken(usize);
        impl Write for Broken {
            fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
                self.0 += 1;
                Err(std::io::ErrorKind::BrokenPipe.into())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let mut sink = Broken(0);
        let failed = AtomicU64::new(0);
        write_line(&mut sink, b"first\n", &failed, 100);
        write_line(&mut sink, b"second\n", &failed, 159);
        assert_eq!(sink.0, 1);
    }
    #[tokio::test]
    async fn launch_context_preserves_identity_routing_and_elapsed_time() {
        let timeline = LaunchTimeline::new(
            "abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcd",
        );
        timeline
            .scope(async {
                stage("resolve", "preference=Standalone backend=refused");
            })
            .await;
        let context = timeline.context();
        tokio::time::sleep(Duration::from_millis(2)).await;
        let resumed = LaunchTimeline::from_context(&context).unwrap();
        assert_eq!(timeline.id(), resumed.id());
        assert_eq!(resumed.context()["routing"], context["routing"]);
        assert!(resumed.0.elapsed_base >= Duration::from_millis(2));
        assert_eq!(short_id(&resumed.0.game), "abcdef0123456789");
    }
    #[test]
    fn nested_secret_values_and_identifiers_in_paths_remain_private() {
        let value = r#"ConnectCache={"a":"}","b":"still-private"} ordinary=ok"#;
        assert_eq!(redact(value), "ConnectCache=[redacted] ordinary=ok");
        assert_eq!(
            redact("/home/76561198000000000/save.dat"),
            format!("/home/{}/save.dat", account("76561198000000000"))
        );
        let mut log = CaptureLog::new(
            "fixture",
            "skip",
            CaptureLimits::short_lived().with_skip(|line| line.starts_with("progress")),
        );
        log.push("progress 10%");
        assert_eq!(log.lines, 0);
    }
    #[test]
    fn launch_terminal_stage_is_written_once_across_clones() {
        let timeline = LaunchTimeline::new("fixture");
        timeline.stage("end", "accepted");
        let first = timeline.context();
        assert!(timeline.ended());
        timeline.clone().stage("end", "refused");
        assert_eq!(timeline.context(), first);
    }
    #[test]
    fn redaction_is_idempotent_for_forwarded_fields_and_account_hashes() {
        for text in [
            "steam_id=76561198000000000 account_id=0123456789abcdef0123456789abcdef",
            r#"{"steamId":"76561198000000000","refreshToken":"short-secret"}"#,
            "token=short-secret authorization: Bearer other-secret",
            "cookie=session=secret; other=secret",
            "ConnectCache={\"user\":\"secret\"}",
        ] {
            let once = redact(text);
            assert_eq!(redact(&once), once);
        }
    }
    #[test]
    fn base64_slashes_path_components_and_noncanonical_jwt_headers_are_private() {
        for secret in [
            "/AbCdEfGhIjKlMnOpQrStUvWxYz0123456789+=",
            "session=ewogImFsZyI6ICJIUzI1NiIgfQ.e30.abcd",
        ] {
            assert_ne!(redact(secret), secret);
        }
        let identity = "0123456789abcdef0123456789abcdef";
        assert!(
            !redact(&format!("https://example.test/account/{identity}/save.dat"))
                .contains(identity)
        );
    }
    #[test]
    fn secret_panics_keep_failure_without_leaking_the_default_hook_payload() {
        const CHILD: &str = "MYGS_SECRET_PANIC_LOG_FIXTURE";
        if std::env::var_os(CHILD).is_some() {
            install_panic_hook("mygs-panic-fixture");
            panic!("password=short-fixture-secret");
        }
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "log::tests::secret_panics_keep_failure_without_leaking_the_default_hook_payload",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .output()
            .unwrap();
        assert!(!output.status.success());
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(!stderr.contains("short-fixture-secret"));
        assert!(stderr.contains("password=[redacted]"));
        assert!(stderr.contains("mygs-panic-fixture["));
    }
}
