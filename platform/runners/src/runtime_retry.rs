//! Explicit installed-runtime selection for one launch. Nothing here writes settings.
use crate::{CompatibilityConfig, Runner, RunnerKind};
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};

/// Public opaque identity, including for owner-configured external runners.
/// Paths are resolved from the installed catalogue, never accepted as launch input.
pub fn installed_runner_id(runner: &Runner) -> String {
    runner.id.clone().unwrap_or_else(|| {
        format!(
            "installed-{:x}",
            Sha256::digest(runner.path.as_os_str().as_encoded_bytes())
        )
    })
}

pub fn valid_attempt_runner_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 160
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

/// Select an installed runner in a temporary copy of the effective game config.
/// Removal between selection and launch fails closed at the normal resolver.
pub fn with_attempt_runner(
    mut config: CompatibilityConfig,
    runner_id: Option<&str>,
) -> Result<CompatibilityConfig> {
    let Some(runner_id) = runner_id else {
        return Ok(config);
    };
    ensure!(
        valid_attempt_runner_id(runner_id),
        "Invalid installed runtime identity"
    );
    let runner = config
        .catalogue()?
        .into_iter()
        .find(|runner| installed_runner_id(runner) == runner_id)
        .context("The selected runtime is no longer installed")?;
    ensure!(
        runner.kind != RunnerKind::Native,
        "A runtime retry requires Wine or Proton"
    );
    config.default_runner = runner.kind;
    config.family = runner.family;
    config.version = runner
        .path
        .to_str()
        .context("Invalid installed runtime path")?
        .into();
    config.validate()?;
    Ok(config)
}
