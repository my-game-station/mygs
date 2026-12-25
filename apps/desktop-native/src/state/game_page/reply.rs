use super::*;
use crate::i18n::{tr, tr_with};
impl GamePage {
    /// A reply to one of the page's requests; returns the calls it leads to.
    pub fn reply(&mut self, then: Then, result: Result<Value, Value>) -> Vec<Request> {
        match (then, result) {
            (Then::MoveInstallation(key), result) => {
                return self.move_destination(&key, None, result);
            }
            (Then::InputPicked(game, input), result) => {
                return self.input_picked(game, &input, result);
            }
            (Then::InputSet(game), result) => return self.input_set(game, result),
            (Then::SetupAsked(game), result) => self.setup_asked(&game, result),
            (Then::SteamPlayingAccount(key), Ok(status))
                if self
                    .last
                    .as_ref()
                    .is_some_and(|last| last.game.key() == key) =>
            {
                self.note_steam_playing_account(&status);
            }
            (Then::EpicUpdateSize(key), Ok(games)) => self.apply_epic_size(&key, &games),
            (Then::ExtensionLaunch, result) => {
                self.busy = false;
                if let Err(e) = result {
                    self.notify(sentence(&e), true)
                }
            }
            (Then::Roster(key), result) => {
                if let Ok(v) = result
                    && v["state"] == "running"
                    && v["instance"].is_string()
                {
                    self.roster.insert(key, v);
                } else {
                    self.roster.remove(&key);
                }
            }
            (Then::Shortcut, Ok(_)) => self.notify(tr("Shortcut created"), false),
            (Then::Shortcut, Err(e)) => self.notify(sentence(&e), true),
            (Then::LocalGames, Ok(v)) => {
                self.local_games = v["games"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|row| {
                        Some((row["gameId"].as_str()?.to_owned(), row["game"].clone()))
                    })
                    .collect()
            }
            (Then::LocalGames, Err(_)) => {}
            (Then::Stores, Ok(reply)) => {
                self.stores = reply["stores"].as_array().cloned().unwrap_or_default();
                self.stores_loaded = true;
            }
            (Then::Check(id), Ok(reply)) => {
                self.setup.check(&id, &reply);
                let stages: Vec<_> = reply["stages"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|s| {
                        launch::STAGES
                            .iter()
                            .copied()
                            .find(|k| *k == s.as_str().unwrap_or_default())
                    })
                    .collect();
                if !stages.is_empty() {
                    self.checks.insert(id, stages);
                }
            }
            (Then::ToolStatus(key, id), result) => return self.tool_status(key, id, result),
            (Then::InstalledTools(key, id), result) => self.installed_tools(key, id, result),
            (Then::KeepRuntime(key, id), result) => {
                self.busy = false;
                match result {
                    Ok(v) if v["ok"] != false => {
                        if self
                            .trial
                            .as_ref()
                            .is_some_and(|t| t.game == key && t.runner == id)
                        {
                            self.trial = None
                        }
                        self.notify(tr("Version saved for this game."), false)
                    }
                    Ok(e) | Err(e) => self.notify(sentence(&e), true),
                }
            }
            (Then::Launched(key), Ok(reply)) => {
                if let Some(t) = &mut self.trial
                    && t.game == key
                    && !matches!(
                        reply["phase"].as_str(),
                        Some("updating" | "preparing" | "starting")
                    )
                {
                    t.launched = true
                }
                return self.launched(&key, &reply);
            }
            (Then::Launched(key), Err(error)) => {
                if let Some(t) = &mut self.trial
                    && t.game == key
                {
                    t.launched = false
                }
                if self.launch.as_ref().is_some_and(|l| l.game != key) {
                    return vec![];
                }

                self.busy = false;
                let (title, local) = self
                    .last
                    .as_ref()
                    .map(|l| (l.game.title.clone(), l.game.host_id == "local"))
                    .unwrap_or_default();
                if let Some(last) = &self.last
                    && !last.local
                {
                    self.last_receiver_error = sentence(&error);
                }
                let failure = Failure::from_error(&error);
                if self.may_be_asked(&failure, &error["choice"]) {
                    return vec![];
                }
                if self.recover(&failure, &error["choice"]) {
                    return self.epic_update_size().into_iter().collect();
                }
                self.launch_failed(failure, &title, local);
            }
            (then @ (Then::Policy(_) | Then::Suggestion(_) | Then::InstallTool(_)), result) => {
                return self.recovered(then, result);
            }
            (Then::RuntimeSetup, result) => {
                self.busy = false;
                if let Some(launch) = &mut self.launch {
                    match result {
                        Ok(v) => {
                            self.runtime_setup = Some((launch.game.clone(), v["state"] == "ready"));
                            self.launch = None;
                        }
                        Err(e) => launch.choice = Some(launch::failure_choice(&sentence(&e))),
                    }
                }
            }
            (Then::HostStatus, Ok(status)) => {
                let playing = self.launch.as_ref().is_some_and(|l| l.stage == "playing");
                let choosing = self.launch.as_ref().is_some_and(|l| l.choice.is_some());
                self.apply_status(&status);
                if !choosing && let Some(read) = self.epic_update_size() {
                    return vec![read];
                }
                if !playing && let Some(l) = self.launch.as_ref().filter(|l| l.stage == "playing") {
                    return self.steam_playing_account(&l.game).into_iter().collect();
                }
            }
            (Then::ReceiverStatus(attempt), Ok(status)) => {
                if !self.accepts_receiver_status(attempt) {
                    return Vec::new();
                }
                self.apply_receiver(&status);
            }
            (Then::Cancelled, result) => {
                self.busy = false;
                match result {
                    Ok(_) => {
                        self.launch = None;
                        if let Some(last) = &mut self.last {
                            last.accepted = false;
                        }
                    }
                    Err(error) => self.notify(sentence(&error), true),
                }
            }
            (Then::Record(key), Ok(record)) if play_record::is_record(&record) => {
                let host = host_of(&key).to_owned();
                let view = self.records.entry(key.clone()).or_default();
                let shots = play_record::newest_shots(&record, 6)
                    .into_iter()
                    .filter(|shot| !view.shots.contains_key(&shot.id))
                    .map(|shot| {
                        request(
                            Then::Shot(key.clone(), shot.id.clone()),
                            "feature",
                            play_record::ask(
                                &host,
                                &format!("/screenshots/{}", shot.id),
                                "GET",
                                None,
                            ),
                        )
                    })
                    .collect();
                view.record = Some(record);
                view.failed = false;
                return shots;
            }
            // An older host without a record leaves the rows out.
            (Then::Record(key), _) => self.records.entry(key).or_default().failed = true,
            (Then::Shot(key, id), Ok(reply)) => {
                if let Some(url) = reply["dataUrl"].as_str() {
                    self.records
                        .entry(key)
                        .or_default()
                        .shots
                        .insert(id, url.to_owned());
                }
            }
            (Then::Changed(key), result) => {
                self.busy = false;
                match result {
                    Ok(record) if play_record::is_record(&record) => {
                        self.records.entry(key).or_default().record = Some(record);
                    }
                    Ok(_) => {}
                    Err(error) => self.notify(sentence(&error), true),
                }
            }
            (Then::Screenshot(key), result) => {
                self.busy = false;
                match result {
                    Ok(_) => {
                        let id = key.split_once(':').map_or("", |(_, id)| id);
                        return vec![request(
                            Then::Record(key.clone()),
                            "feature",
                            play_record::ask(host_of(&key), &format!("/{id}"), "GET", None),
                        )];
                    }
                    Err(error) => self.notify(sentence(&error), true),
                }
            }
            (Then::Queued(title, job), Ok(_)) => {
                let words = match job.as_str() {
                    "install" | "download" => tr("Download queued"),
                    "update" => tr("Update queued"),
                    "verify" => tr("Verify queued"),
                    "repair" => tr("Repair queued"),
                    "move" => tr("Move queued"),
                    "uninstall" => tr("Uninstall queued"),
                    _ => tr("Queued"),
                };
                self.notify(format!("{title}: {words}"), false);
            }
            (Then::Queued(..), Err(error)) => self.notify(sentence(&error), true),
            // The other replies change nothing on the page (a failed poll waits for the next).
            _ => {}
        }
        self.play_here_again()
    }

    /// `receiver.start` answered (`launch`).
    fn steam_playing_account(&self, key: &str) -> Option<Request> {
        let last = self.last.as_ref()?;
        (last.game.key() == key && last.local && last.game.source.eq_ignore_ascii_case("steam"))
            .then(|| {
                request(
                    Then::SteamPlayingAccount(key.into()),
                    "steam.status",
                    json!({}),
                )
            })
    }

    fn note_steam_playing_account(&mut self, status: &Value) {
        let playing = &status["playing_account"];
        let Some(id) = playing["steam_id"].as_str().filter(|id| {
            id.len() == 17 && id.starts_with("7656") && id.bytes().all(|c| c.is_ascii_digit())
        }) else {
            return;
        };
        if playing["verified"] != true || self.last_steam_playing_account.as_deref() == Some(id) {
            return;
        }
        self.last_steam_playing_account = Some(id.into());
        if status["authenticated"] != true || status["steam_id"] == id {
            return;
        }
        let name: String = playing["display_name"]
            .as_str()
            .unwrap_or_default()
            .chars()
            .filter(|c| !c.is_control())
            .take(80)
            .collect();
        self.notify(
            if name.is_empty() {
                tr("Playing through Steam using another account").into()
            } else {
                tr_with("Playing through Steam as {name}", &[("name", &name)])
            },
            false,
        );
    }

    fn launched(&mut self, key: &str, reply: &Value) -> Vec<Request> {
        self.busy = false;
        let Some(last) = self.last.as_mut() else {
            return Vec::new();
        };
        if last.game.key() != key {
            return vec![];
        }
        let local = last.local;
        let matches = |launch: &Option<LaunchState>| {
            launch
                .as_ref()
                .is_some_and(|l| l.game == key && l.choice.is_none())
        };
        if reply["phase"] == "updating" {
            // "Update and play": the host starts the game once the update finished.
            if matches(&self.launch)
                && let Some(launch) = &mut self.launch
            {
                launch.updating = true;
            }
            return Vec::new();
        }
        let preparing = matches!(reply["phase"].as_str(), Some("preparing" | "starting"));
        last.accepted = !preparing && !local;
        let recent: Vec<String> = std::iter::once(key.to_owned())
            .chain(last.recent.iter().filter(|k| *k != key).cloned())
            .take(20)
            .collect();
        if matches(&self.launch)
            && let Some(launch) = &mut self.launch
        {
            launch.generation = reply["generation"].as_u64();
            if !preparing {
                // Without a generation the host cannot be followed: the launch was accepted.
                // `window`: a game handed back from a device is already running here.
                let stage = if local && launch.generation.is_some() && reply["window"] != true {
                    "starting_game"
                } else {
                    "playing"
                };
                *launch = launch::advance(launch, &json!({"stage": stage}));
            }
        }
        let mut requests = vec![request(
            Then::Recent(recent.clone()),
            "settings.save",
            json!({"settings": {"recent": recent}}),
        )];
        if !preparing {
            requests.extend(self.steam_playing_account(key));
        }
        requests
    }
}

#[test]
fn a_verified_different_steam_account_posts_one_quiet_notice() {
    let mut page = GamePage::default();
    let mut status = json!({"authenticated":true,"steam_id":"76560000000000000",
        "playing_account":{"verified":false,"steam_id":"76560000000000001","display_name":"Player\n One"}});
    page.note_steam_playing_account(&status);
    assert!(page.notice.is_none());
    status["playing_account"]["verified"] = json!(true);
    page.note_steam_playing_account(&status);
    assert_eq!(
        page.notice.take(),
        Some(("Playing through Steam as Player One".into(), false))
    );
    page.note_steam_playing_account(&status);
    assert!(page.notice.is_none());
    status["playing_account"]["steam_id"] = status["steam_id"].clone();
    page.note_steam_playing_account(&status);
    assert!(page.notice.is_none());
}
