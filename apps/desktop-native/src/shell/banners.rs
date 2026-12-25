//! Key the slots by toast id so inserting a new banner does not restart
//! its neighbours' entrance. Retiring cards have no input or focus.
use crate::app::{App, Message};
use crate::input::InputMode;
use crate::state::banners::Toast;
use crate::tokens;
use crate::ui::{banner, hints, motion};
use iced::{
    Element,
    widget::{container, keyed},
};
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    time::Instant,
};

#[derive(Default)]
pub struct Slots {
    previous: Vec<Toast>,
    retiring: Vec<(usize, Toast, Instant)>,
}
impl Slots {
    pub fn animating(&self) -> bool {
        !self.retiring.is_empty()
    }
    pub fn sync(&mut self, current: Vec<&Toast>, now: Instant, playing: bool) {
        if playing {
            self.previous.clear();
            self.retiring.clear();
            return;
        }
        let absent = |t: &Toast| !current.iter().any(|item| item.id == t.id);
        self.retiring.retain(|(_, t, end)| *end > now && absent(t));
        for (index, toast) in self.previous.iter().enumerate() {
            if absent(toast) {
                self.retiring
                    .push((index, toast.clone(), now + tokens::MOTION_PEER))
            }
        }
        if self.previous.iter().ne(current.iter().copied()) {
            self.previous = current.into_iter().cloned().collect();
        }
    }
}
pub fn view(app: &App) -> Element<'_, Message> {
    let p = tokens::DARK;
    let mut slots: Vec<_> = app
        .banners
        .visible()
        .into_iter()
        .map(|t| (t, true))
        .collect();
    for (index, toast, _) in &app.banner_slots.retiring {
        slots.insert((*index).min(slots.len()), (toast, false));
    }
    let mut bell = super::bar::bell_center(app);
    if app.rtl() {
        bell = app.window_size.width - bell;
    }
    let mut stack = keyed::Column::new().spacing(tokens::SPACE_2);
    // Select and N open the list on its first question, so only the newest one says so.
    let newest = slots
        .iter()
        .find(|(t, shown)| *shown && crate::state::notices::is_question(t))
        .map(|(t, _)| t.id.clone());
    for (toast, shown) in slots {
        let hint = match app.input.mode {
            _ if newest.as_ref() != Some(&toast.id) => None,
            InputMode::Controller => Some(hints::glyph(&app.family, hints::Control::Select, false)),
            InputMode::Keyboard => Some(super::footer::key_cap("N", p)),
            InputMode::Mouse => None,
        };
        let mut hash = DefaultHasher::new();
        toast.id.hash(&mut hash);
        let body = banner::banner(
            toast,
            p,
            Message::BannerOpen(toast.id.clone()),
            |i| Message::BannerAct(toast.id.clone(), i),
            Message::BannerDismiss(toast.id.clone()),
            hint,
            app.language,
        );
        let body = crate::accessibility::mark(body, || crate::accessibility::Spec {
            key: Some(toast.id.clone()),
            hidden: !shown,
            ..if shown {
                let (role, live) = if toast.severity == crate::state::banners::Severity::Error {
                    (accesskit::Role::Alert, accesskit::Live::Assertive)
                } else {
                    (accesskit::Role::Status, accesskit::Live::Polite)
                };
                crate::accessibility::Spec::live(role, &toast.message, live)
            } else {
                crate::accessibility::Spec::new(accesskit::Role::GenericContainer, "")
            }
        });
        let answers = crate::state::asks::buttons(toast.action.as_ref(), app.language);
        let body = motion::entry((&toast.id, answers), body);
        stack = stack.push(
            hash.finish(),
            motion::animate(
                body,
                motion::Effect::Banner(bell),
                shown,
                false,
                iced::Color::TRANSPARENT,
            ),
        );
    }
    container(stack)
        .padding(iced::Padding {
            top: tokens::WINDOW_CHROME_HEIGHT + tokens::SPACE_2,
            left: tokens::SPACE_3,
            ..Default::default()
        })
        .into()
}

#[test]
fn retiring_banners_expire_and_play_clears_them() {
    use crate::state::banners::Severity;
    let mut app = App::default();
    let now = Instant::now();
    app.notify("Update", Severity::Info, None);
    let mut slots = Slots::default();
    slots.sync(app.banners.visible(), now, false);
    slots.sync(Vec::new(), now, false);
    assert!(slots.animating());
    slots.sync(Vec::new(), now + tokens::MOTION_PEER, false);
    assert!(!slots.animating());
    slots.sync(app.banners.visible(), now, false);
    slots.sync(Vec::new(), now, true);
    assert!(!slots.animating());
}
