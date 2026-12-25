//! Joining the trusted group (spec "Joining"). The requests, their limits, the network side
//! and the leave outbox live in `mss_transport::group` (shared with the Android app); the
//! host adds the daemon's notifications of incoming requests.
pub use mss_transport::group::joins::*;
pub use mss_transport::group::{gate, outbox};

use serde_json::Value;

/// The worker posts the incoming requests to the daemon, which keeps one notification per
/// request (`group-join:<request>`).
pub const INCOMING_ROUTE: &str = "/mygs/internal/group-incoming";

/// Post `{"group","incoming":[{"request","name"}]}` to the daemon at `api_socket`.
pub async fn post_incoming(
    api_socket: &std::path::Path,
    me: &crate::feature::TrustedClient,
    body: &Value,
) -> anyhow::Result<()> {
    let request = mss_transport::feature::FeatureRequest {
        request_id: 0,
        method: "POST".into(),
        path: INCOMING_ROUTE.into(),
        body: Some(body.clone()),
        if_none_match: None,
    };
    let response = crate::feature::forward_owner(api_socket, me, &request).await?;
    anyhow::ensure!(
        response.header.status == 200,
        "status {}",
        response.header.status
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use mss_transport::group::codes as group;
    use mygs_store_contract::codes;

    /// The group's codes are the contract's.
    #[test]
    fn group_codes_are_the_contract_codes() {
        for (shared, contract) in [
            (group::REMOVED, codes::REMOVED),
            (group::NOT_MEMBER, codes::NOT_MEMBER),
            (group::REJECTED, codes::REJECTED),
            (group::WRONG_PICK, codes::WRONG_PICK),
            (group::BUSY, codes::BUSY),
            (group::EXPIRED, codes::EXPIRED),
            (group::GROUP_FULL, codes::GROUP_FULL),
            (group::WAIT, codes::WAIT),
            (group::WAITING, codes::WAITING),
            (group::CONNECTION_REQUIRED, codes::CONNECTION_REQUIRED),
        ] {
            assert_eq!(shared, contract);
        }
    }
}
