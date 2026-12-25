//! Reading one version of Epic's saves whole. `sync-saves` gives the save that was
//! uploaded last, whatever its name; `download-saves` gives every version, each in a folder of
//! its name. Legendary sets each file's time to its version's name, so a copy says itself which
//! version it is.
use crate::{
    EpicService,
    cloud::{SaveFolder, TRANSFER_LIMIT},
    cloud_copy::{PrivateFolder, RemoteCopy, folder_bytes},
    process::ProcessRequest,
};
use anyhow::{Result, bail, ensure};
use std::{sync::Arc, time::Duration};

/// All versions of a game together may take this much room while one of them is read.
const ALL_VERSIONS_LIMIT: u64 = 2 * 1024 * 1024 * 1024;

impl EpicService {
    /// Reads `version` while Epic's newest stays `newest`. The inner error is a save Epic lists
    /// but cannot give whole. `own`: this host's upload, which is not asked for twice when the
    /// last upload cannot be read.
    pub(crate) async fn read_version(
        &self,
        folder: &SaveFolder,
        version: &str,
        own: bool,
    ) -> Result<Result<RemoteCopy>> {
        let private = Arc::new(PrivateFolder::new(self.root(), &folder.app)?);
        let given = self
            .transfer_saves(&folder.app, &private.path, false)
            .await
            .and_then(|()| RemoteCopy::open(private, "", folder));
        let read = match given {
            Ok(copy) if copy.version == version => Ok(copy),
            Err(error) if own => Err(error),
            _ => self
                .read_named(folder, version, None)
                .await
                .map(|(copy, _)| copy),
        };
        self.still_newest(folder, version).await?;
        Ok(read)
    }

    pub(crate) async fn still_newest(&self, folder: &SaveFolder, newest: &str) -> Result<()> {
        let listed = self.list_remote(&folder.app).await?;
        ensure!(
            listed.last().is_some_and(|now| now == newest),
            "Epic's saves changed while they were read"
        );
        Ok(())
    }

    /// `version` out of all versions, and `also` when Epic can give that one whole too. Each
    /// counts by what Legendary says of it alone and by its files' time; another broken version
    /// does not matter.
    pub(crate) async fn read_named(
        &self,
        folder: &SaveFolder,
        version: &str,
        also: Option<&str>,
    ) -> Result<(RemoteCopy, Option<RemoteCopy>)> {
        let private = Arc::new(PrivateFolder::new(self.root(), &folder.app)?);
        // A state of its own: Legendary reads where to put the saves from its configuration.
        let state = private.path.join("legendary");
        crate::files::private_dir(&state)?;
        let to = private.path.to_string_lossy().replace('%', "%%");
        std::fs::write(
            state.join("config.ini"),
            format!("[Legendary]\ninstall_dir = {to}\ndisable_update_check = true\n"),
        )?;
        let helper = self.helper()?;
        let args = ["download-saves".into(), folder.app.clone()];
        let run = self.legendary(ProcessRequest {
            executable: &helper,
            config_dir: &state,
            run_dir: None,
            args: &args,
            stdin: None,
            timeout: TRANSFER_LIMIT,
            cancel: self.stop(),
            progress: None,
            capture_json: false,
        });
        let small = async {
            while folder_bytes(&private.path) <= ALL_VERSIONS_LIMIT {
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
        };
        let whole = tokio::select! {
            whole = run => whole?,
            () = small => bail!("Epic's saves of this game are too large to read"),
        };
        let whole = String::from_utf8_lossy(&whole);
        let open = |version: &str| {
            ensure!(
                whole.lines().any(|name| name == version),
                "Epic cannot give this save whole"
            );
            let name = version.trim_end_matches(".manifest");
            let inside = format!(".saves/{}/{name}", folder.app);
            let copy = RemoteCopy::open(private.clone(), &inside, folder)?;
            ensure!(copy.version == version, "Epic gave another save");
            Ok(copy)
        };
        Ok((open(version)?, also.and_then(|also| open(also).ok())))
    }
}
