//! A joined screen may end while its controllers are still waiting for admission.
//! Only leave controllers actually admitted on behalf of this screen.
use super::*;
use crate::state::game_page::Then;
use crate::views::game;
#[derive(Debug, Default)]
pub(in super::super) struct Screen {
    generation: u64,
    host: Option<String>,
    joined: bool,
    admitted: bool,
    running: bool,
    leaving: bool,
}
#[derive(Clone, Debug)]
pub enum Reply {
    Status(u64, Value),
    Roster(u64, String, Value),
    Admitted(u64, bool),
    Disconnected(u64, bool),
    Done,
}
fn message(reply: Reply) -> Message {
    msg(Event::Screen(reply))
}
fn leave() -> Task<Message> {
    Task::perform(bridge::call("controllers.leave", json!({})), |_| {
        message(Reply::Done)
    })
}
impl Screen {
    pub(in super::super) fn running(&self) -> bool {
        self.running
    }
    fn end(&mut self) -> Task<Message> {
        let owns = self.admitted;
        *self = Self {
            generation: self.generation + 1,
            ..Default::default()
        };
        if owns { leave() } else { Task::none() }
    }
    fn status(&mut self, r: &Value) -> Task<Message> {
        if r["phase"] == "stopped" || r["phase"] == "failed" {
            return self.end();
        }
        self.running = r["running"] == true;
        if self.joined || r["role"] != "joined" || !self.running {
            return Task::none();
        }
        let Some(host) = self.host.clone() else {
            return Task::none();
        };
        self.joined = true;
        let id = self.generation;
        Task::perform(bridge::call("feature", feature(&host, ROSTER)), move |r| {
            message(Reply::Roster(id, host.clone(), r.unwrap_or_default()))
        })
    }
    pub(in super::super) fn disconnect(&mut self) -> Task<Message> {
        if !self.running || self.leaving {
            return Task::none();
        }
        self.leaving = true;
        let id = self.generation;
        Task::perform(bridge::call("receiver.disconnect", json!({})), move |r| {
            message(Reply::Disconnected(id, r.is_ok()))
        })
    }
    pub(super) fn update(&mut self, r: Reply) -> Task<Message> {
        match r {
            Reply::Status(id, r) if id == self.generation => self.status(&r),
            Reply::Disconnected(id, ok) if id == self.generation => {
                self.leaving = false;
                if ok { self.end() } else { Task::none() }
            }
            Reply::Roster(id, host, r)
                if id == self.generation
                    && r["state"] == "running"
                    && r["instance"].is_string() =>
            {
                let payload = json!({"hostId":host,"instance":r["instance"]});
                Task::perform(
                    async move {
                        let Ok(result) = bridge::call("controllers.join", payload).await else {
                            return false;
                        };
                        if result["ok"] == false {
                            return false;
                        }
                        for _ in 0..100 {
                            let status = bridge::call("controllers.status", json!({}))
                                .await
                                .unwrap_or_default();
                            if status["state"] != "joining" {
                                return status["state"] == "joined" && status["host"] == host;
                            }
                            tokio::time::sleep(Duration::from_millis(250)).await;
                        }
                        false
                    },
                    move |admit| message(Reply::Admitted(id, admit)),
                )
            }
            Reply::Admitted(id, true) if id != self.generation => leave(),
            Reply::Admitted(_, true) => {
                self.admitted = true;
                Task::none()
            }
            _ => Task::none(),
        }
    }
}
pub(crate) fn receiver(app: &mut App, message: &Message) -> Task<Message> {
    let screen = &mut app.devices.controllers.screen;
    match message {
        Message::Game(game::Msg::Reply(Then::Launched(key), Ok(_))) => {
            let Some((host, _)) = key.split_once(':').filter(|(h, _)| *h != "local") else {
                return Task::none();
            };
            let end = screen.end();
            screen.host = Some(host.into());
            screen.running = true;
            Task::batch([end, poll(screen)])
        }
        Message::Game(game::Msg::Reply(Then::ReceiverStatus(attempt), Ok(r)))
            if app.game.accepts_receiver_status(*attempt) =>
        {
            screen.status(r)
        }
        Message::Game(game::Msg::Reply(Then::Cancelled, Ok(_))) if screen.running => screen.end(),
        _ => Task::none(),
    }
}
pub(super) fn poll(screen: &Screen) -> Task<Message> {
    let id = screen.generation;
    Task::perform(bridge::call("receiver.status", json!({})), move |r| {
        message(Reply::Status(id, r.unwrap_or_default()))
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    fn started() -> Screen {
        let mut s = Screen {
            host: Some("host-a".into()),
            ..Default::default()
        };
        assert_eq!(
            s.status(&json!({"running":true,"role":"joined"})).units(),
            1
        );
        assert!(s.joined);
        s
    }
    #[test]
    fn late_admission_leaves_once() {
        let mut s = started();
        assert_eq!(s.end().units(), 0);
        assert_eq!(s.update(Reply::Admitted(0, true)).units(), 1);
        assert_eq!(s.end().units(), 0);
    }
    #[test]
    fn disconnect_leaves_admitted_controllers() {
        let mut s = started();
        let _ = s.update(Reply::Admitted(0, true));
        assert_eq!(s.disconnect().units(), 1);
        assert_eq!(s.update(Reply::Disconnected(0, true)).units(), 1);
        assert!(!s.running());
    }
    #[test]
    fn refused_admission_owns_nothing() {
        let mut s = started();
        let _ = s.update(Reply::Admitted(0, false));
        assert_eq!(s.end().units(), 0);
    }
}
