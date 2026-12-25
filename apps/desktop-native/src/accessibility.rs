//! Linux accessibility for the native iced window.
mod button;
pub(crate) mod collect;
mod session;
#[cfg(test)]
pub(crate) mod tests;
mod widget;

use accesskit::{Live, Role};
pub use button::button;
pub use session::{AccessMessage, Event, Session, events};
use std::cell::Cell;
pub use widget::{control, mark};

thread_local! { static ENABLED: Cell<bool> = const { Cell::new(false) }; }

pub fn enable_view(enabled: bool) {
    ENABLED.set(enabled);
}

pub fn enabled() -> bool {
    ENABLED.get()
}

#[derive(Clone, Debug)]
pub struct Spec {
    pub role: Role,
    pub key: Option<String>,
    pub label: String,
    pub interactive: bool,
    pub disabled: bool,
    pub selected: Option<bool>,
    pub checked: Option<bool>,
    pub expanded: Option<bool>,
    pub value: Option<String>,
    pub range: Option<(f64, f64, f64, f64)>,
    pub live: Option<Live>,
    pub level: Option<usize>,
    pub hidden: bool,
    pub focus_scope: bool,
    pub role_override: Option<Role>,
}

impl Spec {
    pub fn new(role: Role, label: impl Into<String>) -> Self {
        Self {
            role,
            label: label.into(),
            key: None,
            interactive: false,
            disabled: false,
            selected: None,
            checked: None,
            expanded: None,
            value: None,
            range: None,
            live: None,
            level: None,
            hidden: false,
            focus_scope: false,
            role_override: None,
        }
    }

    pub fn button(label: impl Into<String>, enabled: bool) -> Self {
        Self {
            interactive: true,
            disabled: !enabled,
            ..Self::new(Role::Button, label)
        }
    }

    pub fn heading(level: usize) -> Self {
        Self {
            level: Some(level),
            ..Self::new(Role::Heading, "")
        }
    }

    pub fn live(role: Role, label: impl Into<String>, live: Live) -> Self {
        Self {
            live: Some(live),
            ..Self::new(role, label)
        }
    }
}

#[derive(Clone, Debug)]
pub struct Actions<M> {
    pub click: Option<M>,
    pub increment: Option<M>,
    pub decrement: Option<M>,
    pub set_number: Option<NumericAction<M>>,
}

impl<M> Actions<M> {
    pub fn numeric_message(self, value: f64, previous: Option<f64>) -> Option<M> {
        if !value.is_finite() {
            return None;
        }
        if let Some(set) = self.set_number {
            return Some((set.0)(value));
        }
        match value.partial_cmp(&previous?)? {
            std::cmp::Ordering::Less => self.decrement,
            std::cmp::Ordering::Greater => self.increment,
            std::cmp::Ordering::Equal => None,
        }
    }

    pub fn click(click: Option<M>) -> Self {
        Self {
            click,
            increment: None,
            decrement: None,
            set_number: None,
        }
    }
}

struct End;

pub fn press<M: Clone>(
    spec: impl FnOnce() -> Spec,
    message: &Option<M>,
) -> Option<(Spec, Actions<M>)> {
    enabled().then(|| (spec(), Actions::click(message.clone())))
}

#[derive(Clone)]
pub struct NumericAction<M>(pub std::sync::Arc<dyn Fn(f64) -> M + Send + Sync>);

impl<M> std::fmt::Debug for NumericAction<M> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("NumericAction")
    }
}

pub fn status<'a, M: 'a>(
    content: impl Into<iced::Element<'a, M>>,
    words: impl FnOnce() -> String,
) -> iced::Element<'a, M> {
    mark(content.into(), || {
        Spec::live(Role::Status, words(), Live::Polite)
    })
}

pub fn alert<'a, M: 'a>(
    content: impl Into<iced::Element<'a, M>>,
    words: impl FnOnce() -> String,
) -> iced::Element<'a, M> {
    mark(content.into(), || {
        Spec::live(Role::Alert, words(), Live::Assertive)
    })
}

pub fn entry<'a, M: 'a>(
    content: impl Into<iced::Element<'a, M>>,
    name: &str,
    role: Role,
    value: Option<&str>,
    editable: bool,
) -> iced::Element<'a, M> {
    mark(content.into(), || Spec {
        interactive: true,
        disabled: !editable,
        value: value
            .filter(|_| role != Role::PasswordInput)
            .map(str::to_owned),
        ..Spec::new(role, name)
    })
}

pub fn keyed<'a, M: 'a>(
    key: impl FnOnce() -> String,
    content: iced::Element<'a, M>,
) -> iced::Element<'a, M> {
    mark(content, || Spec {
        key: Some(key()),
        ..Spec::new(Role::GenericContainer, "")
    })
}

pub fn popup<'a, M: 'a>(
    content: iced::Element<'a, M>,
    role: Role,
    name: &str,
) -> iced::Element<'a, M> {
    mark(content, || Spec {
        focus_scope: true,
        ..Spec::new(role, name)
    })
}

pub fn progress<'a, M: 'a>(
    content: impl Into<iced::Element<'a, M>>,
    key: &str,
    label: impl FnOnce() -> String,
    fraction: Option<f64>,
) -> iced::Element<'a, M> {
    mark(content.into(), || {
        let percent = fraction
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(0., 1.) * 100.);
        let mut label = label();
        if let Some(percent) = percent {
            label.push_str(&format!(", {percent:.0}%"));
        }
        Spec {
            key: Some(key.to_owned()),
            range: percent.map(|value| (value, 0., 100., 1.)),
            ..Spec::live(Role::ProgressIndicator, label, Live::Polite)
        }
    })
}
