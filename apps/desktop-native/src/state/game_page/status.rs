use super::*;
use crate::i18n::tr;
impl GamePage {
    /// The host's `status` while a launch on this host waits (`refreshHostingStatus`).
    pub(super) fn apply_status(&mut self, status: &Value) {
        let Some(last) = self.last.clone().filter(|l| l.local) else {
            return;
        };
        let id = last.game.id.as_str();
        // "Update and play": the update's progress, its failure, then the game it started.
        if let Some(launch) = self.launch.as_mut().filter(|l| {
            l.choice.is_none()
                && (l.updating
                    || (status["local_game_update"]["game"] == id
                        && status["local_game_update"]["job"] == Value::Null))
        }) {
            let update = &status["local_game_update"];
            if update["game"] == id {
                launch.updating = true;
                match update["error"].as_str().filter(|e| !e.is_empty()) {
                    Some(error) => launch.choice = Some(launch::failure_choice(error)),
                    None => launch.progress = update["progress"].as_f64(),
                }
            } else if status["local_game_id"] == id
                && let Some(generation) = status["local_game_generation"].as_u64()
            {
                launch.updating = false;
                launch.generation = Some(generation);
            }
        }
        let error = status["local_game_error"]
            .as_str()
            .filter(|e| !e.is_empty() && !self.is_earlier(status, id));
        if let Some(launch) = self.launch.clone()
            && launch.choice.is_none()
            && launch.generation.is_some()
            && status["local_game_generation"].as_u64() == launch.generation
            && error.is_none()
        {
            if status["local_game_id"] == id {
                let update = if status.get("local_game_stage").is_some() {
                    json!({
                        "stage": status["local_game_stage"],
                        "stages": status["local_game_stages"],
                        "offline": status["local_game_offline"],
                        "note": status["local_game_note"],
                    })
                } else if status["local_game_spawned"] == true {
                    json!({"phase": "accepted"})
                } else if status["local_game_preparing"] == false
                    && status["local_game_running"] == true
                {
                    json!({"phase": "starting"})
                } else {
                    json!({})
                };
                self.launch = Some(launch::advance(&launch, &update));
            } else if status["local_game_running"] == false
                && status["local_game_id"].as_str().is_none_or(str::is_empty)
            {
                // The launch ended before Playing without an error.
                self.launch = None;
            }
        }
        if let Some(error) = error
            && (last.accepted || self.launch.is_some())
        {
            let key = format!("{}:{error}", status["local_game_generation"]);
            if key != self.last_local_failure {
                self.last_local_failure = key;
                let failure =
                    Failure::from_fields(error, &status["local_game_error_code"], &Value::Null);
                let choice = &status["local_game_choice"];
                if self.may_be_asked(&failure, choice) || self.recover(&failure, choice) {
                    return;
                }
                match &mut self.launch {
                    Some(launch) if launch.choice.is_none() => {
                        launch.choice = Some(launch::failure_choice(&failure.message));
                    }
                    _ => self.notify(failure.message, true),
                }
            }
        }
    }

    /// The status still tells of the launch before this one: the host replaces its error only
    /// when it starts the game, after the store check, the downloads' pause or the update.
    fn is_earlier(&mut self, status: &Value, id: &str) -> bool {
        let Some(launch) = &mut self.launch else {
            return false;
        };
        let told = status["local_game_generation"].as_u64();
        if let Some(own) = launch.generation {
            return told.is_some_and(|told| told < own);
        }
        if self.busy || status["local_game_update"]["game"] == id {
            launch.before = told;
            return true;
        }
        told.is_some() && told == launch.before
    }

    /// `receiver.status` while a launch through the receiver waits (`applyReceiverStatus`).
    pub(super) fn apply_receiver(&mut self, v: &Value) {
        let error = v["error"].as_str().filter(|e| !e.is_empty());
        if matches!(v["phase"].as_str(), Some("stopped" | "failed")) {
            if let Some(last) = &mut self.last {
                last.accepted = false;
            }
            // A short session can end between polls, before we see Playing.
            // Leave failures on the strip for the recovery path below.
            if error.is_none() && self.launch.as_ref().is_some_and(|l| l.choice.is_none()) {
                self.launch = None;
            }
            if v["phase"] == "stopped"
                && let Some(id) = v["endReason"].as_str()
                && id != self.last_end
                && let Some((text, tone)) = end_line(id)
            {
                self.last_end = id.into();
                self.notify(text, tone != Tone::Neutral);
            }
        } else if v["phase"] == "accepted"
            && self.launching()
            && let Some(last) = &mut self.last
        {
            last.accepted = true
        }
        if let Some(launch) = &self.launch
            && launch.choice.is_none()
        {
            let update = json!({"phase": v["phase"], "stage": v["stage"], "stages": v["stages"], "note": v["note"]});
            self.launch = Some(launch::advance(launch, &update));
        }
        if let Some(error) = error
            && error != self.last_receiver_error
        {
            self.last_receiver_error = error.to_owned();
            let failure = Failure::from_fields(error, &v["errorCode"], &v["errorTakeOver"]);
            let (title, local) = self
                .last
                .as_ref()
                .map(|l| (l.game.title.clone(), l.game.host_id == "local"))
                .unwrap_or_default();
            if (self.launch.is_some() || self.last.is_some())
                && !self.may_be_asked(&failure, &v["errorChoice"])
                && !self.recover(&failure, &v["errorChoice"])
            {
                self.launch_failed(failure, &title, local)
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tone {
    Neutral,
    Warn,
    Error,
}
fn end_line(id: &str) -> Option<(&'static str, Tone)> {
    use self::Tone::*;
    Some(match id {
        "game-ended" | "game-quit" => (tr("Game ended"), Neutral),
        "closed-by-mygs" => (tr("Closed from MyGS"), Neutral),
        "game-crashed" => (tr("The game crashed"), Error),
        "game-killed" => (tr("The game was stopped outside MyGS"), Warn),
        "game-exited-with-error" => (tr("The game quit with an error"), Warn),
        "store-failed" => (tr("The store stopped the game"), Error),
        "grace-expired" => (tr("Closed after no device returned"), Warn),
        "game-not-started" => (tr("The game did not start"), Error),
        "game-exited-launcher-left" => (tr("The game closed; its launcher stayed open"), Warn),
        "host-stopping" => (tr("The host stopped"), Warn),
        "device-revoked" => (tr("This device was removed from the host"), Error),
        "stream-failed" => (tr("The stream failed"), Error),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_typed_reasons_have_end_lines() {
        assert_eq!(end_line("game-quit"), Some(("Game ended", Tone::Neutral)));
        assert_eq!(
            end_line("game-crashed"),
            Some(("The game crashed", Tone::Error))
        );
        assert_eq!(end_line("game-killed").unwrap().1, Tone::Warn);
        for unknown in ["later-reason", "toString", "", "connection-ended"] {
            assert_eq!(end_line(unknown), None)
        }
    }
    #[test]
    fn every_host_end_reason_has_a_line() {
        let wire = include_str!("../../../../../mss/transport/src/close_reason.rs");
        let mut count = 0;
        for line in wire
            .split_once("pub enum CloseReason")
            .unwrap()
            .1
            .split_once("// Detected")
            .unwrap()
            .0
            .lines()
        {
            let Some((name, id)) = line.trim().split_once(" = ") else {
                continue;
            };
            if id.trim_end_matches(',').parse::<u32>().is_err() || name == "ConnectionEnded" {
                continue;
            }
            let mut key = String::new();
            for c in name.chars() {
                if c.is_ascii_uppercase() && !key.is_empty() {
                    key.push('-')
                }
                key.push(c.to_ascii_lowercase())
            }
            assert!(end_line(&key).is_some(), "{key}");
            count += 1;
        }
        assert_eq!(count, 13);
    }
    #[test]
    fn receiver_reports_a_reason_once_and_ignores_free_text() {
        let mut p = GamePage::default();
        p.apply_receiver(&json!({"phase":"stopped","endReason":"game-quit"}));
        assert_eq!(p.notice.take(), Some(("Game ended".into(), false)));
        p.apply_receiver(&json!({"phase":"stopped","endReason":"game-quit"}));
        assert!(p.notice.is_none());
    }
}
