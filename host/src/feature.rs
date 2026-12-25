//! Owner-only feature IPC. Wire types have no Linux dependencies and live in transport.
use anyhow::{Context, Result, ensure};
pub use mss_transport::feature::*;
use serde::{Deserialize, Serialize};
use std::{
    os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt},
    path::{Component, Path},
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TrustedClient {
    pub id: String,
    pub name: String,
    /// When the device was granted access (Unix milliseconds). Older records have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paired_at: Option<u64>,
    /// When an authorized connection from the device was last accepted (Unix
    /// milliseconds, written at most once a minute).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seen: Option<u64>,
    /// Console access: this phone may list, approve and reject pairing
    /// requests. Nothing else.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub console: bool,
    /// What the device is, reported at pairing or guessed from its name then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<DeviceKind>,
    /// How the device was paired.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<PairMethod>,
    /// Who approved an approval grant: `"host"` or the console phone's device id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved_by: Option<String>,
}

/// An approver as stored in `approved_by`: `"host"` or a device UUID.
pub fn valid_approver(value: &str) -> bool {
    value == "host" || is_uuid(value)
}

pub use mss_transport::group::DeviceKind;

/// How a device was paired, set when access is granted.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PairMethod {
    Password,
    Qr,
    Approval,
    Bundle,
}
impl TrustedClient {
    pub fn validate(&self) -> Result<()> {
        ensure!(is_uuid(&self.id), "invalid trusted client UUID");
        ensure!(
            !self.name.is_empty()
                && self.name.len() <= 128
                && !self.name.chars().any(char::is_control),
            "invalid trusted client name"
        );
        ensure!(
            self.approved_by.as_deref().is_none_or(valid_approver),
            "invalid approver"
        );
        Ok(())
    }
}
/// A UUID in any letter case (the daemon's `IsValidClientId`).
pub fn is_uuid_any_case(id: &str) -> bool {
    is_uuid(&id.to_ascii_lowercase())
}

pub fn is_uuid(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_digit() || (b'a'..=b'f').contains(&b)
            }
        })
}

fn validate_socket(path: &Path) -> Result<()> {
    ensure!(path.is_absolute(), "owner socket must be absolute");
    let uid = unsafe { libc::geteuid() };
    let mut current = std::path::PathBuf::new();
    for component in path.components() {
        ensure!(
            !matches!(component, Component::ParentDir),
            "owner socket path traversal"
        );
        current.push(component);
        let meta = std::fs::symlink_metadata(&current)?;
        ensure!(
            !meta.file_type().is_symlink(),
            "symlink in owner socket path"
        );
        if current == path {
            ensure!(
                meta.file_type().is_socket()
                    && meta.uid() == uid
                    && meta.permissions().mode() & 0o077 == 0,
                "unsafe owner socket"
            );
        } else {
            ensure!(meta.is_dir(), "invalid owner socket directory");
            // /tmp may be sticky and world writable; the immediate socket directory
            // must be private, and no other ancestor may permit unprotected replacement.
            let mode = meta.permissions().mode();
            ensure!(
                mode & 0o022 == 0 || mode & 0o1000 != 0,
                "unsafe owner socket ancestor"
            );
        }
    }
    let parent = std::fs::symlink_metadata(path.parent().context("socket parent missing")?)?;
    ensure!(
        parent.uid() == uid && parent.permissions().mode() & 0o077 == 0,
        "owner socket directory must be private"
    );
    Ok(())
}

/// The deadline covers connect, write, header/body read and required EOF. Dropping
/// this future (including revocation) closes the local socket immediately.
pub async fn forward(
    socket: &Path,
    client: &TrustedClient,
    request: &FeatureRequest,
) -> Result<FeatureResponse> {
    request.validate()?;
    forward_owner(socket, client, request).await
}

// Internal callers construct fixed routes; this is deliberately not public to SDK callers.
pub(crate) async fn forward_owner(
    socket: &Path,
    client: &TrustedClient,
    request: &FeatureRequest,
) -> Result<FeatureResponse> {
    forward_owner_with_deadline(socket, client, request, request.deadline()).await
}

pub(crate) async fn forward_owner_with_deadline(
    socket: &Path,
    client: &TrustedClient,
    request: &FeatureRequest,
    deadline: std::time::Duration,
) -> Result<FeatureResponse> {
    client.validate()?;
    tokio::time::timeout(deadline, async {
        validate_socket(socket)?;
        let mut ipc = tokio::net::UnixStream::connect(socket).await?;
        ensure!(
            ipc.peer_cred()?.uid() == unsafe { libc::geteuid() },
            "owner socket peer UID mismatch"
        );
        #[derive(Serialize)]
        struct OwnerRequest<'a> {
            method: &'a str,
            path: &'a str,
            body: &'a Option<serde_json::Value>,
            if_none_match: &'a Option<String>,
            client: OwnerClient<'a>,
        }
        /// The owner sees who asks, never the host's pairing bookkeeping.
        #[derive(Serialize)]
        struct OwnerClient<'a> {
            id: &'a str,
            name: &'a str,
        }
        let bytes = mss_transport::encode_control(&OwnerRequest {
            method: &request.method,
            path: &request.path,
            body: &request.body,
            if_none_match: &request.if_none_match,
            client: OwnerClient {
                id: &client.id,
                name: &client.name,
            },
        })?;
        ipc.write_all(&bytes).await?;
        ipc.write_all(b"\n").await?;
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct OwnerReply {
            status: u16,
            content_type: String,
            length: u32,
            etag: Option<String>,
        }
        let owner: OwnerReply = read_header(&mut ipc).await?;
        let header = FeatureReplyHeader {
            request_id: request.request_id,
            status: owner.status,
            content_type: owner.content_type,
            length: owner.length,
            etag: owner.etag,
        };
        header.validate()?;
        let mut body = vec![0; header.length as usize];
        ipc.read_exact(&mut body).await?;
        let mut extra = [0];
        ensure!(
            ipc.read(&mut extra).await? == 0,
            "extra owner response bytes"
        );
        Ok(FeatureResponse { header, body })
    })
    .await
    .context("feature operation deadline expired")?
}

pub fn error_response(request_id: u64, status: u16, message: &str) -> FeatureResponse {
    let body =
        serde_json::to_vec(&serde_json::json!({"error":message})).expect("serializable error");
    FeatureResponse {
        header: FeatureReplyHeader {
            request_id,
            status,
            content_type: "application/json".into(),
            length: body.len() as u32,
            etag: None,
        },
        body,
    }
}
