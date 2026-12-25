use super::wire::WireReply;
use mss_transport::feature::{
    CLIENT_UPDATE_CHUNK as CHUNK, CLIENT_UPDATE_MAX_APK, ClientUpdateRoute, update_digest,
};
use mygs_library::sweep::{Stop, Swept};
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;
use std::time::{Duration, SystemTime};

/// A superseded update file stays this long, so a device that is fetching it can finish.
const KEEP_SUPERSEDED: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Package {
    package: String,
    version_name: String,
    version_code: u64,
    signer_sha256: String,
    sha256: String,
    size: u64,
}

/// `id` is this device's or a current group member's client id.
pub(super) fn paired(native: &Path, id: &str) -> bool {
    crate::group::member_kinds(native).is_ok_and(|kinds| kinds.contains_key(id))
}

fn regular_file(path: &Path) -> Option<(File, u64)> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    let meta = file.metadata().ok()?;
    (meta.is_file() && owned(&meta)).then_some((file, meta.len()))
}

fn owned(meta: &fs::Metadata) -> bool {
    meta.uid() == unsafe { libc::geteuid() } && meta.mode() & 0o022 == 0
}

fn package_at(dir: &Path, hash: &str) -> Option<(Package, File)> {
    if !update_digest(hash) {
        return None;
    }
    let (sidecar, length) = regular_file(&dir.join(format!("{hash}.json")))?;
    if length > 4096 {
        return None;
    }
    let info: Package = serde_json::from_reader(sidecar.take(4096)).ok()?;
    if info.sha256 != hash
        || !update_digest(&info.signer_sha256)
        || !(1..=i64::MAX as u64).contains(&info.version_code)
        || !(1..=80).contains(&info.version_name.len())
        || info.version_name.chars().any(char::is_control)
        || !(1..=CLIENT_UPDATE_MAX_APK).contains(&info.size)
    {
        return None;
    }
    let (apk, length) = regular_file(&dir.join(format!("{hash}.apk")))?;
    (length == info.size).then_some((info, apk))
}

pub(super) fn serve(dir: &Path, method: &str, path: &str) -> WireReply {
    let Some(route) = ClientUpdateRoute::parse(method, path) else {
        return WireReply::error(400, "bad-client-update-request");
    };
    let unavailable = || WireReply::error(404, "client-update-unavailable");
    if !fs::symlink_metadata(dir).is_ok_and(|meta| meta.is_dir() && owned(&meta)) {
        return unavailable();
    }
    match route {
        ClientUpdateRoute::Info {
            package,
            signer,
            installed,
        } => {
            let Ok(entries) = fs::read_dir(dir) else {
                return unavailable();
            };
            let best = entries
                .flatten()
                .filter_map(|entry| {
                    let name = entry.file_name();
                    let hash = name.to_str()?.strip_suffix(".json")?;
                    let (info, _) = package_at(dir, hash)?;
                    (info.package == package
                        && info.signer_sha256 == signer
                        && info.version_code > installed)
                        .then_some(info)
                })
                .max_by(|left, right| {
                    (left.version_code, &left.sha256).cmp(&(right.version_code, &right.sha256))
                });
            match best {
                Some(info) => WireReply::json(200, &serde_json::json!(info)),
                None => unavailable(),
            }
        }
        ClientUpdateRoute::Chunk {
            package,
            sha256,
            offset,
        } => {
            let Some((info, mut apk)) = package_at(dir, sha256) else {
                return unavailable();
            };
            if info.package != package || offset >= info.size {
                return unavailable();
            }
            let size = (info.size - offset).min(CHUNK as u64) as usize;
            let mut body = vec![0; size];
            if let Err(error) = apk
                .seek(SeekFrom::Start(offset))
                .and_then(|_| apk.read_exact(&mut body))
            {
                mygs_library::log::line(
                    "host",
                    &format!("reading Android update chunk failed: {error}"),
                );
                return WireReply::error(503, "client-update-read-failed");
            }
            WireReply {
                status: 200,
                content_type: "application/vnd.android.package-archive".into(),
                body,
                etag: None,
            }
        }
    }
}

/// The cleanup rule for Android update files: per package and signer the
/// entry `serve` offers stays; the others go once they are a day old. The description file
/// goes first, so an entry is never offered without its APK, and an APK a stopped pass left
/// without a description is finished by the next one.
pub(super) fn sweep(dir: &Path, now: SystemTime, dry: bool, stop: &dyn Stop) -> Swept {
    let mut out = Swept::default();
    if !fs::symlink_metadata(dir).is_ok_and(|meta| meta.is_dir() && owned(&meta)) {
        return out;
    }
    let names: Vec<String> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .collect();
    fn stems<'a>(names: &'a [String], suffix: &'a str) -> impl Iterator<Item = &'a str> {
        let found = names
            .iter()
            .filter_map(move |name| name.strip_suffix(suffix));
        found.filter(|hash| update_digest(hash))
    }
    let old = |path: &Path| {
        fs::symlink_metadata(path)
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|written| now.duration_since(written).ok())
            .is_some_and(|age| age >= KEEP_SUPERSEDED)
    };
    let entries: Vec<Package> = stems(&names, ".json")
        .filter_map(|hash| Some(package_at(dir, hash)?.0))
        .collect();
    // Hash, log name and bytes of what goes: superseded entries, then APKs left alone.
    let mut gone: Vec<(&str, String, u64)> = entries
        .iter()
        .filter(|info| {
            entries.iter().any(|other| {
                other.package == info.package
                    && other.signer_sha256 == info.signer_sha256
                    && (other.version_code, &other.sha256) > (info.version_code, &info.sha256)
            })
        })
        .map(|info| {
            let name = format!("{}-{}", info.package, info.version_code);
            (info.sha256.as_str(), name, info.size)
        })
        .collect();
    gone.extend(
        stems(&names, ".apk")
            .filter(|hash| !names.contains(&format!("{hash}.json")))
            .filter_map(|hash| {
                let (_, size) = regular_file(&dir.join(format!("{hash}.apk")))?;
                Some((hash, "unfinished".to_owned(), size))
            }),
    );
    for (hash, name, bytes) in gone {
        if stop.stop() {
            out.stopped = true;
            break;
        }
        let apk = dir.join(format!("{hash}.apk"));
        if !old(&apk) {
            continue;
        }
        let removed = dry
            || [apk.with_extension("json"), apk]
                .iter()
                .all(|path| fs::remove_file(path).is_ok() || fs::symlink_metadata(path).is_err());
        let done = match (removed, dry) {
            (false, _) => "failed",
            (true, true) => "would remove",
            (true, false) => "removed",
        };
        mygs_library::log::line(
            "storage-sweep",
            &format!("{done} kind=update-file name={name} bytes={bytes}"),
        );
        if removed {
            out.removed += 1;
            out.bytes += bytes;
        } else {
            out.failed += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use sha2::{Digest, Sha256};
    use std::os::unix::fs::PermissionsExt;

    const PACKAGE: &str = "app.mygs.tv";

    fn fixture(dir: &Path, package: &str, code: u64, signer: &str, bytes: &[u8]) -> String {
        let hash = format!("{:x}", Sha256::digest(bytes));
        let stem = dir.join(&hash);
        std::fs::write(stem.with_extension("apk"), bytes).unwrap();
        std::fs::write(
            stem.with_extension("json"),
            json!({
                "package":package,"versionCode":code,"versionName":format!("0.29.{code}"),
                "signerSha256":signer,"sha256":hash,"size":bytes.len()
            })
            .to_string(),
        )
        .unwrap();
        hash
    }

    #[test]
    fn client_update_info_selects_newest_matching_package_and_signer() {
        let dir = tempfile::tempdir().unwrap();
        let signer = "a".repeat(64);
        fixture(dir.path(), PACKAGE, 2, &signer, b"old");
        let hash = fixture(dir.path(), PACKAGE, 3, &signer, b"new");
        fixture(dir.path(), PACKAGE, 6, &"b".repeat(64), b"other signer");
        fixture(dir.path(), "app.mygs.phone", 7, &signer, b"phone");
        std::fs::write(dir.path().join("bad.json"), b"{}").unwrap();
        let path = format!("/mygs/v1/client-updates/{PACKAGE}/info/{signer}/2");
        let reply = serve(dir.path(), "GET", &path);
        assert_eq!(reply.status, 200);
        let info: serde_json::Value = serde_json::from_slice(&reply.body).unwrap();
        assert_eq!(info["sha256"], hash);
        assert_eq!(info["versionCode"], 3);
        assert_eq!(
            serve(
                dir.path(),
                "GET",
                &format!("/mygs/v1/client-updates/{PACKAGE}/info/{signer}/3")
            )
            .status,
            404
        );
    }

    #[test]
    fn client_update_rejects_noncanonical_chunks_and_other_paths() {
        let digest = "a".repeat(64);
        for (method, path) in [
            (
                "POST",
                format!("/mygs/v1/client-updates/{PACKAGE}/apk/{digest}/0"),
            ),
            (
                "GET",
                format!("/mygs/v1/client-updates/{PACKAGE}/apk/{digest}/1"),
            ),
            (
                "GET",
                format!("/mygs/v1/client-updates/{PACKAGE}/apk/{digest}/-1"),
            ),
            (
                "GET",
                format!("/mygs/v1/client-updates/{PACKAGE}/apk/{digest}/0/.."),
            ),
            (
                "GET",
                format!("/mygs/v1/client-updates/io.other.app/apk/{digest}/0"),
            ),
            ("GET", format!("/mygs/v1/client-updates/{PACKAGE}/apk/../0")),
        ] {
            assert!(ClientUpdateRoute::parse(method, &path).is_none(), "{path}");
        }
    }

    #[tokio::test]
    async fn client_update_round_trip_forwards_bounded_binary_chunks() {
        let dir = tempfile::tempdir().unwrap();
        let signer = "a".repeat(64);
        let apk = vec![13; CHUNK + 32];
        let hash = fixture(dir.path(), PACKAGE, 3, &signer, &apk);
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let socket = dir.path().join("api.sock");
        let listener = tokio::net::UnixListener::bind(&socket).unwrap();
        std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600)).unwrap();
        let updates = dir.path().to_path_buf();
        let server = tokio::spawn(async move {
            for _ in 0..3 {
                let (mut stream, _) = listener.accept().await.unwrap();
                let super::super::wire::Incoming::Json(request) =
                    super::super::wire::read_request(&mut stream).await.unwrap()
                else {
                    panic!("expected an owner request");
                };
                assert_eq!(
                    request["client"]["id"],
                    "a3b08db9-cf8b-4265-9714-bc60856c7dbc"
                );
                let reply = serve(
                    &updates,
                    request["method"].as_str().unwrap(),
                    request["path"].as_str().unwrap(),
                );
                super::super::wire::write_reply(&mut stream, &reply)
                    .await
                    .unwrap();
            }
        });
        let client: crate::feature::TrustedClient = serde_json::from_value(json!({
            "id":"a3b08db9-cf8b-4265-9714-bc60856c7dbc", "name":"TV"
        }))
        .unwrap();
        let mut request = crate::feature::FeatureRequest {
            request_id: 1,
            method: "GET".into(),
            path: format!("/mygs/v1/client-updates/{PACKAGE}/info/{signer}/1"),
            body: None,
            if_none_match: None,
        };
        let response = crate::feature::forward(&socket, &client, &request)
            .await
            .unwrap();
        assert_eq!(response.header.status, 200);
        let mut downloaded = Vec::new();
        for offset in [0, CHUNK] {
            request.path = format!("/mygs/v1/client-updates/{PACKAGE}/apk/{hash}/{offset}");
            let response = crate::feature::forward(&socket, &client, &request)
                .await
                .unwrap();
            assert_eq!(response.header.status, 200);
            assert_eq!(
                response.header.content_type,
                "application/vnd.android.package-archive"
            );
            downloaded.extend_from_slice(&response.body);
        }
        assert_eq!(downloaded, apk);
        server.await.unwrap();
    }

    struct Never;
    impl Stop for Never {
        fn stop(&self) -> bool {
            false
        }
    }

    fn written(dir: &Path, hash: &str, at: SystemTime) {
        for kind in ["apk", "json"] {
            let path = dir.join(format!("{hash}.{kind}"));
            if let Ok(file) = File::options().write(true).open(path) {
                file.set_modified(at).unwrap();
            }
        }
    }

    #[test]
    fn sweep_keeps_the_served_update_and_removes_superseded_ones_after_a_day() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let (signer, other) = ("a".repeat(64), "b".repeat(64));
        let now = std::time::UNIX_EPOCH + Duration::from_secs(2_000_000_000);
        let days = |n: u64| now - Duration::from_secs(n * 24 * 60 * 60);
        let old = fixture(dir.path(), PACKAGE, 2, &signer, b"old");
        let fresh = fixture(dir.path(), PACKAGE, 3, &signer, b"superseded today");
        let served = fixture(dir.path(), PACKAGE, 4, &signer, b"served");
        let other_signer = fixture(dir.path(), PACKAGE, 1, &other, b"other signer");
        let phone = fixture(dir.path(), "app.mygs.phone", 1, &signer, b"phone");
        // An APK whose description a stopped pass already removed, and one being published.
        let left = fixture(dir.path(), PACKAGE, 1, &signer, b"left");
        let arriving = fixture(dir.path(), PACKAGE, 5, &signer, b"arriving");
        for hash in [&left, &arriving] {
            std::fs::remove_file(dir.path().join(format!("{hash}.json"))).unwrap();
        }
        std::fs::write(dir.path().join("notes.txt"), b"not an update").unwrap();
        for hash in [&old, &served, &other_signer, &phone, &left] {
            written(dir.path(), hash, days(40));
        }
        for hash in [&fresh, &arriving] {
            written(dir.path(), hash, now);
        }
        let has = |hash: &str, kind: &str| dir.path().join(format!("{hash}.{kind}")).exists();

        let dry = sweep(dir.path(), now, true, &Never);
        assert_eq!((dry.removed, dry.bytes, dry.failed), (2, 7, 0));
        assert!(has(&old, "apk") && has(&old, "json") && has(&left, "apk"));

        assert_eq!(sweep(dir.path(), now, false, &Never), dry);
        assert!(!has(&old, "apk") && !has(&old, "json") && !has(&left, "apk"));
        for hash in [&fresh, &served, &other_signer, &phone] {
            assert!(has(hash, "apk") && has(hash, "json"));
        }
        assert!(has(&arriving, "apk") && dir.path().join("notes.txt").exists());
        // The host still serves the newest, and nothing more goes.
        let path = format!("/mygs/v1/client-updates/{PACKAGE}/info/{signer}/1");
        let info: serde_json::Value =
            serde_json::from_slice(&serve(dir.path(), "GET", &path).body).unwrap();
        assert_eq!(info["sha256"], served);
        assert_eq!(sweep(dir.path(), now, false, &Never), Swept::default());
        // The one superseded today goes a day later.
        let later = sweep(
            dir.path(),
            now + KEEP_SUPERSEDED + Duration::from_secs(60),
            false,
            &Never,
        );
        assert_eq!(later.removed, 2);
        assert!(!has(&fresh, "apk") && !has(&arriving, "apk") && has(&served, "apk"));
    }

    #[test]
    fn sweep_asked_to_stop_removes_nothing() {
        struct Now;
        impl Stop for Now {
            fn stop(&self) -> bool {
                true
            }
        }
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let signer = "a".repeat(64);
        let now = std::time::UNIX_EPOCH + Duration::from_secs(2_000_000_000);
        let old = fixture(dir.path(), PACKAGE, 2, &signer, b"old");
        let new = fixture(dir.path(), PACKAGE, 3, &signer, b"new");
        for hash in [&old, &new] {
            written(dir.path(), hash, now - 2 * KEEP_SUPERSEDED);
        }
        let swept = sweep(dir.path(), now, false, &Now);
        assert!(swept.stopped && swept.removed == 0);
        assert!(dir.path().join(format!("{old}.apk")).exists());
    }
}
