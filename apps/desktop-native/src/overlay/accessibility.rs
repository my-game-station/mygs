use super::*;
use crate::accessibility::{AccessMessage, Event};
use accesskit::{Action, ActionData};

impl AccessMessage for Msg {
    fn accessibility(event: Event<Self>) -> Self {
        Self::Accessibility(event)
    }
}

impl Live {
    pub(super) fn accessibility_bounds(&self) -> Task<Msg> {
        if !self.accessibility.active {
            return Task::none();
        }
        self.window.map_or_else(Task::none, |id| {
            iced::window::position(id).then(move |position| {
                iced::window::scale_factor(id)
                    .map(move |scale| Msg::Accessibility(Event::Bounds(position, scale)))
            })
        })
    }

    pub(super) fn focus_key(&self) -> String {
        if let Some(index) = self.menu {
            format!("option:{index}")
        } else if let Some(osk) = &self.typing {
            osk.accessibility_key()
        } else if self.draft.is_some() {
            "overlay-edit".into()
        } else if self.focus == 0 {
            "resume".into()
        } else if self.reset_focus {
            format!("reset:{}", self.focus)
        } else {
            format!("row:{}", self.focus)
        }
    }

    pub(super) fn accessibility_event(&mut self, event: Event<Msg>) -> Task<Msg> {
        match event {
            Event::Connect(sender) => {
                self.accessibility.title = "MyGS Live Overlay";
                self.accessibility
                    .connect(sender, FOCUSED.load(Ordering::Relaxed));
                Task::none()
            }
            Event::Activate => {
                self.accessibility.activate(true);
                Task::batch([self.accessibility.schedule(), self.accessibility_bounds()])
            }
            Event::Deactivate => {
                self.accessibility.activate(false);
                Task::none()
            }
            Event::Collect => self.accessibility.collect(),
            Event::Snapshot(collected) => {
                let tree = collected.snapshot(
                    "MyGS Live Overlay",
                    self.screen.as_deref().unwrap_or("overlay"),
                    Some(&self.focus_key()),
                    self.accessibility.focus,
                    "",
                    self.accessibility.scale.unwrap_or(1.),
                );
                self.accessibility.publish(tree)
            }
            Event::Bounds(position, scale) => {
                self.accessibility.bounds(position, scale, self.size);
                self.accessibility.schedule()
            }
            Event::Action(request) => {
                let Some(request) = self.accessibility.ready_action(request) else {
                    return Task::none();
                };
                let Some(target) = self
                    .accessibility
                    .targets
                    .get(&request.target_node)
                    .cloned()
                else {
                    return Task::none();
                };
                if request.action == Action::Focus {
                    self.accessibility.focus = Some(request.target_node);
                    self.pointer = false;
                    let reveal = match target.key.as_deref() {
                        Some(key)
                            if self
                                .typing
                                .as_mut()
                                .is_some_and(|osk| osk.accessibility_focus(key)) =>
                        {
                            Task::none()
                        }
                        Some("resume") => {
                            self.select(0);
                            Task::none()
                        }
                        Some(key) => {
                            let (kind, index) = key.split_once(':').unwrap_or_default();
                            match (kind, index.parse()) {
                                ("option", Ok(index)) if self.menu.is_some() => {
                                    self.menu_at(index);
                                    Task::none()
                                }
                                ("row" | "reset", Ok(index))
                                    if self.menu.is_none() && self.draft.is_none() =>
                                {
                                    self.select(index);
                                    self.reset_focus = kind == "reset";
                                    self.reveal()
                                }
                                _ => Task::none(),
                            }
                        }
                        None => Task::none(),
                    };
                    return Task::batch([
                        reveal,
                        target
                            .input
                            .map_or_else(Task::none, iced::widget::operation::focus),
                        self.accessibility.schedule(),
                    ]);
                }
                let Some(actions) = target.actions else {
                    return Task::none();
                };
                let message = match (request.action, request.data) {
                    (Action::Click, _) => actions.click,
                    (Action::Increment, _) => actions.increment,
                    (Action::Decrement, _) => actions.decrement,
                    (Action::SetValue, Some(ActionData::NumericValue(value)))
                        if value.is_finite() =>
                    {
                        actions.numeric_message(value, target.number)
                    }
                    _ => None,
                };
                message.map_or_else(Task::none, |message| self.update(message))
            }
        }
    }
}
