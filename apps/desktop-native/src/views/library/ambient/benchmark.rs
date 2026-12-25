//! Replace only host I/O and iced's window action. Run the actual focus,
//! preparation, renderer allocation and reveal path on the offscreen target.
use super::*;
use iced::advanced::Renderer;
use std::sync::{Arc, mpsc};

#[derive(Debug)]
pub(super) struct Fixture {
    urls: Arc<[String]>,
    tx: mpsc::Sender<Event>,
    rx: mpsc::Receiver<Event>,
    pub deadline: Option<(Instant, u64)>,
    pub upload: Option<(Key, image::Handle)>,
}

impl Fixture {
    pub fn load(&self, key: Key) {
        let id = key.game.rsplit(':').next().unwrap();
        let index = usize::from_str_radix(id, 16).unwrap() % self.urls.len();
        let urls = self.urls.clone();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let handle = backdrop(&urls[index], key.aspect).expect("fixture backdrop");
            let _ = tx.send(Event::Prepared(key, Reply::Ready(handle)));
        });
    }
}

pub fn attach(app: &mut App, urls: Arc<[String]>) {
    let (tx, rx) = mpsc::channel();
    app.covers.ambient = Ambient {
        fixture: Some(Fixture {
            urls,
            tx,
            rx,
            deadline: None,
            upload: None,
        }),
        ..Ambient::default()
    };
    drop(sync(app));
}

pub fn frame(app: &mut App, renderer: &mut iced::Renderer, now: Instant) {
    let fixture = app.covers.ambient.fixture.as_mut().unwrap();
    let rest = fixture.deadline.filter(|(at, _)| now >= *at);
    if rest.is_some() {
        fixture.deadline = None;
    }
    let events: Vec<_> = fixture.rx.try_iter().collect();
    for event in events {
        drop(app.update(message(event)));
    }
    if let Some((_, epoch)) = rest {
        drop(app.update(message(Event::Rest(epoch))));
    }
    let fixture = app.covers.ambient.fixture.as_mut().unwrap();
    if let Some((key, handle)) = fixture.upload.take() {
        let tx = fixture.tx.clone();
        renderer.allocate_image(&handle, move |result| {
            let _ = tx.send(Event::Ready(key, result.map_or(Reply::Retry, Reply::Ready)));
        });
    }
    drop(update(app, Event::Frame(now)));
}

pub fn visible(app: &App) -> Option<iced::advanced::image::Id> {
    Some(app.covers.ambient.front.as_ref()?.handle().id())
}
