//! Amazon Games (Prime Gaming) as a built-in store. This MIT crate drives the pinned
//! [nile](https://github.com/imLinguin/nile) (GPL-3.0) as a separate program and contains
//! none of its code; it was ported from the `amazon-mygs` extension adapter (also MIT).
//!
//! The host passes the data folder (`default_data_dir`), the nile path (`MYGS_NILE_BINARY`)
//! and the Secret Service (`SecretService`).
mod files;
#[cfg(test)]
#[path = "../../home_for_tests.rs"]
mod home_for_tests;
mod nile;
mod own;
mod process;
mod session;
mod store;
mod worker;

pub use nile::FINISH_PREFIX;
pub use session::{KEYRING_MESSAGE, SecretService, SessionVault};
pub use store::{AmazonStore, ROUTE, default_data_dir};

/// The folder this store's games install into inside a game location.
pub const GAMES_FOLDER: &str = "Amazon Games";

/// What adding Amazon downloads: nile 1.2.0 (commit `1ed408ab`), GPL-3.0, run as a
/// separate program.
pub fn content() -> mygs_store_contract::StoreContent {
    let assets = [
        (
            "x86_64",
            "https://github.com/imLinguin/nile/releases/download/v1.2.0/nile_linux_x86_64",
            "d73519514df9d52c50c6feec629373cc3a0d9504e087b6c7372a8ca8a95e7bfe",
        ),
        (
            "aarch64",
            "https://github.com/imLinguin/nile/releases/download/v1.2.0/nile_linux_arm64",
            "197859c629c47e4e4d7ed1d2a290b7bef1e778f891ff8ca42ba65dbb020ba751",
        ),
    ];
    mygs_store_contract::StoreContent::Tools(
        mygs_store_contract::content::pinned_for_arch("nile", "1.2.0", 64 << 20, &assets)
            .into_iter()
            .collect(),
    )
}
