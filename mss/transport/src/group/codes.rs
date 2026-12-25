//! The group's refusal codes, the same strings as `stores/contract/src/codes.rs` (the host
//! checks that they match). The asking device words its screen from the code.
pub const REMOVED: &str = "removed";
pub const NOT_MEMBER: &str = "not-member";
pub const REJECTED: &str = "rejected";
pub const WRONG_PICK: &str = "wrong-pick";
pub const BUSY: &str = "busy";
pub const EXPIRED: &str = "expired";
pub const GROUP_FULL: &str = "full";
pub const WAIT: &str = "wait";
pub const WAITING: &str = "waiting";
/// This device's own ask or invite found no answer.
pub const CONNECTION_REQUIRED: &str = "connection-required";
