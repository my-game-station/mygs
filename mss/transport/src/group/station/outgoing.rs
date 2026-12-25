//! This device's own ask or invite: it connects to the other device, shows the digits
//! (`outgoing` in `group.status`) and waits for the answer in the background.
use super::*;

/// The device an ask or invite reached, by its certificate, and the address it answered on.
pub(super) struct Answered {
    certificate: Vec<u8>,
    address: SocketAddr,
}

impl Answered {
    fn device(&self) -> DeviceId {
        device_id_of(&self.certificate)
    }
}

impl Station {
    /// Take a `{"granted":{"group","entries"}}` reply: this device joins that group, then
    /// syncs toward every member so each knows it at once. The address a device it asked
    /// `answered` on is kept first: without a LAN search it is the only way to any member. An
    /// invited device has none, it sees only the inviter's outgoing port.
    pub(super) fn adopt_grant(
        self: &Arc<Self>,
        reply: &Value,
        target: &Target,
        answered: Option<&Answered>,
    ) -> Result<()> {
        let entries: Vec<Entry> =
            serde_json::from_value(reply["granted"]["entries"].clone()).context("no grant")?;
        let of = |id: &GroupId| {
            entries
                .iter()
                .any(|e| e.hash() == *id && matches!(e.body.payload, Payload::Create { .. }))
        };
        if let Target::Group(id) = target {
            ensure!(of(id), "the grant is for another group");
        }
        let mut g = lock(&self.group);
        if let Some(id) = g.group_id() {
            ensure!(of(id), "already in another group");
            let changed = g.accept(entries)?;
            self.push(changed);
        } else {
            g.adopt(entries)?;
        }
        ensure!(g.is_member(&g.me()), "the grant does not admit this device");
        drop(g);
        if let Some(answered) = answered {
            self.keep_address(&answered.device(), answered.address);
        }
        self.signed();
        Ok(())
    }

    /// `group.ask` or `group.invite` (with `invite`) toward a nearby row: answers at once;
    /// the ask runs here in the background and `group.status` shows it as `outgoing`, so the
    /// daemon's short forward never waits on a slow device. Cancel works from the start.
    pub fn start(
        self: &Arc<Self>,
        addresses: Vec<SocketAddr>,
        target: Target,
        to: String,
        invite: bool,
    ) -> Value {
        let (cancel, cancelled) = oneshot::channel();
        self.set_outgoing(Outgoing {
            request: String::new(),
            digits: None,
            to: to.clone(),
            expires_at: Instant::now() + REQUEST_TTL,
            refused: None,
            cancel: Some(cancel),
        });
        let station = self.clone();
        tokio::spawn(async move {
            let asked = async {
                match (&target, invite) {
                    (Target::Device(device), true) => {
                        station.invite_at(&addresses, device, &to).await
                    }
                    (_, true) => bail!("only an alone device can be invited"),
                    (_, false) => station.ask_at(&addresses, target.clone(), &to).await,
                }
            };
            let result = tokio::select! {
                result = asked => result,
                // Cancelled, or the digits replaced this pending ask.
                _ = cancelled => return,
            };
            let pending = || {
                guard(&station.outgoing)
                    .as_ref()
                    .is_some_and(|o| o.request.is_empty() && o.refused.is_none())
            };
            match result {
                Ok(reply) if reply["granted"] == true && pending() => {
                    *guard(&station.outgoing) = None;
                    station.changed();
                }
                Ok(_) => {}
                Err(error) => {
                    log::line(&format!("ask: {error:#}"));
                    if pending() {
                        station.refused(Refusal::Unreachable, &to);
                    }
                }
            }
        });
        json!({"ok": true, "started": true})
    }

    /// The first of `addresses` that answers, without pinning: the certificate it shows
    /// and that address.
    async fn connect_any(
        &self,
        addresses: &[SocketAddr],
    ) -> Result<(quinn::Endpoint, quinn::Connection, Answered)> {
        let identity = lock(&self.group).identity().clone();
        for address in addresses.iter().take(8) {
            if let Ok(Ok((endpoint, connection, certificate))) =
                tokio::time::timeout(REACH, crate::connect_unpinned(*address, &identity)).await
            {
                let answered = Answered {
                    certificate,
                    address: *address,
                };
                return Ok((endpoint, connection, answered));
            }
        }
        bail!("no address answered")
    }

    fn set_outgoing(&self, outgoing: Outgoing) {
        if let Some(cancel) = guard(&self.outgoing)
            .replace(outgoing)
            .and_then(|old| old.cancel)
        {
            let _ = cancel.send(());
        }
        self.changed();
    }

    /// Stop this device's waiting ask, if any: it joined or created a group another way.
    pub(super) fn end_outgoing(&self) {
        if let Some(cancel) = guard(&self.outgoing).take().and_then(|o| o.cancel) {
            let _ = cancel.send(());
        }
    }

    fn refused(&self, refusal: Refusal, to: &str) -> Value {
        self.set_outgoing(Outgoing {
            request: String::new(),
            digits: None,
            to: to.to_owned(),
            expires_at: Instant::now(),
            refused: Some(refusal),
            cancel: None,
        });
        let mut reply = json!({"ok": false, "error": refusal.code()});
        if let Refusal::Wait(secs) = refusal {
            reply["wait_secs"] = json!(secs);
        }
        reply
    }

    /// `group.ask`: ask the device or group at `addresses` to let this alone device join.
    /// Returns once the digits are known; the grant is waited for in the background. A key that
    /// group removed never comes back: this device takes a new one and asks once more with it.
    pub async fn ask_at(
        self: &Arc<Self>,
        addresses: &[SocketAddr],
        target: Target,
        to: &str,
    ) -> Result<Value> {
        let mut new_key = false;
        let (endpoint, connection, answered, mut send, mut recv, reply) = loop {
            ensure!(lock(&self.group).group_id().is_none(), "already in a group");
            let (endpoint, connection, answered) = self.connect_any(addresses).await?;
            if let Target::Device(id) = &target {
                ensure!(answered.device() == *id, "another device answered");
            }
            let (mut send, mut recv) = connection.open_bi().await?;
            let ask = Action::GroupAsk {
                name: self.name(),
                kind: self.kind,
            };
            write(&mut send, &request(ask)).await?;
            let reply: Value = read(&mut recv).await?;
            if new_key || Refusal::parse(&reply) != Some(Refusal::Removed) {
                break (endpoint, connection, answered, send, recv, reply);
            }
            self.replace_removed_key()?;
            new_key = true;
        };
        if reply.get("granted").is_some() {
            self.adopt_grant(&reply, &target, Some(&answered))?;
            return Ok(json!({"ok": true, "granted": true}));
        }
        if let Some(refusal) = Refusal::parse(&reply) {
            return Ok(self.refused(refusal, to));
        }
        let request_id = reply["request"]
            .as_str()
            .context("no request id")?
            .to_owned();
        let commitment = reply["commitment"]
            .as_str()
            .and_then(unhex32)
            .context("no commitment")?;
        if let Target::Group(id) = &target {
            ensure!(
                reply["group"]["id"].as_str() == Some(id.as_str()),
                "a device of another group answered"
            );
        }
        let mine = Nonce::random();
        let nonce = Action::GroupNonce {
            request: request_id.clone(),
            nonce: hex(&mine.0),
        };
        write(&mut send, &request(nonce)).await?;
        let reply: Value = read(&mut recv).await?;
        if let Some(refusal) = Refusal::parse(&reply) {
            return Ok(self.refused(refusal, to));
        }
        let revealed = reply["reveal"]
            .as_str()
            .and_then(unhex32)
            .map(Nonce)
            .context("no reveal")?;
        ensure!(
            check_reveal(&commitment, &revealed),
            "the reveal does not match"
        );
        let me = lock(&self.group).identity().certificate_der().to_vec();
        let shown = digits::digits(&me, &answered.certificate, &mine.0, &revealed.0);
        let (cancel, cancelled) = oneshot::channel();
        self.set_outgoing(Outgoing {
            request: request_id.clone(),
            digits: Some(shown),
            to: to.to_owned(),
            expires_at: Instant::now() + REQUEST_TTL,
            refused: None,
            cancel: Some(cancel),
        });
        let (station, request_id_for_task, to) = (self.clone(), request_id.clone(), to.to_owned());
        tokio::spawn(async move {
            let _endpoint = endpoint;
            let reply = tokio::select! {
                reply = crate::read_bounded::<Value>(&mut recv, MAX_FRAME) => reply.ok().flatten(),
                _ = cancelled => None,
                _ = tokio::time::sleep(REQUEST_TTL + STEP) => None,
            };
            connection.close(0u32.into(), b"done");
            station.ended(&request_id_for_task, reply, &target, &answered, &to);
        });
        Ok(json!({"ok": true, "request": request_id, "digits": shown}))
    }

    /// This alone device still has a key a group removed: take a new one, as on a removal.
    fn replace_removed_key(&self) -> Result<()> {
        {
            let mut g = lock(&self.group);
            ensure!(g.group_id().is_none(), "already in a group");
            g.become_alone(true)?;
        }
        log::line("this device's key was removed from the group it asks: new key");
        self.rekeyed.store(true, Ordering::SeqCst);
        self.changed();
        Ok(())
    }

    /// A new ask begins: the last one's refusal is over.
    pub fn forget_refusal(&self) {
        let ended = guard(&self.outgoing)
            .take_if(|o| o.refused.is_some())
            .is_some();
        if ended {
            self.changed();
        }
    }

    /// The asked device answered (or the ask was cancelled): `reply` is its final frame.
    fn ended(
        self: &Arc<Self>,
        request: &str,
        reply: Option<Value>,
        target: &Target,
        answered: &Answered,
        to: &str,
    ) {
        let current = guard(&self.outgoing)
            .as_ref()
            .is_some_and(|o| o.request == request);
        if !current {
            return;
        }
        let refusal = match reply {
            Some(reply) if reply.get("granted").is_some() => {
                match self.adopt_grant(&reply, target, Some(answered)) {
                    Ok(()) => {
                        log::line("joined");
                        *guard(&self.outgoing) = None;
                        self.changed();
                        return;
                    }
                    Err(error) => {
                        log::line(&format!("grant not taken: {error:#}"));
                        Refusal::Rejected
                    }
                }
            }
            Some(reply) => Refusal::parse(&reply).unwrap_or(Refusal::Expired),
            None => Refusal::Expired,
        };
        self.refused(refusal, to);
    }

    /// `group.cancel`: stop this device's waiting ask or invite.
    pub fn cancel(&self, request: &str) -> bool {
        let mut outgoing = guard(&self.outgoing);
        if !outgoing.as_ref().is_some_and(|o| o.request == request) {
            return false;
        }
        if let Some(cancel) = outgoing.take().and_then(|o| o.cancel) {
            let _ = cancel.send(());
        }
        drop(outgoing);
        self.changed();
        true
    }

    /// `group.invite`: invite the alone device `device` at `addresses` into this group.
    /// Returns once the digits are known; the answer is waited for in the background.
    pub async fn invite_at(
        self: &Arc<Self>,
        addresses: &[SocketAddr],
        device: &DeviceId,
        to: &str,
    ) -> Result<Value> {
        let info = lock(&self.group)
            .info()
            .cloned()
            .context("not in a group")?;
        let (endpoint, connection, answered) = self.connect_any(addresses).await?;
        ensure!(answered.device() == *device, "another device answered");
        let (mut send, mut recv) = connection.open_bi().await?;
        let invite = Action::GroupInvite {
            group: info,
            from: self.name(),
            kind: self.kind,
        };
        write(&mut send, &request(invite)).await?;
        let reply: Value = read(&mut recv).await?;
        if let Some(refusal) = Refusal::parse(&reply) {
            return Ok(self.refused(refusal, to));
        }
        let request_id = reply["request"]
            .as_str()
            .context("no request id")?
            .to_owned();
        let commitment = reply["commitment"]
            .as_str()
            .and_then(unhex32)
            .context("no commitment")?;
        let mine = Nonce::random();
        let nonce = Action::GroupNonce {
            request: request_id.clone(),
            nonce: hex(&mine.0),
        };
        write(&mut send, &request(nonce)).await?;
        let reply: Value = read(&mut recv).await?;
        if let Some(refusal) = Refusal::parse(&reply) {
            return Ok(self.refused(refusal, to));
        }
        let revealed = reply["reveal"]
            .as_str()
            .and_then(unhex32)
            .map(Nonce)
            .context("no reveal")?;
        ensure!(
            check_reveal(&commitment, &revealed),
            "the reveal does not match"
        );
        let me = lock(&self.group).identity().certificate_der().to_vec();
        let shown = digits::digits(&me, &answered.certificate, &mine.0, &revealed.0);
        let (cancel, cancelled) = oneshot::channel();
        self.set_outgoing(Outgoing {
            request: request_id.clone(),
            digits: Some(shown),
            to: to.to_owned(),
            expires_at: Instant::now() + REQUEST_TTL,
            refused: None,
            cancel: Some(cancel),
        });
        let (station, request_id_for_task, to) = (self.clone(), request_id.clone(), to.to_owned());
        tokio::spawn(async move {
            let _endpoint = endpoint;
            let answer = tokio::select! {
                answer = crate::read_bounded::<Value>(&mut recv, MAX_FRAME) => answer.ok().flatten(),
                _ = cancelled => None,
                _ = tokio::time::sleep(REQUEST_TTL + STEP) => None,
            };
            let refusal = match answer {
                Some(answer) if answer.get("accept").is_some() => {
                    match station.admit(&answer, answered, &mut send).await {
                        Ok(None) => {
                            *guard(&station.outgoing) = None;
                            station.changed();
                            close(send).await;
                            connection.close(0u32.into(), b"done");
                            return;
                        }
                        Ok(Some(refusal)) => refusal,
                        Err(error) => {
                            log::line(&format!("invite not granted: {error:#}"));
                            Refusal::Expired
                        }
                    }
                }
                Some(answer) => Refusal::parse(&answer).unwrap_or(Refusal::Expired),
                None => Refusal::Expired,
            };
            connection.close(0u32.into(), b"done");
            let current = guard(&station.outgoing)
                .as_ref()
                .is_some_and(|o| o.request == request_id_for_task);
            if current {
                station.refused(refusal, &to);
            }
        });
        Ok(json!({"ok": true, "request": request_id, "digits": shown}))
    }

    /// The invited device picked right and sent its name: sign its `add` and grant it.
    async fn admit(
        self: &Arc<Self>,
        answer: &Value,
        answered: Answered,
        send: &mut quinn::SendStream,
    ) -> Result<Option<Refusal>> {
        let name = answer["accept"]["name"]
            .as_str()
            .and_then(clean_name)
            .context("invalid name")?;
        let kind = answer["accept"]["kind"]
            .as_str()
            .and_then(DeviceKind::parse)
            .unwrap_or(DeviceKind::Computer);
        let id = answered.device();
        let reply = {
            let mut g = lock(&self.group);
            if g.is_member(&id) {
                // Another member's invite was quicker.
                grant_reply(&g)
            } else if g.state().members.len() >= MAX_MEMBERS {
                Refusal::Full.reply()
            } else {
                let card = DeviceCard {
                    certificate: answered.certificate,
                    name,
                    kind,
                };
                g.sign(Some(id.clone()), Payload::Add { device: card }, now_ms())?;
                grant_reply(&g)
            }
        };
        write(send, &reply).await?;
        if let Some(refusal) = Refusal::parse(&reply) {
            return Ok(Some(refusal));
        }
        log::line(&format!("{} joined by invite", log::account(&id)));
        self.keep_address(&id, answered.address);
        self.signed();
        Ok(None)
    }
}
