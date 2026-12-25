//! The app's command queue is installed before iced starts, including cold-start clicks.
use crate::app::Message;
use mygs_bridge::{cli::Command, desktop_notifications};
use std::sync::Mutex;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

static RECEIVER: Mutex<Option<UnboundedReceiver<Command>>> = Mutex::new(None);

pub fn install(tx: UnboundedSender<Command>, rx: UnboundedReceiver<Command>) {
    *RECEIVER.lock().unwrap() = Some(rx);
    desktop_notifications::on_click(move |id| {
        let _ = tx.send(Command::Notification(id.into()));
    });
}

fn message(command: Command) -> Option<Message> {
    match command {
        Command::Overlay => None,
        other => Some(Message::Forwarded(other)),
    }
}

pub fn forwarded() -> impl iced::futures::Stream<Item = Message> {
    let rx = RECEIVER
        .lock()
        .unwrap()
        .take()
        .expect("one app subscription");
    iced::futures::stream::unfold(rx, |mut rx| async move {
        while let Some(command) = rx.recv().await {
            if let Some(msg) = message(command) {
                return Some((msg, rx));
            }
        }
        None
    })
}

#[test]
fn forwarded_commands_map_to_messages() {
    for command in [
        Command::Raise,
        Command::Notification("id".into()),
        Command::Quit,
    ] {
        assert!(matches!(message(command.clone()), Some(Message::Forwarded(c)) if c == command));
    }
    assert!(message(Command::Overlay).is_none());
}
