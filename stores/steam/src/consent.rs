//! Independent native-runtime gate for the account acknowledgement owned by the helper.
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use std::path::Path;

pub const POLICY_VERSION: &str = "steam-auth-v1";

#[derive(Deserialize)]
struct Receipt {
    version: String,
    accounts: Vec<String>,
}

pub fn ensure_account_acknowledged(root: &Path, account: &str) -> Result<()> {
    let bytes = crate::state_files::read_bytes(&root.join("consent.json"), 64 * 1024, true)?
        .context("Review the Steam account notice in Settings > Accounts before playing")?;
    let receipt: Receipt = serde_json::from_slice(&bytes)
        .map_err(|_| anyhow::anyhow!("Invalid Steam acknowledgement"))?;
    ensure!(
        receipt.version == POLICY_VERSION && receipt.accounts.iter().any(|id| id == account),
        "Review the Steam account notice in Settings > Accounts before playing"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    #[test]
    fn acknowledgement_is_versioned_account_bound_and_not_a_pending_login() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("consent.json");
        let save = |version: &str, accounts: Vec<&str>| {
            std::fs::write(
                &path,
                serde_json::to_vec(
                    &serde_json::json!({"version":version,"pending":true,"accounts":accounts}),
                )
                .unwrap(),
            )
            .unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        };
        save(POLICY_VERSION, vec![]);
        assert!(ensure_account_acknowledged(root.path(), "76561197960265729").is_err());
        save("old-policy", vec!["76561197960265729"]);
        assert!(ensure_account_acknowledged(root.path(), "76561197960265729").is_err());
        save(POLICY_VERSION, vec!["76561197960265729"]);
        assert!(ensure_account_acknowledged(root.path(), "76561197960265729").is_ok());
        assert!(ensure_account_acknowledged(root.path(), "76561197960265730").is_err());
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(ensure_account_acknowledged(root.path(), "76561197960265729").is_err());
    }
}
