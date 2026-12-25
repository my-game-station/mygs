//! Now playing between members: each host sends its own record to the other
//! computers of its group when it changes, to a member that comes online, and every 30 s
//! while it plays. A received record is kept 75 s from its last refresh, only while its
//! sender is a member, and only from the host it describes; the newest per host wins.
use super::*;
use crate::group::now_playing::NowPlaying;

/// A playing host sends its record again this often.
pub const NOW_PLAYING_RESEND: Duration = Duration::from_secs(30);
/// A member's record not refreshed for this long is dropped.
pub const NOW_PLAYING_KEEP: Duration = Duration::from_secs(75);
const TICK: Duration = Duration::from_secs(5);

#[derive(Default)]
pub(super) struct Records {
    own: Option<NowPlaying>,
    own_sent: Option<Instant>,
    members: HashMap<DeviceId, (NowPlaying, Instant)>,
}

impl Station {
    /// Bumped whenever the members' records change (`now_playing_members`).
    pub fn subscribe_now_playing(&self) -> watch::Receiver<u64> {
        self.now_playing_notify.subscribe()
    }

    fn now_playing_changed(&self) {
        self.now_playing_notify
            .send_modify(|n| *n = n.wrapping_add(1));
    }

    /// This host's record, from the daemon: a change goes to every member now.
    pub fn set_now_playing(self: &Arc<Self>, record: NowPlaying) {
        {
            let mut records = guard(&self.now_playing);
            if records.own.as_ref() == Some(&record) {
                return;
            }
            records.own = Some(record);
        }
        let station = self.clone();
        tokio::spawn(async move { station.publish_now_playing().await });
    }

    /// The other computers of the group: the members that keep a now playing table.
    fn computers(&self) -> Vec<(DeviceId, Vec<u8>)> {
        self.other_members(|member| member.kind == DeviceKind::Computer)
    }

    /// Send this host's record to every other computer of the group.
    pub async fn publish_now_playing(self: &Arc<Self>) {
        guard(&self.now_playing).own_sent = Some(Instant::now());
        let mut tasks = tokio::task::JoinSet::new();
        for (id, certificate) in self.computers() {
            let station = self.clone();
            tasks.spawn(async move { station.send_now_playing(&id, &certificate).await });
        }
        while tasks.join_next().await.is_some() {}
    }

    /// A member came online: it gets this host's record now.
    pub(super) fn catch_up(&self, id: &DeviceId) {
        if guard(&self.now_playing).own.is_none() {
            return;
        }
        let Some(certificate) = lock(&self.group)
            .member(id)
            .filter(|member| member.kind == DeviceKind::Computer)
            .map(|member| member.certificate.clone())
        else {
            return;
        };
        let (Some(station), Ok(runtime)) =
            (self.me.upgrade(), tokio::runtime::Handle::try_current())
        else {
            return;
        };
        let id = id.clone();
        runtime.spawn(async move { station.send_now_playing(&id, &certificate).await });
    }

    async fn send_now_playing(&self, id: &DeviceId, certificate: &[u8]) {
        let Some(record) = guard(&self.now_playing).own.clone() else {
            return;
        };
        let result = async {
            let reached = self.reach(id, certificate).await?;
            let sent = async {
                let (mut send, mut recv) = reached.connection.open_bi().await?;
                write(&mut send, &request(Action::NowPlaying { record })).await?;
                let reply: Value = read(&mut recv).await?;
                ensure!(reply["ok"] == true, "refused");
                anyhow::Ok(())
            }
            .await;
            reached.connection.close(0u32.into(), b"done");
            sent
        }
        .await;
        if let Err(error) = result {
            log::line(&format!(
                "now playing to {} not sent: {error:#}",
                log::account(id)
            ));
        }
    }

    /// Member `from` sent `record`. Refused (false) when it describes another host, is
    /// malformed or oversized (`NowPlaying::valid`), or `from` is not a computer member; an older record than the one kept is ignored (true).
    pub fn received_now_playing(&self, from: &DeviceId, record: NowPlaying) -> bool {
        if record.host != *from || !record.valid(now_ms()) {
            return false;
        }
        {
            // Only a computer of the group hosts games.
            let g = lock(&self.group);
            if *from == g.me()
                || g.member(from)
                    .is_none_or(|member| member.kind != DeviceKind::Computer)
            {
                return false;
            }
        }
        let changed = {
            let mut records = guard(&self.now_playing);
            let kept = records.members.get(from).map(|(kept, _)| kept);
            if kept.is_some_and(|kept| kept.order() > record.order()) {
                return true;
            }
            let changed = kept != Some(&record);
            records
                .members
                .insert(from.clone(), (record, Instant::now()));
            changed
        };
        if changed {
            self.now_playing_changed();
        }
        true
    }

    /// The members' records kept now (current members, refreshed within 75 s).
    pub fn now_playing_members(&self) -> Vec<NowPlaying> {
        let now = Instant::now();
        let g = lock(&self.group);
        let mut records: Vec<NowPlaying> = guard(&self.now_playing)
            .members
            .iter()
            .filter(|(id, (_, at))| {
                g.is_member(id) && now.saturating_duration_since(*at) < NOW_PLAYING_KEEP
            })
            .map(|(_, (record, _))| record.clone())
            .collect();
        records.sort_by(|a, b| a.host.cmp(&b.host));
        records
    }

    /// Drop the records not refreshed by `now` and those of devices no longer members;
    /// true when any went.
    pub fn expire_now_playing(&self, now: Instant) -> bool {
        let gone = {
            let g = lock(&self.group);
            let mut records = guard(&self.now_playing);
            let before = records.members.len();
            records.members.retain(|id, (_, at)| {
                g.is_member(id) && now.saturating_duration_since(*at) < NOW_PLAYING_KEEP
            });
            records.members.len() != before
        };
        if gone {
            self.now_playing_changed();
        }
        gone
    }

    /// At worker start: expire members' records, and send this host's again every 30 s
    /// while it plays.
    pub fn keep_now_playing(self: &Arc<Self>) {
        let station = self.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(TICK);
            loop {
                tick.tick().await;
                station.expire_now_playing(Instant::now());
                let due = {
                    let records = guard(&station.now_playing);
                    records.own.as_ref().is_some_and(|own| own.game.is_some())
                        && records
                            .own_sent
                            .is_none_or(|at| at.elapsed() >= NOW_PLAYING_RESEND)
                };
                if due {
                    station.publish_now_playing().await;
                }
            }
        });
    }
}
