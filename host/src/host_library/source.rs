//! Library requests from the QUIC side: the daemon-backed source and the in-process one.
use super::extension::refresh_all;
use super::routes::Routed;
use super::{HostLibrary, Reply, RunState, scan_blocking};
use crate::feature::TrustedClient;
use crate::{GameInfo, launch_resolver};
use anyhow::Result;
use mss_transport::feature::FeatureResponse;
use std::future::Future;
use std::path::Path;
use std::sync::Arc;

/// The daemon-backed source is today's behaviour.
pub trait LibrarySource {
    fn list(&self, client: &TrustedClient) -> impl Future<Output = Result<Vec<GameInfo>>> + Send;
}

pub struct DaemonLibrary<'a> {
    pub api_socket: &'a Path,
}

impl LibrarySource for DaemonLibrary<'_> {
    async fn list(&self, client: &TrustedClient) -> Result<Vec<GameInfo>> {
        launch_resolver::library(self.api_socket, client).await
    }
}

#[derive(Clone)]
pub struct InProcessLibrary(pub Arc<tokio::sync::Mutex<HostLibrary>>);

impl InProcessLibrary {
    pub async fn metrics_game(&self, id: &str) -> Option<(String, String)> {
        self.0.lock().await.metrics_game(id)
    }

    pub async fn session_target(
        &self,
        game_id: &str,
    ) -> Option<(Arc<mygs_extension::supervisor::Supervisor>, String)> {
        self.0.lock().await.session_target(game_id)
    }

    pub fn new(library: HostLibrary) -> Self {
        Self(Arc::new(tokio::sync::Mutex::new(library)))
    }

    /// From the next scan on, fetch covers by name in the background (the host turns it on;
    /// `false` also stops the running pass, for shutdown).
    pub async fn set_cover_fetch(&self, on: bool) {
        self.0.lock().await.set_cover_fetch(on);
    }

    /// From the next pass on, match games online (the host sets this up).
    pub async fn set_matching(&self, matching: crate::metadata::Matching) {
        self.0.lock().await.set_matching(matching);
    }

    /// Start the background pass again (a game information setting changed).
    pub async fn request_pass(&self) {
        self.0.lock().await.request_pass();
    }

    /// From the next reload on, the catalogue also lists the games `catalogue` reads.
    pub async fn set_store_catalogue(&self, catalogue: super::StoreCatalogue) {
        self.0.lock().await.set_store_catalogue(catalogue);
    }

    /// The host's stores, for built-in stores that launch through the contract.
    pub async fn set_store_registry(
        &self,
        stores: std::sync::Arc<crate::host_daemon::store_registry::StoreRegistry>,
    ) {
        self.0.lock().await.set_store_registry(stores);
    }

    /// Reload without holding the library lock across writes or adapter calls: scan on the
    /// blocking pool, refresh every extension at once, then swap the snapshot in. Reloads
    /// are serialized; readers keep the old snapshot meanwhile.
    pub async fn reload(&self) {
        self.reload_because("other").await;
    }

    /// `reload`, logged with what asked for it (`reason`) and how long it took.
    pub async fn reload_because(&self, reason: &str) {
        let gate = self.0.lock().await.reload_gate();
        self.reload_gated(reason, gate.lock_owned().await).await;
    }

    /// The reload steps. `gate` goes with the writes, which a dropped caller does not end: the
    /// next reload starts after them.
    async fn reload_gated(&self, reason: &str, gate: tokio::sync::OwnedMutexGuard<()>) {
        let started = std::time::Instant::now();
        let (inputs, stores) = {
            let library = self.0.lock().await;
            // The running background pass goes on; the new snapshot's pass takes only the
            // games that are new or changed, after it.
            (library.inputs().clone(), library.store_catalogue())
        };
        let scan = scan_blocking(inputs, stores).await;
        let scanned = started.elapsed();
        let jobs = self.0.lock().await.prepare(&scan);
        let results = refresh_all(jobs).await;
        let refreshed = started.elapsed();
        let mut library = self.0.clone().lock_owned().await;
        // On the blocking pool, as a slow disk must not hold up the host's other work.
        let swapped = tokio::task::spawn_blocking(move || {
            let seen = library.apply(scan, results);
            let games = library.game_count();
            drop(library);
            seen.record();
            drop(gate);
            games
        });
        let games = match swapped.await {
            Ok(games) => games,
            Err(error) => {
                mygs_library::log::line("library", &format!("reload failed: {error}"));
                return;
            }
        };
        mygs_library::log::line(
            "library",
            &format!(
                "reload reason={reason} games={games} scan_ms={} extensions_ms={} elapsed_ms={}",
                scanned.as_millis(),
                (refreshed - scanned).as_millis(),
                started.elapsed().as_millis()
            ),
        );
    }

    /// Load once, on first use. Concurrent first callers share one load.
    pub async fn ensure_loaded(&self) {
        if self.0.lock().await.loaded() {
            return;
        }
        let gate = self.0.lock().await.reload_gate();
        let gate = gate.lock_owned().await;
        if !self.0.lock().await.loaded() {
            self.reload_gated("first-use", gate).await;
        }
    }

    /// Stop adapters idle past their timeout; the library lock is not held while they stop.
    pub async fn reap_idle(&self) {
        let supervisors = self.0.lock().await.supervisors();
        for s in supervisors {
            s.reap_idle().await;
        }
    }

    /// One call to an installed extension's adapter. The library lock is not held during it.
    pub async fn call_extension(
        &self,
        id: &str,
        method: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value> {
        self.ensure_loaded().await;
        let supervisor = self
            .0
            .lock()
            .await
            .supervisor(id)
            .ok_or_else(|| anyhow::anyhow!("The emulator is not installed."))?;
        supervisor.call(method, params).await
    }

    /// Serve a feature request for one of this service's routes; `None` for other routes.
    pub async fn feature(
        &self,
        method: &str,
        path: &str,
        if_none_match: Option<&str>,
        client: Option<&TrustedClient>,
        run: &RunState,
    ) -> Option<Reply> {
        self.ensure_loaded().await;
        let routed = self
            .0
            .lock()
            .await
            .route(method, path, if_none_match, client, run)?;
        Some(match routed {
            Routed::Reply(reply) => reply,
            Routed::Art(source) => {
                let tag = if_none_match.map(str::to_owned);
                tokio::task::spawn_blocking(move || source.read(tag.as_deref()))
                    .await
                    .unwrap_or_else(|_| Reply::error(500, "internal"))
            }
        })
    }

    /// `feature` as a QUIC feature response.
    pub async fn feature_response(
        &self,
        request_id: u64,
        method: &str,
        path: &str,
        if_none_match: Option<&str>,
        client: Option<&TrustedClient>,
        run: &RunState,
    ) -> Option<FeatureResponse> {
        self.feature(method, path, if_none_match, client, run)
            .await
            .map(|r| r.into_feature(request_id))
    }
}

impl LibrarySource for InProcessLibrary {
    async fn list(&self, _client: &TrustedClient) -> Result<Vec<GameInfo>> {
        self.ensure_loaded().await;
        Ok(self.0.lock().await.game_infos())
    }
}
