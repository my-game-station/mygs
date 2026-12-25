//! Run a validated extension plan and receive its bounded progress stream.
use crate::guardian;
use anyhow::{Context, ensure};
use mygs_downloads::{ErrorCategory, JobError, JobStage, Outcome, Progress};
use mygs_extension::{adapter, protocol::JobPlan};
use mygs_store_contract::codes;
use serde::{Deserialize, Deserializer};
use std::{
    collections::VecDeque,
    os::fd::AsRawFd,
    path::Path,
    process::{ExitStatus, Stdio},
};
use tokio::{
    io::{self, AsyncBufReadExt, AsyncRead, BufReader},
    net::unix::pipe::Receiver,
    process::Command,
    sync::watch,
};

const FRAME_CAP: usize = 4096;
const LINE_CAP: usize = 4096;
const TAIL_LINES: usize = 10;
const TAIL_CHARS: usize = 300;

fn unfinished(cause: impl std::fmt::Display) -> JobError {
    JobError {
        retry_after: None,
        category: ErrorCategory::Internal,
        code: None,
        message: "The job stopped before it finished.".into(),
        cause: cause.to_string(),
        input: None,
    }
}

// An absent field is optional, but a field on the wire must have its declared type.
fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    decoder: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(decoder).map(Some)
}

#[derive(Deserialize)]
struct WireFrame {
    #[serde(default, deserialize_with = "present")]
    step: Option<u64>,
    #[serde(default, deserialize_with = "present")]
    done: Option<u64>,
    #[serde(default, deserialize_with = "present")]
    total: Option<u64>,
    #[serde(default, deserialize_with = "present")]
    unit: Option<String>,
    #[serde(default, deserialize_with = "present")]
    message: Option<String>,
    #[serde(default, deserialize_with = "present")]
    outcome: Option<String>,
    #[serde(default, deserialize_with = "present")]
    error: Option<serde_json::Map<String, serde_json::Value>>,
}

fn breaks_line(c: char) -> bool {
    c.is_control() || matches!(c, '\u{2028}' | '\u{2029}')
}

fn message(text: &str) -> String {
    text.chars()
        .filter(|&c| !breaks_line(c))
        .take(200)
        .collect()
}

enum Frame {
    Progress(WireFrame),
    Terminal(Result<Outcome, JobError>),
    Invalid,
}

impl Frame {
    fn parse(line: &[u8]) -> Option<Self> {
        if !line.trim_ascii_start().starts_with(b"{") {
            return None;
        }
        // Explicit UTF-8 validation also covers bytes in fields serde skips.
        let mut wire: WireFrame = serde_json::from_str(std::str::from_utf8(line).ok()?).ok()?;
        let has_progress = wire.step.is_some()
            || wire.done.is_some()
            || wire.total.is_some()
            || wire.unit.is_some()
            || wire.message.is_some();
        match (has_progress, wire.outcome.as_deref(), wire.error.take()) {
            (false, Some("completed"), None) => Some(Self::Terminal(Ok(Outcome::Completed(
                serde_json::Value::Null,
            )))),
            (false, None, Some(error)) => {
                let category_word = error.get("category")?.as_str()?;
                let text = error.get("message")?.as_str()?;
                let input = error
                    .get("input")
                    .and_then(|value| value.as_str())
                    .map(str::to_owned);
                let category = ErrorCategory::deserialize(serde::de::value::StrDeserializer::<
                    serde::de::value::Error,
                >::new(category_word))
                .unwrap_or(ErrorCategory::Internal);
                Some(Self::Terminal(Err(JobError {
                    retry_after: None,
                    category,
                    input,
                    code: None,
                    message: message(text),
                    cause: "extension worker reported a failure".into(),
                })))
            }
            (true, None, None) => {
                if matches!((wire.done, wire.total), (Some(done), Some(total)) if done > total)
                    || wire.unit.as_ref().is_some_and(|unit| {
                        unit.is_empty()
                            || unit.chars().count() > 16
                            || unit.chars().any(breaks_line)
                    })
                {
                    return None;
                }
                Some(Self::Progress(wire))
            }
            _ => None,
        }
    }
}

struct Frames<R> {
    reader: BufReader<R>,
    line: Vec<u8>,
    overlong: bool,
}

impl<R: AsyncRead + Unpin> Frames<R> {
    fn new(reader: R) -> Self {
        Self {
            reader: BufReader::with_capacity(FRAME_CAP, reader),
            line: Vec::with_capacity(FRAME_CAP),
            overlong: false,
        }
    }

    /// Retain at most FRAME_CAP bytes, dropping the rest through the newline.
    /// Decoder state lives here so a cancelled read cannot lose half a line.
    async fn next(&mut self) -> io::Result<Option<Frame>> {
        loop {
            let buf = self.reader.fill_buf().await?;
            if buf.is_empty() {
                let truncated = self.overlong || !self.line.is_empty();
                self.overlong = false;
                self.line.clear();
                return Ok(truncated.then_some(Frame::Invalid));
            }
            let newline = buf.iter().position(|&byte| byte == b'\n');
            let end = newline.unwrap_or(buf.len());
            self.overlong |= self.line.len() + end > FRAME_CAP;
            if !self.overlong {
                self.line.extend_from_slice(&buf[..end]);
            }
            self.reader.consume(end + usize::from(newline.is_some()));
            if newline.is_some() {
                let frame = if self.overlong {
                    Frame::Invalid
                } else {
                    Frame::parse(&self.line).unwrap_or(Frame::Invalid)
                };
                self.line.clear();
                self.overlong = false;
                return Ok(Some(frame));
            }
        }
    }
}

/// Bounded line reader for plain stdout and stderr; keeps the first LINE_CAP bytes and
/// consumes the rest of an overlong line.
struct LinesReader<R> {
    reader: BufReader<R>,
    line: Vec<u8>,
    done: bool,
}

impl<R: AsyncRead + Unpin> LinesReader<R> {
    fn new(reader: R) -> Self {
        Self {
            reader: BufReader::with_capacity(LINE_CAP, reader),
            line: Vec::with_capacity(LINE_CAP),
            done: false,
        }
    }

    async fn next_line(&mut self) -> io::Result<Option<String>> {
        if self.done {
            return Ok(None);
        }
        loop {
            let buf = self.reader.fill_buf().await?;
            if buf.is_empty() {
                self.done = true;
                return Ok((!self.line.is_empty()).then(|| self.take_line()));
            }
            let newline = buf.iter().position(|&byte| byte == b'\n');
            let end = newline.unwrap_or(buf.len());
            let room = LINE_CAP.saturating_sub(self.line.len());
            let take = end.min(room);
            self.line.extend_from_slice(&buf[..take]);
            self.reader.consume(end + usize::from(newline.is_some()));
            if newline.is_some() {
                return Ok(Some(self.take_line()));
            }
        }
    }

    fn take_line(&mut self) -> String {
        let bytes = std::mem::take(&mut self.line);
        let text = String::from_utf8_lossy(&bytes);
        text.strip_suffix('\r').unwrap_or(&text).to_owned()
    }
}

#[derive(Default)]
struct Tail {
    lines: VecDeque<String>,
}

impl Tail {
    fn push(&mut self, line: &str) {
        if self.lines.len() == TAIL_LINES {
            self.lines.pop_front();
        }
        self.lines
            .push_back(line.chars().take(TAIL_CHARS).collect());
    }

    fn text(&self) -> String {
        self.lines.iter().cloned().collect::<Vec<_>>().join("\n")
    }
}

enum StdoutLine {
    Progress {
        done: u64,
        total: u64,
        message: Option<String>,
    },
    WrongInput {
        input: String,
        reason: String,
    },
    Other,
}

fn after_command<'a>(line: &'a str, command: &str) -> Option<&'a str> {
    let rest = line.strip_prefix(command)?;
    rest.chars()
        .next()?
        .is_whitespace()
        .then(|| rest.trim_start())
}

fn valid_input_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 32
        && bytes[0].is_ascii_lowercase()
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"_-".contains(byte))
}

fn parse_stdout_line(line: &str) -> StdoutLine {
    if let Some(rest) = after_command(line, "progress") {
        let (number, text) = match rest.split_once(char::is_whitespace) {
            Some((number, text)) => (number, Some(text.trim())),
            None => (rest, None),
        };
        if let Ok(value) = number.parse::<f64>()
            && value.is_finite()
            && (0.0..=1.0).contains(&value)
        {
            let done = (value * 1000.0).round().clamp(0.0, 1000.0) as u64;
            let message = text.filter(|text| !text.is_empty()).map(str::to_owned);
            return StdoutLine::Progress {
                done,
                total: 1000,
                message,
            };
        }
    }
    if let Some(rest) = after_command(line, "wrong-input")
        && let Some((input, reason)) = rest.split_once(char::is_whitespace)
    {
        let reason = reason.trim();
        if valid_input_id(input) && !reason.is_empty() {
            return StdoutLine::WrongInput {
                input: input.to_owned(),
                reason: reason.to_owned(),
            };
        }
    }
    StdoutLine::Other
}

fn wrong_input_error(input: String, reason: &str) -> JobError {
    let cause = format!("extension worker refused input {input}");
    JobError {
        category: ErrorCategory::Conflict,
        input: Some(input),
        code: Some(codes::INPUT_INVALID.into()),
        message: message(reason),
        cause,
        retry_after: None,
    }
}

fn exit_failed(status: ExitStatus, tail: &Tail) -> JobError {
    let detail = tail.text();
    let message = tail
        .lines
        .iter()
        .rev()
        .map(|line| message(line))
        .find(|line| !line.trim().is_empty())
        .unwrap_or_else(|| "The setup step failed".into());
    let cause = if detail.trim().is_empty() {
        format!("extension job worker exited with {status}")
    } else {
        format!("extension job worker exited with {status}\n{detail}")
    };
    JobError {
        category: ErrorCategory::Internal,
        input: None,
        code: None,
        message,
        cause,
        retry_after: None,
    }
}

async fn check_done(done: &[String]) -> Result<Outcome, JobError> {
    for path in done {
        if !tokio::fs::try_exists(path).await.unwrap_or(false) {
            return Err(JobError {
                category: ErrorCategory::Integrity,
                input: None,
                code: Some(codes::BUILD_INCOMPLETE.into()),
                message: "The job finished without creating its files.".into(),
                cause: format!("missing done file {path}"),
                retry_after: None,
            });
        }
    }
    Ok(Outcome::Completed(serde_json::Value::Null))
}

async fn resolve(
    frames: &mut Frames<impl AsyncRead + Unpin>,
    steps: &[String],
    stop: &mut watch::Receiver<bool>,
    mut report: impl FnMut(JobStage, Progress),
    mut warn: impl FnMut(),
) -> Result<Outcome, JobError> {
    let mut current_index = 0;
    let mut warned = false;
    loop {
        let frame = tokio::select! {
            biased;
            _ = stop.wait_for(|stopping| *stopping) => return Ok(Outcome::Stopped),
            frame = frames.next() => frame.map_err(unfinished)?,
        };
        match frame {
            Some(Frame::Terminal(result)) => return result,
            Some(Frame::Progress(wire)) => {
                let step = wire.step.map(|step| step.min(u32::MAX.into()) as u32);
                let index = step.unwrap_or(current_index).min((steps.len() - 1) as u32);
                let word = steps[index as usize].clone();
                current_index = index;
                report(
                    JobStage {
                        index,
                        count: steps.len() as u32,
                        word,
                        unit: wire.unit,
                        message: wire.message.as_deref().map(message),
                    },
                    Progress {
                        done: wire.done,
                        total: wire.total,
                        ..Progress::default()
                    },
                );
            }
            Some(Frame::Invalid) if !warned => {
                warn();
                warned = true;
            }
            Some(Frame::Invalid) => {}
            None => {
                return Err(unfinished(
                    "worker closed its progress pipe without a terminal frame",
                ));
            }
        }
    }
}

pub(super) async fn run(
    guardian: &Path,
    plan: &JobPlan,
    id: &str,
    cleanup: bool,
    release: Option<std::fs::File>,
    mut stop: watch::Receiver<bool>,
    mut report: impl FnMut(JobStage, Progress) + Send,
) -> Result<Outcome, JobError> {
    if *stop.borrow() || stop.has_changed().is_err() {
        return Ok(Outcome::Stopped);
    }
    let id = uuid::Uuid::parse_str(id).map_err(unfinished)?.to_string();
    let lines_mode = plan.progress == "lines";
    let (monitor_read, monitor_write) = guardian::pipe().map_err(unfinished)?;
    let (read, write) = guardian::pipe().map_err(unfinished)?;
    let read = Receiver::from_owned_fd(read).map_err(unfinished)?;
    let monitor_fd = monitor_read.as_raw_fd();
    let progress_fd = write.as_raw_fd();
    let resource = std::env::temp_dir().join(format!(
        "mygs-job-{}",
        &crate::random_token().map_err(unfinished)?[..32],
    ));
    let mode = match (cleanup, lines_mode) {
        (false, false) => "--job",
        (true, false) => "--job-cleanup",
        (false, true) => "--job-lines",
        (true, true) => "--job-cleanup-lines",
    };
    let mut command = Command::new(guardian);
    command
        .args([
            mode,
            "--monitor-fd",
            &monitor_fd.to_string(),
            "--progress-fd",
            &progress_fd.to_string(),
            "--resource-root",
        ])
        .arg(resource)
        .arg("--")
        .args(&plan.argv)
        .current_dir(&plan.cwd)
        .env_clear()
        .envs(adapter::minimal_env())
        .envs(&plan.env)
        .env("MYGS_JOB_PROGRESS_FD", progress_fd.to_string())
        .env("MYGS_JOB_ID", &id)
        .stdin(Stdio::null())
        .stdout(if lines_mode {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stderr(if lines_mode {
            Stdio::piped()
        } else {
            Stdio::inherit()
        })
        .process_group(0);
    // For the job's program only: the guardian must not get the library path set for a recomp's
    // AppImage. Other variables of the plan still reach it.
    if let Some(libraries) = plan.env.get("LD_LIBRARY_PATH") {
        command
            .env_remove("LD_LIBRARY_PATH")
            .env(guardian::JOB_LIBRARIES, libraries);
    }
    let mut inherit = vec![monitor_fd, progress_fd];
    if let Some(file) = &release {
        let fd = file.as_raw_fd();
        inherit.push(fd);
        command.env("MYGS_JOB_RELEASE_FD", fd.to_string());
    }
    unsafe {
        command.pre_exec(move || guardian::inherit_job_fds(&inherit));
    }
    let mut child = command
        .spawn()
        .context("spawn extension job guardian")
        .map_err(unfinished)?;
    drop(release);
    drop(monitor_read);
    drop(write);

    if lines_mode {
        let stdout = child
            .stdout
            .take()
            .context("extension job stdout")
            .map_err(unfinished)?;
        let stderr = child
            .stderr
            .take()
            .context("extension job stderr")
            .map_err(unfinished)?;
        let log_id = id.clone();
        let stderr_drain = tokio::spawn(async move {
            let mut lines = LinesReader::new(stderr);
            while let Ok(Some(line)) = lines.next_line().await {
                mygs_library::log::line("jobs", &format!("MyGS job {log_id}: {line}"));
            }
        });
        let mut progress_drain = tokio::spawn(async move {
            let mut read = read;
            let mut discard = io::sink();
            let _ = io::copy(&mut read, &mut discard).await;
        });
        let mut lines = LinesReader::new(stdout);
        let mut tail = Tail::default();
        let mut status: Option<ExitStatus> = None;
        let mut eof = false;
        let mut result: Option<Result<Outcome, JobError>> = None;
        loop {
            if eof && status.is_some() {
                break;
            }
            tokio::select! {
                biased;
                _ = stop.wait_for(|stopping| *stopping) => {
                    result = Some(Ok(Outcome::Stopped));
                    break;
                }
                waited = child.wait(), if status.is_none() => {
                    match waited {
                        Ok(found) => status = Some(found),
                        Err(error) => {
                            result = Some(Err(unfinished(error)));
                            break;
                        }
                    }
                }
                line = lines.next_line(), if !eof => {
                    match line {
                        Ok(Some(line)) => match parse_stdout_line(&line) {
                            StdoutLine::Progress { done, total, message: text } => {
                                report(
                                    JobStage {
                                        index: 0,
                                        count: plan.steps.len() as u32,
                                        word: plan.steps.first().cloned().unwrap_or_default(),
                                        unit: None,
                                        message: text.as_deref().map(message),
                                    },
                                    Progress {
                                        done: Some(done),
                                        total: Some(total),
                                        ..Progress::default()
                                    },
                                );
                            }
                            StdoutLine::WrongInput { input, reason } => {
                                result = Some(Err(wrong_input_error(input, &reason)));
                                break;
                            }
                            StdoutLine::Other => tail.push(&line),
                        },
                        Ok(None) => eof = true,
                        Err(error) => {
                            result = Some(Err(unfinished(error)));
                            break;
                        }
                    }
                }
            }
        }
        if result.is_none() {
            let status = status.expect("worker status before exit");
            result = Some(if status.success() {
                check_done(&plan.done).await
            } else {
                Err(exit_failed(status, &tail))
            });
        }
        // Close the only host monitor writer so the guardian reaps its subtree.
        drop(monitor_write);
        let joined = status.is_some();
        let drained = tokio::time::timeout(guardian::JOB_WAIT, async {
            tokio::join!(
                async {
                    if !joined {
                        let _ = child.wait().await;
                    }
                },
                async { while matches!(lines.next_line().await, Ok(Some(_))) {} },
                async {
                    let _ = stderr_drain.await;
                },
                async {
                    let _ = (&mut progress_drain).await;
                },
            );
        })
        .await;
        if drained.is_err() {
            mygs_library::log::line(
                "jobs",
                &format!("MyGS job {id}: extension job teardown exceeded deadline"),
            );
        }
        return result.unwrap();
    }

    let mut frames = Frames::new(read);
    let mut joined = false;
    let result = {
        let mut reading =
            std::pin::pin!(resolve(&mut frames, &plan.steps, &mut stop, report, || {
                mygs_library::log::line(
                    "jobs",
                    &format!("MyGS job {id}: ignored invalid extension progress"),
                );
            }));
        tokio::select! {
            biased;
            result = &mut reading => result,
            status = child.wait() => {
                checked_exit(status).map_err(unfinished)?;
                joined = true;
                // A healthy guardian can exit before we read its buffered terminal frame.
                tokio::time::timeout(guardian::JOB_WAIT, &mut reading).await.map_err(unfinished)?
            }
        }
    };
    // This is the only host copy of the monitor writer. Dropping the future
    // also closes it, letting the independent guardian reap its subtree.
    drop(monitor_write);
    let (exit, drained) = tokio::time::timeout(guardian::JOB_WAIT, async {
        let mut discard = io::sink();
        tokio::join!(
            async {
                if joined {
                    Ok(())
                } else {
                    checked_exit(child.wait().await)
                }
            },
            io::copy(&mut frames.reader, &mut discard),
        )
    })
    .await
    .context("extension job teardown exceeded deadline")
    .map_err(unfinished)?;
    exit.map_err(unfinished)?;
    drained.map_err(unfinished)?;
    result
}

fn checked_exit(status: io::Result<std::process::ExitStatus>) -> anyhow::Result<()> {
    let status = status.context("join extension job guardian")?;
    ensure!(
        status.success(),
        "extension job guardian exited with {status}"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    const TEST_ID: &str = "01234567-89ab-cdef-0123-456789abcdef";

    fn fake_guardian(dir: &Path) -> std::path::PathBuf {
        let guardian = dir.join("myguardian");
        std::fs::write(&guardian, "#!/bin/bash\nshift 8\nexec \"$@\"\n").unwrap();
        std::fs::set_permissions(&guardian, std::fs::Permissions::from_mode(0o700)).unwrap();
        guardian
    }

    fn monitored_guardian(dir: &Path) -> std::path::PathBuf {
        let guardian = dir.join("mygs-guardian-monitored");
        std::fs::write(
            &guardian,
            r#"#!/bin/bash
mode=$1
monitor_fd=$3
shift 8
setsid "$@" &
worker=$!
while kill -0 "$worker" 2>/dev/null; do
  if read -r -t 0.05 -u "$monitor_fd"; then
    :
  else
    status=$?
    if (( status <= 128 )); then
      kill -TERM -- "-$worker" 2>/dev/null
      sleep 0.05
      kill -KILL -- "-$worker" 2>/dev/null
      wait "$worker" 2>/dev/null
      exit 0
    fi
  fi
done
wait "$worker"
status=$?
if [[ "$mode" == *-lines ]]; then
  exit "$status"
fi
exit 0
"#,
        )
        .unwrap();
        std::fs::set_permissions(&guardian, std::fs::Permissions::from_mode(0o700)).unwrap();
        guardian
    }

    fn script_plan(dir: &Path, script: &str, progress: &str, done: Vec<String>) -> JobPlan {
        JobPlan {
            label: "Fixture".into(),
            steps: vec!["Building".into()],
            argv: vec!["/bin/bash".into(), "-c".into(), script.into()],
            env: Default::default(),
            cwd: dir.into(),
            writable: vec![dir.into()],
            admission: Default::default(),
            notify: Default::default(),
            changes_software: false,
            resumable: false,
            cleanup: false,
            space: None,
            compat: None,
            progress: progress.into(),
            done,
        }
    }

    async fn run_script(
        dir: &Path,
        script: &str,
        progress: &str,
        done: Vec<String>,
    ) -> (Result<Outcome, JobError>, Vec<(JobStage, Progress)>) {
        let guardian = fake_guardian(dir);
        let plan = script_plan(dir, script, progress, done);
        let (_stop, stopped) = watch::channel(false);
        let mut reports = Vec::new();
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            run(
                &guardian,
                &plan,
                TEST_ID,
                false,
                None,
                stopped,
                |stage, progress| reports.push((stage, progress)),
            ),
        )
        .await
        .expect("job did not finish in time");
        (result, reports)
    }

    #[tokio::test]
    async fn extension_progress_ignores_bad_frames_and_keeps_reading() {
        let mut input = b"\xff\n{}\n[1,2]\n{\"done\":-1}\n{\"done\":3,\"total\":2}\n{\"unit\":\"12345678901234567\"}\n{\"unit\":\"bad\\nunit\"}\n{\"outcome\":\"stopped\"}\n{\"outcome\":\"completed\",\"error\":{\"category\":\"integrity\",\"message\":\"bad\"}}\n".to_vec();
        for (size, done) in [(4097, 8), (4096, 9)] {
            let frame = format!(r#"{{"done":{done}}}"#);
            input.extend_from_slice(frame.as_bytes());
            input.resize(input.len() + size - frame.len(), b' ');
            input.push(b'\n');
        }
        let valid = serde_json::json!({
            "step": 999,
            "done": 120,
            "total": 400,
            "unit": "files",
            "message": format!("Writing\n{}", "é".repeat(210)),
        });
        input.extend_from_slice(format!("{valid}\n{{\"done\":121}}\n").as_bytes());
        input.extend_from_slice(b"{\"outcome\":\"completed\"}\n{\"error\":{\"category\":\"integrity\",\"message\":\"late\"}}\n");

        let steps = ["Checking".into(), "Writing".into()];
        let mut frames = Frames::new(input.as_slice());
        let (_stop, mut stopped) = watch::channel(false);
        let mut warnings = 0;
        let mut reports = Vec::new();
        let result = resolve(
            &mut frames,
            &steps,
            &mut stopped,
            |stage, progress| reports.push((stage, progress)),
            || warnings += 1,
        )
        .await
        .unwrap();
        assert_eq!(result, Outcome::Completed(serde_json::Value::Null));
        assert_eq!(warnings, 1);
        assert_eq!(reports.len(), 3);
        assert_eq!(reports[0].1.done, Some(9));
        let (stage, progress) = &reports[1];
        assert_eq!(
            (stage.index, stage.count, stage.word.as_str()),
            (1, 2, "Writing")
        );
        assert_eq!(stage.unit.as_deref(), Some("files"));
        assert_eq!(
            stage.message.as_deref(),
            Some(format!("Writing{}", "é".repeat(193)).as_str())
        );
        assert_eq!((progress.done, progress.total), (Some(120), Some(400)));
        assert_eq!(reports[2].0.index, 1);
        assert_eq!(reports[2].1.done, Some(121));
    }

    #[tokio::test]
    async fn extension_progress_maps_unknown_error_and_sanitizes_message() {
        let message = format!("Check\r\nfiles{}", "x".repeat(200));
        let line = format!(
            "{}\n",
            serde_json::json!({"error": {"category": "unknown", "message": message}})
        );
        let mut frames = Frames::new(line.as_bytes());
        let (_stop, mut stopped) = watch::channel(false);
        let error = resolve(
            &mut frames,
            &["Checking".into()],
            &mut stopped,
            |_, _| panic!("terminal error was reported as progress"),
            || panic!("unknown error category is permitted"),
        )
        .await
        .unwrap_err();
        assert_eq!(error.category, ErrorCategory::Internal);
        assert_eq!(error.message, format!("Checkfiles{}", "x".repeat(190)));
    }

    #[tokio::test]
    async fn extension_progress_does_not_complete_on_clean_exit() {
        // The guardian integration tests cover spawning and teardown of the actual
        // binary. A test executable here supplies the host-facing guardian protocol.
        let dir = tempfile::tempdir().unwrap();
        let guardian = fake_guardian(dir.path());
        let plan = JobPlan {
            label: "Fixture".into(),
            steps: vec!["Checking".into()],
            argv: vec!["/bin/bash".into(), "-c".into(), r#"
                [[ $MYGS_JOB_ID == 01234567-89ab-cdef-0123-456789abcdef && ! -v CARGO_MANIFEST_DIR ]] || exit 91
                printf '%s\n' '{"done":12,"unit":"files"}' >&"$MYGS_JOB_PROGRESS_FD"
                printf '%s\n' '{"outcome":"completed"}'
            "#.into()],
            env: Default::default(),
            cwd: dir.path().into(),
            writable: vec![],
            admission: Default::default(),
            notify: Default::default(),
            changes_software: false,
            resumable: false,
            cleanup: false,
            space: None,
            compat: None,
            progress: "frames".into(),
            done: vec![],
        };
        let (_stop, stopped) = watch::channel(false);
        let mut reports = Vec::new();
        let error = run(
            &guardian,
            &plan,
            TEST_ID,
            false,
            None,
            stopped,
            |_, progress| reports.push(progress),
        )
        .await
        .unwrap_err();
        assert_eq!(reports.len(), 1);
        assert_eq!(reports[0].done, Some(12));
        assert_eq!(error.category, ErrorCategory::Internal);
        assert_eq!(error.message, "The job stopped before it finished.");
    }

    #[tokio::test]
    async fn the_guardian_does_not_get_the_jobs_library_path() {
        let dir = tempfile::tempdir().unwrap();
        // The fake guardian hands its own environment on, so the script sees that.
        let script = r#"[[ ! -v LD_LIBRARY_PATH && $MYGS_JOB_LIBRARY_PATH == /fixture/lib ]]"#;
        let mut plan = script_plan(dir.path(), script, "lines", Vec::new());
        plan.env
            .insert("LD_LIBRARY_PATH".into(), "/fixture/lib".into());
        let (_stop, stopped) = watch::channel(false);
        let guardian = fake_guardian(dir.path());
        let result = run(&guardian, &plan, TEST_ID, false, None, stopped, |_, _| {}).await;
        assert_eq!(result.unwrap(), Outcome::Completed(serde_json::Value::Null));
    }

    #[tokio::test]
    async fn lines_progress_reaches_the_job() {
        let dir = tempfile::tempdir().unwrap();
        let script = "printf 'progress 0.4 Building game\\nprogress 0.75\\n'; exit 0";
        let (result, reports) = run_script(dir.path(), script, "lines", Vec::new()).await;
        assert_eq!(result.unwrap(), Outcome::Completed(serde_json::Value::Null));
        assert_eq!(reports.len(), 2);
        let (stage, progress) = &reports[0];
        assert_eq!(
            (stage.index, stage.count, stage.word.as_str()),
            (0, 1, "Building")
        );
        assert_eq!(stage.unit, None);
        assert_eq!(stage.message.as_deref(), Some("Building game"));
        assert_eq!((progress.done, progress.total), (Some(400), Some(1000)));
        let (_, progress) = &reports[1];
        assert_eq!((progress.done, progress.total), (Some(750), Some(1000)));
    }

    #[tokio::test]
    async fn wrong_input_line_ends_the_job_with_that_input() {
        let dir = tempfile::tempdir().unwrap();
        let script = "printf 'progress 0.5 Before\\nwrong-input game the dump belongs to another game\\n'; exit 0";
        let (result, _) = run_script(dir.path(), script, "lines", Vec::new()).await;
        let error = result.unwrap_err();
        assert_eq!(error.category, ErrorCategory::Conflict);
        assert_eq!(error.input.as_deref(), Some("game"));
        assert_eq!(error.code.as_deref(), Some("input-invalid"));
        assert_eq!(error.message, "the dump belongs to another game");
        assert_eq!(
            serde_json::to_value(&error).unwrap(),
            serde_json::json!({
                "category": "conflict",
                "input": "game",
                "code": "input-invalid",
                "message": "the dump belongs to another game"
            })
        );
    }

    #[tokio::test]
    async fn exit_zero_with_done_files_succeeds() {
        let dir = tempfile::tempdir().unwrap();
        let done = dir.path().join("built.bin");
        let script = "printf built > built.bin; exit 0";
        let (result, _) = run_script(
            dir.path(),
            script,
            "lines",
            vec![done.to_string_lossy().into_owned()],
        )
        .await;
        assert_eq!(result.unwrap(), Outcome::Completed(serde_json::Value::Null));
        assert!(done.exists());
    }

    #[tokio::test]
    async fn exit_zero_without_done_files_fails() {
        let dir = tempfile::tempdir().unwrap();
        let present = dir.path().join("present.bin");
        let missing = dir.path().join("missing.bin");
        let script = "printf built > present.bin; exit 0";
        let (result, _) = run_script(
            dir.path(),
            script,
            "lines",
            vec![
                present.to_string_lossy().into_owned(),
                missing.to_string_lossy().into_owned(),
            ],
        )
        .await;
        let error = result.unwrap_err();
        assert_eq!(error.category, ErrorCategory::Integrity);
        assert_eq!(error.code.as_deref(), Some("build-incomplete"));
    }

    #[tokio::test]
    async fn exit_failure_message_is_one_short_line() {
        let dir = tempfile::tempdir().unwrap();
        let script = r#"
            printf 'first line\n'
            printf 'bad\x07\x01line\n'
            printf '\n'
            printf 'progress 0.5 Working\n'
            printf 'x%.0s' {1..250}; printf '\n'
            exit 3
        "#;
        let (result, _) = run_script(dir.path(), script, "lines", Vec::new()).await;
        let error = result.unwrap_err();
        assert_eq!(error.message, "x".repeat(200));
        assert_eq!(error.message.chars().count(), 200);
        assert!(!error.message.chars().any(char::is_control));
        let detail = error
            .cause
            .split_once('\n')
            .expect("cause carries the kept tail")
            .1;
        assert!(detail.contains("bad\x07\x01line"));
        assert!(detail.ends_with(&"x".repeat(250)));
        assert!(error.cause.starts_with("extension job worker exited with"));

        let script = "printf '\\n\\t\\n\\001\\002\\n'; exit 2";
        let (result, _) = run_script(dir.path(), script, "lines", Vec::new()).await;
        assert_eq!(result.unwrap_err().message, "The setup step failed");

        let script = "printf 'kept line\\n'; printf '\\001\\002\\n'; exit 2";
        let (result, _) = run_script(dir.path(), script, "lines", Vec::new()).await;
        assert_eq!(result.unwrap_err().message, "kept line");
    }

    #[tokio::test]
    async fn a_lines_mode_job_cancels_and_tears_down() {
        use crate::operations::transfers::{Registry, SystemClock, Worker};
        use mygs_downloads::{ExtensionJob, JobKind, JobPhase, Settings};
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };

        struct LinesWorker {
            guardian: std::path::PathBuf,
            plan: JobPlan,
            reported: Arc<AtomicBool>,
        }
        impl Worker for LinesWorker {
            fn start(
                &self,
                record: &mygs_downloads::JobRecord,
                _progress: watch::Sender<Progress>,
                stop: watch::Receiver<bool>,
            ) -> crate::operations::transfers::WorkFuture {
                let guardian = self.guardian.clone();
                let plan = self.plan.clone();
                let id = record.id.clone();
                let cleanup = record.phase == JobPhase::Cancelled;
                let reported = self.reported.clone();
                Box::pin(async move {
                    run(&guardian, &plan, &id, cleanup, None, stop, |_, _| {
                        reported.store(true, Ordering::SeqCst);
                    })
                    .await
                })
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("worker.pid");
        let script = format!(
            "echo $$ > '{}'; while :; do printf 'progress 0.5 Working\\n'; sleep 0.05; done",
            pid_file.display()
        );
        let plan = script_plan(dir.path(), &script, "lines", Vec::new());
        let guardian = monitored_guardian(dir.path());
        let reported = Arc::new(AtomicBool::new(false));
        let registry = Registry::open(
            dir.path().join("jobs"),
            Settings::default(),
            Arc::new(SystemClock),
        )
        .unwrap();
        registry.register_worker(
            "testemu",
            JobKind::Extension,
            Arc::new(LinesWorker {
                guardian,
                plan,
                reported: reported.clone(),
            }),
        );
        let job = registry
            .submit_extension(
                "testemu",
                None,
                None,
                None,
                ExtensionJob {
                    item: "build".into(),
                    label: "Build".into(),
                    steps: vec!["Building".into()],
                    admission: Default::default(),
                    notify: Default::default(),
                    changes_software: false,
                    resumable: false,
                    cleanup: false,
                    game: None,
                },
                serde_json::Value::Null,
            )
            .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let pid = loop {
            if reported.load(Ordering::SeqCst)
                && let Ok(text) = std::fs::read_to_string(&pid_file)
                && let Ok(pid) = text.trim().parse::<i32>()
            {
                break pid;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "lines project did not report"
            );
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        };
        let cancelled = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            registry.cancel(&job.id, true),
        )
        .await
        .expect("lines-mode cancel timed out")
        .unwrap();
        assert_eq!(cancelled.phase, JobPhase::Cancelled);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            if unsafe { libc::kill(pid, 0) } == -1 {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "lines-mode worker {pid} still alive after cancel"
            );
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        registry.shutdown().await;
    }

    #[tokio::test]
    async fn failure_keeps_the_last_ten_lines() {
        let dir = tempfile::tempdir().unwrap();
        let script = r#"
            for i in $(seq 1 12); do printf 'line-%02d\n' "$i"; done
            printf 'progress 0.5 Ignored progress\n'
            printf 'x%.0s' {1..400}; printf '\n'
            printf 'progress 1.5 over\n'
            printf 'progress\n'
            exit 3
        "#;
        let (result, _) = run_script(dir.path(), script, "lines", Vec::new()).await;
        let error = result.unwrap_err();
        let lines: Vec<&str> = error
            .cause
            .split_once('\n')
            .expect("cause carries the kept tail")
            .1
            .lines()
            .collect();
        assert_eq!(lines.len(), 10, "cause: {:?}", error.cause);
        assert_eq!(lines[0], "line-06");
        assert_eq!(lines[6], "line-12");
        assert_eq!(lines[7], "x".repeat(300));
        assert_eq!(lines[8], "progress 1.5 over");
        assert_eq!(lines[9], "progress");
        assert!(!error.cause.contains("line-05"));
        assert!(!error.cause.contains("Ignored progress"));
        assert_eq!(error.message, "progress");
    }

    #[tokio::test]
    async fn lines_mode_drains_large_output() {
        let dir = tempfile::tempdir().unwrap();
        let script = r#"
            for i in $(seq 1 20000); do printf 'out-%05d\n' "$i"; done
            exit 4
        "#;
        let (result, _) = run_script(dir.path(), script, "lines", Vec::new()).await;
        let error = result.unwrap_err();
        let lines: Vec<&str> = error
            .cause
            .split_once('\n')
            .expect("cause carries the kept tail")
            .1
            .lines()
            .collect();
        assert_eq!(lines.len(), 10);
        assert_eq!(lines[0], "out-19991");
        assert_eq!(lines[9], "out-20000");
        assert_eq!(error.message, "out-20000");
    }

    #[tokio::test]
    async fn frames_mode_is_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let script = r#"
            printf 'progress 0.5 ignored on stdout\n'
            printf '%s\n' '{"done":12,"unit":"files"}' >&"$MYGS_JOB_PROGRESS_FD"
            printf '%s\n' '{"outcome":"completed"}' >&"$MYGS_JOB_PROGRESS_FD"
        "#;
        let (result, reports) = run_script(dir.path(), script, "frames", Vec::new()).await;
        assert_eq!(result.unwrap(), Outcome::Completed(serde_json::Value::Null));
        assert_eq!(reports.len(), 1);
        assert_eq!(reports[0].1.done, Some(12));
        assert_eq!(reports[0].0.unit.as_deref(), Some("files"));
    }
}
