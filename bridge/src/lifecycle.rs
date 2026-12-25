//! Desktop lifecycle failures. Only codes and categories leave the bridge.
//! The private helper exit statuses preserve these across an exec. Public
//! invocations keep the CLI's 0/1 contract.
use mygs_library::log::{self, CaptureLimits};
use std::process::{ExitStatus, Stdio};
use std::time::Instant;
use tokio::process::Command;

pub const MANAGED_STDERR: &str = "MYGS_MANAGED_STDERR";
const MANAGED: &str = "MYGS_MANAGED_QUIT";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i32)]
pub enum Failure {
    Forward = 22,
    Lock = 23,
    Unconfirmed = 24,
    ManagementActive = 26,
    HostShutdown = 27,
}

impl Failure {
    pub fn code(self) -> &'static str {
        match self {
            Self::Forward => "instance-forward-failed",
            Self::Lock => "instance-lock-failed",
            Self::Unconfirmed => "shutdown-unconfirmed",
            Self::ManagementActive => "management-active",
            Self::HostShutdown => "host-shutdown-failed",
        }
    }
    pub fn category(self) -> &'static str {
        match self {
            Self::Unconfirmed | Self::ManagementActive => "conflict",
            Self::Lock => "storage",
            Self::Forward | Self::HostShutdown => "temporary",
        }
    }
    pub fn value(self) -> serde_json::Value {
        serde_json::json!({"category":self.category(),"code":self.code(),"message":self.code()})
    }
    pub(crate) fn cause(self, error: impl std::fmt::Display) -> Self {
        log::line("desktop", &format!("{}: {error:#}", self.code()));
        self
    }
    pub(crate) fn exit_code(self) -> i32 {
        if std::env::var_os(MANAGED).is_some() {
            self as i32
        } else {
            1
        }
    }
}
impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.code())
    }
}
impl std::error::Error for Failure {}

pub fn checked_status(status: ExitStatus) -> Result<(), Failure> {
    if status.success() {
        return Ok(());
    }
    let failure = [
        Failure::Forward,
        Failure::Lock,
        Failure::Unconfirmed,
        Failure::ManagementActive,
        Failure::HostShutdown,
    ]
    .into_iter()
    .find(|f| status.code() == Some(*f as i32))
    .unwrap_or(Failure::Forward);
    Err(failure.cause(status))
}

/// Own both pipes and lifetime, including a plugin child that never returns.
pub async fn managed_quit(mut command: Command, deadline: Instant) -> Result<(), Failure> {
    let mut child = command
        .env(MANAGED, "1")
        .env(MANAGED_STDERR, "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| Failure::Forward.cause(e))?;
    let stderr = child.stderr.take().expect("piped stderr");
    let wait = async {
        let (status, ()) = tokio::join!(
            child.wait(),
            log::capture(
                stderr,
                "desktop",
                "quit helper",
                CaptureLimits::short_lived()
            )
        );
        checked_status(status.map_err(|e| Failure::Forward.cause(e))?)
    };
    match tokio::time::timeout_at(deadline.into(), wait).await {
        Ok(result) => result,
        Err(error) => {
            let _ = child.kill().await;
            Err(Failure::Forward.cause(error))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn managed_child_keeps_stderr_after_real_log_initialization() {
        if std::env::var_os("MYGS_LOG_FIXTURE").is_some() {
            let pipe = std::fs::read_link("/proc/self/fd/2").unwrap();
            assert!(pipe.to_string_lossy().starts_with("pipe:"));
            crate::bridge::initialize_log();
            assert_eq!(std::fs::read_link("/proc/self/fd/2").unwrap(), pipe);
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .arg("managed_child_keeps_stderr_after_real_log_initialization")
            .env("MYGS_LOG_FIXTURE", "1")
            .env("XDG_DATA_HOME", dir.path());
        managed_quit(command, Instant::now() + std::time::Duration::from_secs(10))
            .await
            .unwrap();
    }

    #[test]
    fn failed_forwarding_child_is_not_a_successful_delivery() {
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(
            checked_status(ExitStatus::from_raw(1 << 8)),
            Err(Failure::Forward)
        );
        assert_eq!(checked_status(ExitStatus::from_raw(0)), Ok(()));
    }

    #[tokio::test]
    async fn managed_quit_drains_stderr_and_preserves_lock_failure() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("helper");
        std::fs::write(&script, "printf '%131072s' x >&2\nexit 23\n").unwrap();
        let mut command = Command::new("/bin/sh");
        command.arg(script);
        let failure = managed_quit(command, Instant::now() + std::time::Duration::from_secs(5))
            .await
            .unwrap_err();
        assert_eq!(failure, Failure::Lock);
        assert_eq!(failure.value()["category"], "storage");
        assert_eq!(failure.value()["code"], "instance-lock-failed");
    }
}
