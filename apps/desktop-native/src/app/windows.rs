//! The window that is open, and the last one on its way out: it is drawn until the dim behind
//! it has gone, though nothing of it answers any more.
use super::*;
use crate::state::recomp_changes::Question;
use crate::views::settings::recomp_changes;
use crate::views::window::{self as sheets, Sheet};
use iced::Element;
use library_view::add;

/// A window with a copy of all it shows, taken before the update that closed it: the app's own
/// state may be emptied or used again while it leaves. Two draw their own body.
#[derive(Clone)]
pub(crate) enum Shown {
    Sheet(Box<Sheet>),
    AddGame(Box<crate::state::add_game::Form>),
    Recomp(Box<Question>),
}

/// How long the window in front, or something in it, is there, and how it came.
#[derive(Clone, Copy)]
pub(crate) struct Fresh {
    pub since: Instant,
    /// Another window, step or answer was there before: the pad's focus may lie on the new one.
    pub follows: bool,
    /// The person's own press opened it: only what loses something or gives a consent waits.
    pub asked_for: bool,
}

/// A press of the person on a control, that can open a window. A toast is none: it lies over
/// anything.
pub(super) fn pressed(message: &Message) -> bool {
    use library_view::Msg as Library;
    matches!(
        message,
        Message::Pad(..)
            | Message::Navigate(..)
            | Message::Open(_)
            | Message::Chrome(_)
            | Message::Window(_)
            | Message::Step(..)
            | Message::Escape
            | Message::Library(
                Library::Context(_)
                    | Library::Edit(_)
                    | Library::StartAdd
                    | Library::Download(_)
                    | Library::Main(_)
                    | Library::More(_)
                    | Library::Empty(_)
                    | Library::Add(add::Event::Click(_))
            )
            | Message::Game(game_view::Msg::Press(_))
            | Message::Downloads(downloads_view::Msg::Press(_))
            | Message::Devices(devices_view::Msg::Press(_) | devices_view::Msg::Menu(_))
            | Message::Settings(settings_view::Msg::Press(_))
            | Message::Accounts(accounts::Msg::Press(_))
            | Message::Store(store_view::Msg::Press(_))
    )
}

/// The window in front: which one it is, and what of it acts.
pub(super) struct Front {
    name: String,
    acts: Vec<sheets::Act>,
}
impl Front {
    fn of(sheet: &Sheet) -> Self {
        Self {
            name: format!("{} {}", sheet.whose, sheet.title),
            acts: sheet.acts(),
        }
    }
    /// It is not the one of `before`, or something in it can be pressed only now.
    pub fn is_new(&self, before: Option<&Self>) -> bool {
        !self.is_same(before)
            || before.is_some_and(|before| self.acts.iter().any(|act| !before.acts.contains(act)))
    }
    pub fn is_same(&self, before: Option<&Self>) -> bool {
        before.is_some_and(|before| self.name == before.name)
    }
    /// Whether a press on `key` waits until the window can be read.
    pub fn holds(&self, key: &str, fresh: Fresh) -> bool {
        let mut acts = self.acts.iter();
        acts.any(|(act, _, grave)| act == key && (*grave || !fresh.asked_for))
    }
}

impl App {
    pub(crate) fn window_open(&self) -> bool {
        recomp_changes::question(self).is_some()
            || add::active(self)
            || sheets::current(self).is_some()
    }

    pub(super) fn open_window(&self) -> Option<Shown> {
        if let Some(question) = recomp_changes::question(self) {
            Some(Shown::Recomp(Box::new(question.clone())))
        } else if add::active(self) {
            Some(Shown::AddGame(Box::new(self.library.add.clone())))
        } else {
            sheets::current(self).map(|sheet| Shown::Sheet(Box::new(sheet.copy())))
        }
    }

    /// It asks about something that would be lost, or a host asks: no first press answers it.
    pub(super) fn warns(&self) -> bool {
        let host = matches!(self.dialogs.open, Some(dialogs::Dialog::Question(_)));
        let loses = |sheet: Sheet| sheet.answers.iter().any(|c| c.danger);
        self.discarding.is_some()
            || add::active(self) && self.library.add.resetting
            || host && dialogs_view::is_open(self)
            || sheets::current(self).is_some_and(loses)
    }

    /// What the window in front would do with one press. The question about a recomp ignores every
    /// early press itself.
    pub(super) fn front(&self) -> Option<Front> {
        if self.discarding.is_some() {
            return Some(Front::of(&sheets::discard()));
        }
        if recomp_changes::question(self).is_some() {
            return None;
        }
        if add::active(self) {
            let (name, acts) = add::acts(&self.library.add);
            return Some(Front { name, acts });
        }
        sheets::current(self).as_ref().map(Front::of)
    }

    /// The window that was open `before` an update and is not any more starts to leave.
    pub(super) fn follow_window(&mut self, before: Option<Shown>, tick: Option<Instant>) {
        let open = self.window_open();
        if !open {
            self.discarding = None;
        }
        if open || !self.route.modal.is_empty() {
            self.leaving = None;
        } else if let Some(gone) = before {
            self.leaving = Some((gone, Instant::now()));
        } else if let (Some(at), Some((_, start))) = (tick, &self.leaving)
            && at.saturating_duration_since(*start) >= tokens::MOTION_MICRO
        {
            self.leaving = None;
        }
    }

    /// The open window, or the last one on its way out.
    pub(crate) fn window_view(&self) -> Option<Element<'_, Message>> {
        if let Some(question) = recomp_changes::question(self) {
            return Some(recomp_changes::view(self, question, true));
        }
        if add::active(self) {
            return Some(add::view(self, &self.library.add, true));
        }
        if let Some(sheet) = sheets::current(self) {
            return Some(sheets::view(self, sheet, None));
        }
        Some(match &self.leaving.as_ref()?.0 {
            Shown::Sheet(sheet) => sheets::view(self, (**sheet).clone(), Some(sheet)),
            Shown::Recomp(question) => recomp_changes::view(self, question, false),
            Shown::AddGame(form) => add::view(self, form, false),
        })
    }
}
