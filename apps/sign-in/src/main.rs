//! One web sign-in attempt. GTK objects stay on Tao's thread.
mod browser;

use anyhow::Result;
use mygs_bridge::sign_in_helper::Failure;
use mygs_bridge::{
    bridge, sign_in_helper as protocol,
    web_sign_in::{Page, Session, View, Window},
};
use mygs_library::log;
use std::{path::PathBuf, pin::Pin, sync::Arc};
use tao::{
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy},
    window::WindowId,
};
use tokio::sync::mpsc;

#[derive(Clone)]
enum Command {
    Open {
        session: Arc<Session>,
        page: Arc<Page>,
        profile: PathBuf,
        title: String,
        reply: mpsc::Sender<Result<(), Failure>>,
    },
    Close(WindowId),
    CloseAll,
    Exit(i32),
}

struct Proxy {
    events: EventLoopProxy<Command>,
    profile: PathBuf,
}

impl View for Proxy {
    fn open(
        &self,
        session: Arc<Session>,
        page: Arc<Page>,
        title: String,
    ) -> Pin<Box<dyn Future<Output = Result<()>> + Send + '_>> {
        Box::pin(async move {
            let (reply, mut result) = mpsc::channel(1);
            let event = Command::Open {
                session,
                page,
                profile: self.profile.clone(),
                title,
                reply,
            };
            self.events.send_event(event).map_err(|_| Failure::Window)?;
            result.recv().await.ok_or(Failure::Window)??;
            Ok(())
        })
    }
    fn close(&self) {
        let _ = self.events.send_event(Command::CloseAll);
    }
}

fn main() {
    mygs_bridge::webview_gpu::apply();
    bridge::initialize_log();
    log::install_panic_hook("mygs-sign-in");
    let Some((store, method)) = protocol::arguments(&std::env::args().collect::<Vec<_>>()) else {
        protocol::open_failed();
        std::process::exit(2);
    };
    // Tao assumes GTK can open a display and panics otherwise.
    if gtk::init().is_err() {
        log::line("sign-in", protocol::NO_DISPLAY);
        protocol::report_no_display();
        std::process::exit(1);
    }
    let mut input = std::io::BufReader::new(std::io::stdin());
    let Some(name) = protocol::read_title(&mut input) else {
        return;
    };
    let cancel = protocol::cancellation(input);
    let events = EventLoopBuilder::<Command>::with_user_event().build();
    let proxy = events.create_proxy();
    bridge::set_web_sign_in(Box::new(Window::new(move |_, profile| {
        Arc::new(Proxy {
            events: proxy.clone(),
            profile,
        })
    })));
    let exit = events.create_proxy();
    let Ok(runtime) = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
    else {
        protocol::open_failed();
        std::process::exit(1);
    };
    runtime.spawn(async move {
        let status = protocol::follow(store, name, method, cancel).await;
        let _ = exit.send_event(Command::Exit(status));
    });
    let proxy = events.create_proxy();
    let mut browser = None;
    events.run(move |event, target, flow| {
        *flow = ControlFlow::Wait;
        match event {
            Event::UserEvent(Command::Open {
                session,
                page,
                profile,
                title,
                reply,
            }) => {
                let opened = browser::Browser::open(
                    target.clone(),
                    proxy.clone(),
                    session,
                    page,
                    profile,
                    title,
                )
                .map(|group| browser = Some(group))
                .map_err(|error| Failure::from_error(&error));
                let _ = reply.try_send(opened);
            }
            Event::WindowEvent {
                window_id: id,
                event: WindowEvent::CloseRequested { .. } | WindowEvent::Destroyed,
                ..
            }
            | Event::UserEvent(Command::Close(id)) => {
                if let Some(browser) = &browser {
                    browser.close(id);
                }
            }
            Event::UserEvent(Command::CloseAll) => browser = None,
            Event::UserEvent(Command::Exit(status)) => {
                browser = None;
                *flow = ControlFlow::ExitWithCode(status);
            }
            _ => {}
        }
    })
}
