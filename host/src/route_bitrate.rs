//! Host-owned estimates of sustained encoded video delivery. Pairing profile
//! storage is private, atomic, bounded and independent of timing on the media lane.
use crate::{private_file, route_path};
use anyhow::{Result, ensure};
use mss_transport::quinn;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    net::IpAddr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Instant,
};

const FILE: &str = "video-route-history.json";
const MAX_ROUTES: usize = 128;
const FRESH_MS: u64 = 7 * 24 * 3600 * 1000;
const REFRESH_MS: u64 = 3600 * 1000;
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Estimate {
    kbps: u32,
    measured_ms: u64,
}
impl Estimate {
    fn fresh(&self, now: u64) -> bool {
        (1000..=360_000).contains(&self.kbps)
            && now
                .checked_sub(self.measured_ms)
                .is_some_and(|age| age < FRESH_MS)
    }
}
#[derive(Clone, Serialize, Deserialize)]
struct History {
    version: u32,
    routes: BTreeMap<String, Estimate>,
}
impl Default for History {
    fn default() -> Self {
        Self {
            version: 1,
            routes: BTreeMap::new(),
        }
    }
}
impl History {
    fn read(bytes: Option<&[u8]>) -> Result<Self> {
        let state: Self = match bytes {
            Some(b) => serde_json::from_slice(b)?,
            None => Self::default(),
        };
        ensure!(
            state.version == 1 && state.routes.len() <= MAX_ROUTES,
            "unsupported route history"
        );
        Ok(state)
    }
    fn save(&mut self, key: &str, kbps: Option<u32>, now: u64) -> bool {
        if let Some(kbps) = kbps {
            if self.routes.get(key).is_some_and(|old| {
                old.fresh(now)
                    && old.kbps.abs_diff(kbps) < (old.kbps / 10).max(250)
                    && now - old.measured_ms < REFRESH_MS
            }) {
                return false;
            }
            self.routes.retain(|_, r| r.fresh(now));
            self.routes.insert(
                key.to_owned(),
                Estimate {
                    kbps,
                    measured_ms: now,
                },
            );
            if self.routes.len() > MAX_ROUTES
                && let Some(oldest) = self
                    .routes
                    .iter()
                    .filter(|(k, _)| k.as_str() != key)
                    .min_by_key(|(_, r)| r.measured_ms)
                    .map(|(k, _)| k.clone())
            {
                self.routes.remove(&oldest);
            }
            true
        } else {
            self.routes.remove(key).is_some()
        }
    }
}

#[derive(Clone)]
pub struct Store {
    profile: Arc<PathBuf>,
    cache: Arc<Mutex<Cache>>,
}
struct Cache {
    state: History,
    generation: u64,
    writing: bool,
}
impl Store {
    pub fn load(profile: &Path) -> Result<Self> {
        let state = private_file::edit_private_file(profile, FILE, |bytes| {
            Ok((None, History::read(bytes)?))
        })?;
        Ok(Self {
            profile: Arc::new(profile.to_owned()),
            cache: Arc::new(Mutex::new(Cache {
                state,
                generation: 0,
                writing: false,
            })),
        })
    }
    fn seed(&self, key: &str, now: u64) -> Option<u32> {
        let cache = self.cache.lock().ok()?;
        let seen = cache.state.routes.get(key)?.clone();
        seen.fresh(now).then(|| (seen.kbps * 85 / 100).max(1000))
    }
    fn update(&self, key: &str, kbps: Option<u32>, now: u64) {
        let mut cache = self.cache.lock().unwrap();
        if !cache.state.save(key, kbps, now) {
            return;
        }
        cache.generation += 1;
        if cache.writing {
            return;
        }
        cache.writing = true;
        drop(cache);
        let store = self.clone();
        tokio::task::spawn_blocking(move || store.flush());
    }
    fn flush(&self) {
        loop {
            let (state, generation) = {
                let c = self.cache.lock().unwrap();
                (c.state.clone(), c.generation)
            };
            let result = private_file::edit_private_file(&self.profile, FILE, |bytes| {
                // Preserve newer/unknown or damaged state if the file changed externally.
                History::read(bytes)?;
                Ok((Some(serde_json::to_vec(&state)?), ()))
            });
            if let Err(error) = result {
                mygs_library::log::line("video", &format!("route history save failed: {error:#}"));
            }
            let mut cache = self.cache.lock().unwrap();
            if cache.generation == generation {
                cache.writing = false;
                return;
            }
        }
    }
}

#[derive(Clone)]
pub struct Route {
    store: Store,
    device: String,
    remote: IpAddr,
    host_tag: Option<u64>,
    receiver_tag: u64,
}
fn key(device: &str, remote: IpAddr, host: Option<u64>, receiver: u64) -> Option<String> {
    if receiver == 0 {
        return None;
    }
    let host = host?;
    let hash =
        Sha256::digest(serde_json::to_vec(&(device, remote.to_canonical(), host, receiver)).ok()?);
    Some(format!("{hash:x}"))
}
impl Route {
    pub async fn identify(
        store: &Store,
        device: &str,
        peer: &quinn::Connection,
        receiver_tag: u64,
    ) -> Self {
        let store = store.clone();
        let remote = peer.remote_address();
        Self {
            store,
            device: device.into(),
            remote: remote.ip().to_canonical(),
            host_tag: route_path::tag(remote, peer.local_ip()).await,
            receiver_tag,
        }
    }
    pub fn seed(&self) -> Option<u32> {
        let key = key(&self.device, self.remote, self.host_tag, self.receiver_tag)?;
        self.store.seed(&key, private_file::unix_ms().ok()?)
    }
    pub(crate) fn learner(self, now: Instant) -> Learner {
        let key = key(&self.device, self.remote, self.host_tag, self.receiver_tag);
        Learner {
            route: self,
            key,
            checked: now,
            minimum: 0,
            count: 0,
        }
    }
    pub(crate) fn initial_tag(&self) -> u64 {
        self.receiver_tag
    }
}
pub(crate) struct Learner {
    route: Route,
    key: Option<String>,
    checked: Instant,
    minimum: u32,
    count: u8,
}
impl Learner {
    pub(crate) async fn recheck(
        &mut self,
        peer: &quinn::Connection,
        receiver: Option<u64>,
        now: Instant,
    ) {
        let remote = peer.remote_address();
        let ip = remote.ip().to_canonical();
        if now.duration_since(self.checked) >= route_path::RECHECK || ip != self.route.remote {
            self.route.host_tag = route_path::tag(remote, peer.local_ip()).await;
            self.checked = now;
            self.route.remote = ip;
        }
        let next = receiver.and_then(|tag| key(&self.route.device, ip, self.route.host_tag, tag));
        if next != self.key {
            self.key = next;
            self.count = 0;
            self.minimum = 0;
        }
    }
    pub(crate) fn observe(&mut self, congested: bool, delivered: Option<u32>, now_ms: u64) {
        let Some(key) = self.key.as_ref() else {
            return;
        };
        if congested {
            self.route.store.update(key, None, now_ms);
        } else if let Some(kbps) = delivered {
            self.minimum = if self.count == 0 {
                kbps
            } else {
                self.minimum.min(kbps)
            };
            self.count += 1;
            if self.count < 5 {
                return;
            }
            self.route.store.update(key, Some(self.minimum), now_ms);
        }
        self.count = 0;
        self.minimum = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::time::Duration;

    async fn flushed(store: &Store) {
        tokio::time::timeout(Duration::from_secs(3), async {
            while store.cache.lock().unwrap().writing {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn relaunch_uses_only_recent_sustained_delivery_and_congestion_revokes_it() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::load(dir.path()).unwrap();
        let remote = "192.0.2.4".parse().unwrap();
        let route = Route {
            store: store.clone(),
            device: "private-paired-device".into(),
            remote,
            host_tag: Some(12),
            receiver_tag: 15,
        };
        let mut learner = route.learner(Instant::now());
        let key = learner.key.clone().unwrap();
        let start = 100000;
        // An isolated burst, a quiet pause, and four good windows don't qualify.
        learner.observe(false, Some(20000), start);
        learner.observe(false, None, start + 1000);
        for i in 2..6 {
            learner.observe(false, Some(15000), start + i * 1000);
        }
        assert_eq!(store.seed(&key, start + 6000), None);
        learner.observe(false, Some(12000), start + 6000);
        assert_eq!(store.seed(&key, start + 6000), Some(10200));
        for i in 7..90 {
            learner.observe(false, None, start + i * 1000);
        }
        assert_eq!(store.cache.lock().unwrap().generation, 1);
        flushed(&store).await;

        let file = dir.path().join(FILE);
        assert_eq!(
            std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let private = std::fs::read_to_string(&file).unwrap();
        assert!(!private.contains("192.0.2.4") && !private.contains("private-paired-device"));
        let reopened = Store::load(dir.path()).unwrap();
        assert_eq!(reopened.seed(&key, start + 90000), Some(10200));
        assert_eq!(reopened.seed(&key, start + 6000 + FRESH_MS), None);
        assert_eq!(reopened.seed(&key, start), None);
        for other in [
            super::key("private-paired-device", remote, Some(12), 16),
            super::key("private-paired-device", remote, Some(13), 15),
            super::key("different-device", remote, Some(12), 15),
            super::key(
                "private-paired-device",
                "192.0.2.5".parse().unwrap(),
                Some(12),
                15,
            ),
        ] {
            assert_eq!(reopened.seed(&other.unwrap(), start + 90000), None);
        }
        assert!(super::key("device", remote, Some(12), 0).is_none());
        learner.observe(true, Some(1800), start + 91000);
        assert_eq!(store.seed(&key, start + 91000), None);
        flushed(&store).await;
        assert_eq!(
            Store::load(dir.path()).unwrap().seed(&key, start + 92000),
            None
        );
    }

    #[test]
    fn unknown_version_and_links_are_preserved_and_route_count_is_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FILE);
        let foreign = br#"{"version":99,"routes":{}}"#;
        std::fs::write(&file, foreign).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(Store::load(dir.path()).is_err());
        assert_eq!(std::fs::read(&file).unwrap(), foreign);
        std::fs::remove_file(&file).unwrap();
        symlink(dir.path().join("no-target"), file).unwrap();
        assert!(Store::load(dir.path()).is_err());
        let mut history = History::default();
        for i in 0..=MAX_ROUTES {
            assert!(history.save(&i.to_string(), Some(8000), i as u64));
        }
        assert_eq!(history.routes.len(), MAX_ROUTES);
        assert!(!history.routes.contains_key("0"));
    }
}
