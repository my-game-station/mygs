use super::*;

#[derive(Debug, PartialEq)]
enum Raise {
    MapRaised,
    Activate,
    Focus,
    Attention,
}

// winit 0.30.13 reports Some(_NET_WM_STATE_HIDDEN) on X11 and None on Wayland.
fn raise_commands(minimized: Option<bool>) -> &'static [Raise] {
    match minimized {
        Some(true) => &[Raise::MapRaised, Raise::Activate],
        Some(false) => &[Raise::Focus],
        None => &[Raise::Attention],
    }
}

impl App {
    /// Restore and request focus where the window system allows it.
    pub(super) fn show_window(&self) -> Task<Message> {
        self.window_task(|id| {
            window::is_minimized(id).then(move |minimized| {
                raise_commands(minimized)
                    .iter()
                    .fold(Task::none(), |task, command| {
                        task.chain(match command {
                            // The run task waits for the event-thread callback to flush the map.
                            Raise::MapRaised => window::run(id, x11::map_raised).discard(),
                            // On X11 this sends _NET_ACTIVE_WINDOW even while the WM
                            // still reports IconicState, when gain_focus can be skipped.
                            Raise::Activate => window::minimize(id, false),
                            Raise::Focus => window::gain_focus(id),
                            Raise::Attention => window::request_user_attention(
                                id,
                                Some(window::UserAttention::Informational),
                            ),
                        })
                    })
            })
        })
    }

    pub(crate) fn window_task(
        &self,
        task: impl FnOnce(window::Id) -> Task<Message>,
    ) -> Task<Message> {
        self.window.map(task).unwrap_or_else(Task::none)
    }

    pub(crate) fn chrome(&mut self, action: Chrome) -> Task<Message> {
        match action {
            Chrome::Notifications => self.navigate(InputMode::Mouse, "notifications"),
            Chrome::Refresh => {
                self.refreshing = true;
                // `refreshLibrary`: the hosts' lists, and each connected store's library.
                Task::batch([library_view::read_boot(self), accounts::refresh(self)])
            }
            Chrome::Drag => self.window_task(window::drag),
            Chrome::Resize(direction) => self.window_task(|id| window::drag_resize(id, direction)),
            Chrome::Minimize => self.window_task(|id| window::minimize(id, true)),
            Chrome::ToggleMaximize if self.window_state.fullscreen => {
                self.window_state.fullscreen = false;
                self.window_task(|id| window::set_mode(id, window::Mode::Windowed))
            }
            Chrome::ToggleMaximize => self.window_task(|id| {
                window::toggle_maximize::<Message>(id)
                    .chain(window::is_maximized(id).map(Message::Maximized))
            }),
            Chrome::Fullscreen => {
                self.window_state.fullscreen = !self.window_state.fullscreen;
                let mode = if self.window_state.fullscreen {
                    window::Mode::Fullscreen
                } else {
                    window::Mode::Windowed
                };
                self.window_task(|id| window::set_mode(id, mode))
            }
            Chrome::Close => Task::done(Message::CloseRequested),
            Chrome::Exit => self.quit(true, true),
        }
    }

    pub(super) fn close_requested(&mut self, visible: bool) -> Task<Message> {
        // Both paths leave the same way. Only a registered tray offers Open.
        if !visible {
            mygs_library::log::line("native", "closing without a registered tray");
        }
        self.quit(false, true)
    }

    pub(super) fn forwarded(&mut self, command: Command) -> Task<Message> {
        match command {
            Command::Raise => {
                // A restart that did not come about shows the app again (`finish.sh`).
                self.update.stayed(None);
                self.show_window()
            }
            Command::Notification(id) => {
                self.notices.request_generation += 1;
                self.notification = Some(id);
                self.show_window()
            }
            Command::Quit => self.quit(false, true),
            Command::Overlay => Task::none(),
            Command::Play(link) => {
                self.play_link = crate::state::play_link::Pending::new(&link, self.now());
                Task::batch([self.show_window(), game_view::follow_link(self)])
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn forwarded_raise_restores_then_focuses_without_leaving_fullscreen() {
        let id = window::Id::unique();
        let mut app = App {
            window: Some(id),
            ..App::default()
        };
        app.window_state.fullscreen = true;
        let task = app.forwarded(Command::Raise);
        assert_eq!(task.units(), 1);
        assert_eq!(
            raise_commands(Some(true)),
            &[Raise::MapRaised, Raise::Activate]
        );
        assert!(app.window_state.fullscreen);
    }

    #[test]
    fn restored_window_only_needs_focus() {
        assert_eq!(raise_commands(Some(false)), &[Raise::Focus]);
    }

    #[test]
    fn wayland_raise_only_requests_attention() {
        assert_eq!(raise_commands(None), &[Raise::Attention]);
    }

    #[test]
    fn close_with_or_without_a_registered_tray_checks_app_exit_only() {
        for visible in [true, false] {
            let mut app = App::default();
            let _ = app.close_requested(visible);
            assert!(app.quitting && !app.exit_mygs);
        }
    }

    #[tokio::test]
    async fn notification_waits_for_bootstrap_and_forwarded_quit_only_closes_the_app() {
        let mut app = App::default();
        let _ = app.update(Message::Forwarded(Command::Notification("n".into())));
        assert!(!notifications_view::open(&app));
        let _ = app.update(Message::Bootstrapped(Ok(json!({}))));
        assert!(notifications_view::open(&app));
        let _ = app.update(Message::Forwarded(Command::Quit));
        assert!(app.quitting && !app.exit_mygs);
    }

    #[tokio::test]
    async fn a_play_link_opens_its_game_once_the_library_lists_it() {
        let id = "b".repeat(64);
        let link = format!("mygs://play?host=den&source=steam&game={id}");
        let mut app = App::default();
        let _ = app.update(Message::Forwarded(Command::Play(link)));
        assert!(app.play_link.is_some(), "waits for the library");
        *app.library.games = vec![crate::state::titles::tests::game(
            &id,
            "den",
            json!({"installed": true}),
        )];
        let _ = app.update(Message::Forwarded(Command::Raise));
        assert!(app.play_link.is_none());
        assert_eq!(app.route.selected, Some(format!("den:{id}")));
    }
}
