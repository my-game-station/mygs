//! Typed store errors. The categories are shared with the job framework,
//! which re-exports `ErrorCategory` and stores it in job records, so the serde names are
//! persisted and must never change.
use serde::{Deserialize, Serialize};

/// The eight store error categories. The set must not grow: a host
/// from before a change reads job records written by a later one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCategory {
    Temporary,
    Account,
    Storage,
    Integrity,
    Unsupported,
    Conflict,
    Cancelled,
    Internal,
}

/// A typed failure of a store operation. `message` is plain owner-facing text; `code` is one
/// of the shared `crate::codes`, always with the category the codes table gives it; `detail`
/// is the redacted underlying cause for the log and is never serialized.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreError {
    pub category: ErrorCategory,
    pub code: String,
    pub message: String,
    #[serde(skip)]
    pub detail: String,
    /// A temporary failure's own wait in seconds before the next try (for example a store's
    /// sign-in cooldown); `None` lets the job framework choose.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_after: Option<u32>,
}

impl StoreError {
    pub fn new(
        category: ErrorCategory,
        code: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            category,
            code: code.into(),
            message: message.into(),
            detail: String::new(),
            retry_after: None,
        }
    }

    /// Adds the redacted cause for the log.
    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = detail.into();
        self
    }

    /// Asks the job framework to wait `seconds` before the next try.
    pub fn with_retry_after(mut self, seconds: u32) -> Self {
        self.retry_after = Some(seconds);
        self
    }

    /// The answer for a capability the store does not declare.
    pub fn unsupported(capability: crate::Capability) -> Self {
        Self::new(
            ErrorCategory::Unsupported,
            crate::codes::UNSUPPORTED,
            format!("This store does not support {}", capability.word()),
        )
    }

    pub fn is_unsupported(&self) -> bool {
        self.category == ErrorCategory::Unsupported
    }
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for StoreError {}

pub type StoreResult<T> = Result<T, StoreError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn categories_keep_their_persisted_names() {
        let all = [
            (ErrorCategory::Temporary, "temporary"),
            (ErrorCategory::Account, "account"),
            (ErrorCategory::Storage, "storage"),
            (ErrorCategory::Integrity, "integrity"),
            (ErrorCategory::Unsupported, "unsupported"),
            (ErrorCategory::Conflict, "conflict"),
            (ErrorCategory::Cancelled, "cancelled"),
            (ErrorCategory::Internal, "internal"),
        ];
        for (category, name) in all {
            assert_eq!(serde_json::to_value(category).unwrap(), name);
            let back: ErrorCategory = serde_json::from_value(name.into()).unwrap();
            assert_eq!(back, category);
        }
    }

    #[test]
    fn detail_is_never_serialized() {
        let error = StoreError::new(
            ErrorCategory::Temporary,
            crate::codes::CONNECTION_REQUIRED,
            "Network error",
        )
        .with_detail("token=secret connection reset");
        let text = serde_json::to_string(&error).unwrap();
        assert!(!text.contains("secret"), "{text}");
        assert_eq!(error.to_string(), "Network error");
        let back: StoreError = serde_json::from_str(&text).unwrap();
        assert_eq!(back.code, crate::codes::CONNECTION_REQUIRED);
        assert!(back.detail.is_empty());
    }
}
