//! Preserve iced drawing and input while exposing the exact press message.
use iced::widget::{Button, button as iced_button};
use iced::{Element, Length, Padding, Theme};

use super::{Actions, Spec, control, enabled};

pub fn button<'a, M: Clone + 'static>(
    content: impl Into<Element<'a, M>>,
) -> AccessibleButton<'a, M> {
    AccessibleButton {
        inner: iced_button(content),
        semantic: enabled().then(|| (Spec::button("", false), Actions::click(None))),
    }
}

pub struct AccessibleButton<'a, M> {
    inner: Button<'a, M>,
    semantic: Option<(Spec, Actions<M>)>,
}

impl<'a, M: Clone + 'static> AccessibleButton<'a, M> {
    pub fn name(mut self, name: impl FnOnce() -> String) -> Self {
        if let Some((spec, _)) = &mut self.semantic {
            spec.label = name();
        }
        self
    }

    pub fn state(mut self, configure: impl FnOnce(&mut Spec)) -> Self {
        if let Some((spec, _)) = &mut self.semantic {
            configure(spec);
        }
        self
    }

    pub fn adjust(mut self, messages: impl FnOnce() -> (M, M)) -> Self {
        if let Some((_, actions)) = &mut self.semantic {
            let (decrement, increment) = messages();
            actions.decrement = Some(decrement);
            actions.increment = Some(increment);
        }
        self
    }

    pub fn padding(mut self, padding: impl Into<Padding>) -> Self {
        self.inner = self.inner.padding(padding);
        self
    }

    pub fn width(mut self, width: impl Into<Length>) -> Self {
        self.inner = self.inner.width(width);
        self
    }

    pub fn height(mut self, height: impl Into<Length>) -> Self {
        self.inner = self.inner.height(height);
        self
    }

    pub fn style(
        mut self,
        style: impl Fn(&Theme, iced_button::Status) -> iced_button::Style + 'a,
    ) -> Self {
        self.inner = self.inner.style(style);
        self
    }

    pub fn on_press(self, message: M) -> Self {
        self.on_press_maybe(Some(message))
    }

    pub fn on_press_maybe(mut self, message: Option<M>) -> Self {
        if let Some((spec, actions)) = &mut self.semantic {
            spec.disabled = message.is_none();
            actions.click = message.clone();
        }
        self.inner = self.inner.on_press_maybe(message);
        self
    }
}

impl<'a, M: Clone + 'static> From<AccessibleButton<'a, M>> for Element<'a, M> {
    fn from(button: AccessibleButton<'a, M>) -> Self {
        control(button.inner.into(), button.semantic)
    }
}
