//! Lifelong iced subscriptions.
use crate::app::Message;
use iced::futures::{Stream, channel::mpsc::Sender};
use mygs_bridge::bridge;

pub fn loan() -> impl Stream<Item = Message> {
    iced::stream::channel(1, async |_: Sender<Message>| {
        bridge::controller_join::watch().await;
    })
}

pub fn activity() -> impl Stream<Item = Message> {
    iced::stream::channel(1, async |_: Sender<Message>| {
        bridge::activity_watch().await;
    })
}

/// The group's now-playing snapshots, pushed by the host (`play.watch`).
pub fn now_playing() -> impl Stream<Item = Message> {
    iced::futures::StreamExt::map(bridge::play::watch(), |snapshot| {
        Message::Library(crate::views::library::Msg::NowPlaying(snapshot))
    })
}

#[tokio::test(start_paused = true)]
async fn launcher_subscribes_to_loan_and_activity() {
    use iced::{
        Subscription,
        advanced::subscription::{Hasher, into_recipes},
    };
    use std::hash::Hasher as _;
    let ids = |subscription: Subscription<Message>| {
        into_recipes(subscription)
            .into_iter()
            .map(|recipe| {
                let mut state = Hasher::default();
                recipe.hash(&mut state);
                state.finish()
            })
            .collect::<std::collections::HashSet<_>>()
    };
    let actual = ids(crate::app::App::default().subscription());
    let required = ids(Subscription::batch([
        Subscription::run(loan),
        Subscription::run(activity),
        Subscription::run(now_playing),
    ]));
    assert_eq!(required.len(), 3);
    assert!(required.is_subset(&actual));
}
