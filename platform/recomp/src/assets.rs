//! Picking the release asset for this machine from its name.
pub use mygs_extension::install::pick_recomp_asset as pick;

#[cfg(test)]
mod tests {
    use super::*;
    use mygs_extension::forge::Asset;

    const ID: &str = "sample-recomp";

    fn asset(name: &str) -> Asset {
        Asset {
            name: name.to_string(),
            url: format!("https://example.org/{name}"),
            size: 1,
            digest: None,
        }
    }

    #[test]
    fn the_recomplauncher_zip_is_preferred() {
        let assets = vec![
            asset("SHA256SUMS"),
            asset("SHA256SUMS.sig"),
            asset("builder-v1.2.3-linux-x64.tar.zst"),
            asset("builder-v1.2.3-windows-x64-recomplauncher.zip"),
            asset("builder-v1.2.3-linux-x64-recomplauncher.zip"),
            asset("builder-v1.2.3-linux-aarch64-recomplauncher.zip"),
            asset("builder-v1.2.3-linux-arm64-recomplauncher.zip"),
        ];
        assert_eq!(
            pick(&assets, "linux", "x86_64", ID).unwrap().name,
            "builder-v1.2.3-linux-x64-recomplauncher.zip"
        );
        assert_eq!(
            pick(&assets, "linux", "aarch64", ID).unwrap().name,
            "builder-v1.2.3-linux-aarch64-recomplauncher.zip"
        );
        assert_eq!(
            pick(&assets, "windows", "x86_64", ID).unwrap().name,
            "builder-v1.2.3-windows-x64-recomplauncher.zip"
        );
        assert_eq!(pick(&assets, "macos", "x86_64", ID), None);

        for arch in ["x64", "x86_64", "amd64"] {
            let list = vec![asset("builder-v2-linux-amd64.tar.gz")];
            assert_eq!(
                pick(&list, "linux", arch, ID).unwrap().name,
                "builder-v2-linux-amd64.tar.gz"
            );
        }
        let list = vec![asset("builder-v2-linux-arm64.tar.xz")];
        assert_eq!(
            pick(&list, "linux", "aarch64", ID).unwrap().name,
            "builder-v2-linux-arm64.tar.xz"
        );
        let list = vec![asset("builder-v2-linux-x86_64.zip")];
        assert_eq!(
            pick(&list, "linux", "x86_64", ID).unwrap().name,
            "builder-v2-linux-x86_64.zip"
        );
    }

    #[test]
    fn tool_and_symbol_assets_are_skipped() {
        let assets = vec![
            asset("SHA256SUMS"),
            asset("builder-linux-x64.json"),
            asset("builder-linux-x64.zip.sha256"),
            asset("builder-linux-x64.sig"),
            asset("builder-linux-x64-symbols.zip"),
            asset("builder-linux-x64-debug.zip"),
            asset("builder-linux-x64-source.tar.gz"),
            asset("builder-linux-x64-patch.zip"),
            asset("builder-linux-x64-server-recomplauncher.zip"),
            asset("builder-linux-x64-patcher.zip"),
            asset("builder-linux-x64-dumper.zip"),
            asset("builder-linux-x64-extractor.zip"),
            asset("builder-linux-x64.tar.zst"),
        ];
        assert_eq!(
            pick(&assets, "linux", "x86_64", ID).unwrap().name,
            "builder-linux-x64.tar.zst"
        );
        let tools = vec![asset("builder-linux-x64-extractor.zip")];
        assert!(pick(&tools, "linux", "x86_64", ID).is_none());
        let not_archive = vec![asset("builder-linux-x64-recomplauncher.bin")];
        assert!(pick(&not_archive, "linux", "x86_64", ID).is_none());
    }

    fn picked<'a>(names: &[&'a str], arch: &str) -> Option<&'a str> {
        let mut assets: Vec<Asset> = names.iter().map(|name| asset(name)).collect();
        let first = pick(&assets, "linux", arch, ID).map(|a| a.name.clone());
        assets.reverse();
        let second = pick(&assets, "linux", arch, ID).map(|a| a.name.clone());
        assert_eq!(first, second, "the list order changed the pick");
        names
            .iter()
            .find(|name| first.as_deref() == Some(**name))
            .copied()
    }

    #[test]
    fn os_only_names_are_picked() {
        for name in [
            "Sample-Linux.tar.xz",
            "Sample-1.0-linux.zip",
            "sample_linux64.tar.gz",
            "Sample-1.0.AppImage",
            "Sample-x86_64.AppImage",
        ] {
            assert_eq!(picked(&[name], "x86_64"), Some(name));
        }
        for name in [
            "Sample-x64.zip",
            "Sample-windows.zip",
            "Sample-linux.7z",
            "Sample-linux.rar",
            "sample-linux-x64.deb",
            "sample-linux-x64.rpm",
            "sample-linux-x64.flatpak",
            "Sample-x86_64.AppImage.zsync",
            "sample-linux-src.zip",
            "sample-linux-sources.zip",
            "sample-linux-patches.zip",
            "sample-linux-dbg.zip",
            "sample-linux-debuginfo.zip",
            "sample-linux-switch.zip",
        ] {
            assert_eq!(picked(&[name], "x86_64"), None, "{name}");
        }
        // The processor word is preferred, and an archive goes before an AppImage.
        assert_eq!(
            picked(
                &[
                    "a-linux.zip",
                    "sample-linux-x64.zip",
                    "a-linux-x64.AppImage"
                ],
                "x86_64"
            ),
            Some("sample-linux-x64.zip")
        );
        // Equal names but for an extra word: the plain one.
        assert_eq!(
            picked(&["s-linux-x64-lite.zip", "s-linux-x64.zip"], "x86_64"),
            Some("s-linux-x64.zip")
        );
        assert!(pick(&[asset("Sample-x86_64.AppImage")], "windows", "x86_64", ID).is_none());
    }

    #[test]
    fn another_processor_is_never_picked() {
        for name in [
            "sample-linux-arm64.zip",
            "sample-linux-aarch64.tar.gz",
            "Sample-aarch64.AppImage",
            "sample-linuxarm64.zip",
            "sample-linux32.zip",
            "sample-linux-32.zip",
            "sample-linux-arm64v8a.zip",
            "sample-linux-rpi4.zip",
            "sample-linux-i686.zip",
            "sample-linux-x86.zip",
            "sample-linux-armv7l.zip",
            "sample-linux-riscv64.zip",
            "sample-linux-arm64-recomplauncher.zip",
        ] {
            assert_eq!(picked(&[name], "x86_64"), None, "{name}");
        }
        for name in [
            "sample-linux-x64.zip",
            "sample-linux64.zip",
            "S-x86_64.AppImage",
        ] {
            assert_eq!(picked(&[name], "aarch64"), None, "{name}");
        }
        assert_eq!(
            picked(&["sample-linux-x86-64.zip"], "x86_64"),
            Some("sample-linux-x86-64.zip")
        );
    }

    #[test]
    fn tools_rank_below_the_game() {
        for tool in [
            "SampleModTool-linux-x64-v1.0.tar.xz",
            "tool-linux-x64.tar.xz",
            "sample-relay-linux-x64.zip",
        ] {
            assert_eq!(
                picked(
                    &[tool, "SampleGame-linux-v1.0.0-longer-name.tar.xz"],
                    "x86_64"
                ),
                Some("SampleGame-linux-v1.0.0-longer-name.tar.xz")
            );
            assert_eq!(
                picked(&[tool, "SampleGame-1.0.0-long-version.AppImage"], "x86_64"),
                Some("SampleGame-1.0.0-long-version.AppImage")
            );
        }
    }

    #[test]
    fn mixed_release_lists_pick_the_game() {
        for (names, wanted) in [
            (
                &[
                    "sample-linux.tar.xz",
                    "sample-source.zip",
                    "sample-symbols.zip",
                ][..],
                Some("sample-linux.tar.xz"),
            ),
            (
                &["Sample-Linux-arm64.tar.gz", "Sample-Linux-x64.tar.gz"],
                Some("Sample-Linux-x64.tar.gz"),
            ),
            (
                &["sp-linux-x86_64.tar.gz", "sp-linux-arm64-vr.AppImage"],
                Some("sp-linux-x86_64.tar.gz"),
            ),
            (
                &[
                    "ZX-Converter-x86_64.AppImage",
                    "Sample-Game-1.2.3-x86_64.AppImage",
                ],
                Some("Sample-Game-1.2.3-x86_64.AppImage"),
            ),
            // A bundled library does not win by its processor word.
            (
                &[
                    "codec-linux-x64.zip",
                    "SampleGame-Linux.zip",
                    "Sample-Linux.zip",
                ],
                Some("Sample-Linux.zip"),
            ),
            (
                &["other-linux.zip", "third-linux-x64.zip"],
                Some("third-linux-x64.zip"),
            ),
            (
                &["codec-7.1.2.tar.xz", "sample-linux.zip"],
                Some("sample-linux.zip"),
            ),
            (
                &[
                    "codec-7.1.2.tar.xz",
                    "sample-smallboard-arm64.tar.gz",
                    "sample-handheld.zip",
                    "sample-windows-x64.zip",
                ],
                None,
            ),
        ] {
            assert_eq!(picked(names, "x86_64"), wanted, "{names:?}");
        }
    }
}
