//! `group/ended.json`: the entries of groups that ended here with a removal in them. A device
//! removed by the only other member hears of it when it next calls: the group is gone here by
//! then, but its signed `remove` is still the answer. Kept 30 days, the last few groups.
use super::outbox::KEEP_MS;
use super::owner::past_of;
use super::{DeviceId, Entry, load_private, save_private};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::Path;

const FILE: &str = "ended.json";
const VERSION: u32 = 1;
const MAX_FILE: u64 = 32 * 1024 * 1024;
const MAX_GROUPS: usize = 4;

#[derive(Debug, Serialize, Deserialize)]
struct Group {
    /// The counted `remove` entries.
    removals: Vec<Entry>,
    /// Every entry of the group, for a removal's past.
    entries: Vec<Entry>,
    saved_ms: u64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub(super) struct Ended {
    version: u32,
    /// The newest last.
    groups: Vec<Group>,
}

impl Ended {
    /// A file that cannot be read is logged and counts as empty: it only tells removed devices
    /// why they are refused.
    pub(super) fn load(directory: &Path, now: u64) -> Ended {
        match load_private::<Ended>(directory, FILE, MAX_FILE, "ended groups") {
            Ok(Some(mut ended)) if ended.version == VERSION => {
                let held = ended.groups.len();
                ended.drop_old(now);
                if ended.groups.len() != held
                    && let Err(error) = ended.save(directory)
                {
                    super::log::line(&format!("ended groups not trimmed: {error:#}"));
                }
                return ended;
            }
            Ok(Some(_)) => super::log::line("unsupported ended groups version"),
            Ok(None) => {}
            Err(error) => super::log::line(&format!("ended groups not read: {error:#}")),
        }
        Ended::default()
    }

    pub(super) fn keep(
        &mut self,
        directory: &Path,
        removals: Vec<Entry>,
        entries: Vec<Entry>,
        now: u64,
    ) -> Result<()> {
        self.version = VERSION;
        self.drop_old(now);
        self.groups.push(Group {
            removals,
            entries,
            saved_ms: now,
        });
        let extra = self.groups.len().saturating_sub(MAX_GROUPS);
        self.groups.drain(..extra);
        self.save(directory)
    }

    fn drop_old(&mut self, now: u64) {
        self.groups
            .retain(|group| now.saturating_sub(group.saved_ms) <= KEEP_MS);
    }

    fn save(&self, directory: &Path) -> Result<()> {
        save_private(directory, FILE, &serde_json::to_vec(self)?)
    }

    /// The past and the `remove` of `id`.
    pub(super) fn removal_of(&self, id: &DeviceId, now: u64) -> Option<(Vec<Entry>, Entry)> {
        let kept = |group: &&Group| now.saturating_sub(group.saved_ms) <= KEEP_MS;
        self.groups.iter().rev().filter(kept).find_map(|group| {
            let removal = group
                .removals
                .iter()
                .find(|e| e.body.subject.as_ref() == Some(id))?;
            let entries = group.entries.iter().map(|e| (e.hash(), e.clone()));
            Some((past_of(&entries.collect(), removal), removal.clone()))
        })
    }
}
