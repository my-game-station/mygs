//! What a built-in store downloads when the owner adds it. The host fetches it as one
//! job and checks every file against its pin.

/// A store's extra content beyond MyGS itself.
#[derive(Clone, Debug, Default)]
pub enum StoreContent {
    /// Nothing to download.
    #[default]
    None,
    /// Pinned helper programs, each saved under its `name` in the store's content folder.
    Tools(Vec<PinnedTool>),
}

/// One pinned download: the file is refused unless its SHA-256 matches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinnedTool {
    /// The file name in the content folder (`gogdl`).
    pub name: &'static str,
    pub version: &'static str,
    /// An `https` URL.
    pub url: &'static str,
    /// Lower-case hex.
    pub sha256: &'static str,
    /// The most bytes the download may have.
    pub limit: u64,
}

/// One tool's build for each architecture: `(std::env::consts::ARCH, url, sha256)`.
pub type ArchAssets = [(&'static str, &'static str, &'static str)];

/// `PinnedTool` for this machine's architecture, `None` when the tool has no build for it.
pub fn pinned_for_arch(
    name: &'static str,
    version: &'static str,
    limit: u64,
    assets: &ArchAssets,
) -> Option<PinnedTool> {
    assets
        .iter()
        .find(|(arch, _, _)| *arch == std::env::consts::ARCH)
        .map(|(_, url, sha256)| PinnedTool {
            name,
            version,
            url,
            sha256,
            limit,
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tool_is_pinned_for_this_architecture_only() {
        let assets = [
            (std::env::consts::ARCH, "https://example.invalid/a", "aa"),
            ("other", "https://example.invalid/b", "bb"),
        ];
        let tool = pinned_for_arch("tool", "1.0", 10, &assets).unwrap();
        assert_eq!((tool.url, tool.sha256), ("https://example.invalid/a", "aa"));
        assert!(pinned_for_arch("tool", "1.0", 10, &assets[1..]).is_none());
    }
}
