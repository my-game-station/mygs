//! The foreground listener: one QUIC endpoint with this device's key that serves join steps
//! (`GroupAsk`, `GroupNonce`, `GroupInvite`, `GroupOffer`, `GroupSettled`) and sync
//! (`group.hello`), and the mDNS announcement of this device (alone) or its group (member).
//! Nothing else is served: an Android device hosts no games.
use anyhow::{Context, Result, bail};
use mss_transport::group::DeviceKind;
use mss_transport::group::link::Message;
use mss_transport::group::owner::lock;
use mss_transport::group::station::{Action, Request, Station};
use mss_transport::quinn;
use mygs_discovery::{Announce, Announcer};
use serde_json::Value;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

/// A grant carries every entry; 4096 entries fit with room to spare.
const MAX_FRAME: usize = 8 << 20;
const STEP: Duration = Duration::from_secs(10);
/// A caller that is not a member must finish its first request within this.
const FIRST_REQUEST: Duration = Duration::from_secs(5);
/// A member's announced name rotates on the hour; refreshed this often.
const ROTATE: Duration = Duration::from_secs(600);

pub(super) struct Listener {
    endpoint: quinn::Endpoint,
    announcer: Option<Announcer>,
    accept: tokio::task::JoinHandle<()>,
    rotate: tokio::task::JoinHandle<()>,
}

impl Listener {
    /// Bind `port` on every interface with the station's key and announce.
    /// Bind `bind` with the station's key and announce there (not on loopback). `rotated`
    /// runs every `ROTATE` to move a member's announcement to this hour's name.
    pub(super) fn start(
        station: Arc<Station>,
        bind: SocketAddr,
        name: &str,
        kind: DeviceKind,
        rotated: fn(),
    ) -> Result<Listener> {
        let identity = lock(&station.group).identity().clone();
        let endpoint = mss_transport::bind_server(bind, &identity)?;
        let port = endpoint.local_addr()?.port();
        let announcer = match announcement(&station, name, kind) {
            Some(what) => what.with(|what| mygs_discovery::announce(what, bind.ip(), port))?,
            None => None,
        };
        let accept = tokio::spawn(serve(station, endpoint.clone()));
        // The announcement follows the group through `refresh`; this only rotates the name.
        let rotate = tokio::spawn(async move {
            loop {
                tokio::time::sleep(ROTATE).await;
                rotated();
            }
        });
        Ok(Listener {
            endpoint,
            announcer,
            accept,
            rotate,
        })
    }

    #[cfg(test)]
    pub(super) fn address(&self) -> Result<SocketAddr> {
        Ok(self.endpoint.local_addr()?)
    }

    /// The group changed: serve a new key (`rekey`) and announce what this device is now.
    pub(super) fn refresh(&mut self, station: &Station, name: &str, kind: DeviceKind, rekey: bool) {
        if rekey {
            let identity = lock(&station.group).identity().clone();
            if let Err(error) = mss_transport::set_identity(&self.endpoint, &identity) {
                eprintln!("group: new key not served: {error:#}");
            }
        }
        if let (Some(announcer), Some(what)) = (&self.announcer, announcement(station, name, kind))
            && let Err(error) = what.with(|what| announcer.update(what))
        {
            eprintln!("group: announcement not updated: {error:#}");
        }
    }

    /// Withdraw the announcement and close every connection (their requests end).
    pub(super) async fn stop(self) {
        self.accept.abort();
        self.rotate.abort();
        self.endpoint.close(0u32.into(), b"background");
        if let Some(announcer) = self.announcer {
            let _ = announcer.stop().await;
        }
    }
}

/// What this device announces, owned so the borrow in `Announce` can be taken.
enum Owned {
    Alone {
        device_id: String,
        name: String,
        kind: &'static str,
    },
    Member {
        device_id: String,
        group_id: String,
        group_name: String,
        reach_key: [u8; 32],
    },
}

impl Owned {
    fn with<T>(&self, f: impl FnOnce(Announce<'_>) -> T) -> T {
        f(match self {
            Owned::Alone {
                device_id,
                name,
                kind,
            } => Announce::Alone {
                device_id,
                name,
                kind,
            },
            Owned::Member {
                device_id,
                group_id,
                group_name,
                reach_key,
            } => Announce::Member {
                device_id,
                group_id,
                group_name,
                reach_key,
            },
        })
    }
}

/// An alone device announces its name and kind; a member only its group.
fn announcement(station: &Station, name: &str, kind: DeviceKind) -> Option<Owned> {
    let g = lock(&station.group);
    let device_id = g.me();
    Some(match (g.info(), g.reach_key()) {
        (Some(info), Some(reach_key)) => Owned::Member {
            device_id,
            group_id: info.id.clone(),
            group_name: info.name.clone(),
            reach_key,
        },
        (Some(_), None) => return None,
        (None, _) => Owned::Alone {
            device_id,
            name: name.to_owned(),
            kind: kind.as_str(),
        },
    })
}

async fn serve(station: Arc<Station>, endpoint: quinn::Endpoint) {
    while let Some(incoming) = endpoint.accept().await {
        let station = station.clone();
        tokio::spawn(async move {
            if let Ok(connection) = incoming.await
                && let Err(error) = serve_connection(station, connection).await
            {
                eprintln!("group: connection ended: {error:#}");
            }
        });
    }
}

/// One caller: a member syncs first (`group.hello`) and may then offer requests; anyone else
/// may only ask or invite, within `FIRST_REQUEST`.
async fn serve_connection(station: Arc<Station>, connection: quinn::Connection) -> Result<()> {
    let deadline = tokio::time::Instant::now() + FIRST_REQUEST;
    let mut member = None;
    loop {
        let accepted = async {
            let (send, mut recv) = connection.accept_bi().await?;
            let frame: Value =
                tokio::time::timeout(STEP, mss_transport::read_bounded(&mut recv, MAX_FRAME))
                    .await??
                    .context("the caller ended the stream")?;
            anyhow::Ok((send, recv, frame))
        };
        let (mut send, mut recv, frame) = if member.is_some() {
            accepted.await?
        } else {
            tokio::time::timeout_at(deadline, accepted).await??
        };
        if frame["type"] == "group.hello" {
            let hello: Message = serde_json::from_value(frame)?;
            member = station
                .answer(&connection, hello, &mut send, &mut recv)
                .await?;
            if member.is_none() {
                let _ = tokio::time::timeout(Duration::from_secs(2), send.stopped()).await;
                return Ok(());
            }
            continue;
        }
        let request: Request = serde_json::from_value(frame)?;
        let deadline = match member {
            Some(_) => tokio::time::Instant::now() + FIRST_REQUEST,
            None => deadline,
        };
        match (request.action, &member) {
            (Action::GroupCard {}, _) => return station.serve_card(&connection, send).await,
            (Action::GroupAsk { name, kind }, _) => {
                let station = station.clone();
                return station
                    .serve_ask(connection.clone(), name, kind, send, recv, deadline)
                    .await;
            }
            (Action::GroupInvite { group, from, kind }, _) => {
                let station = station.clone();
                return station
                    .serve_invite(connection.clone(), group, from, kind, send, recv, deadline)
                    .await;
            }
            (
                Action::GroupOffer {
                    request,
                    requester,
                    right,
                },
                Some(holder),
            ) => {
                let (station, holder) = (station.clone(), holder.clone());
                tokio::spawn(async move {
                    if let Err(error) = station
                        .serve_offer(holder, request, requester, right, send, recv)
                        .await
                    {
                        eprintln!("group: offer ended: {error:#}");
                    }
                });
            }
            _ => bail!("unexpected request"),
        }
    }
}
