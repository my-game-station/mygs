use super::*;
use crate::accessibility::Event;
use accesskit::Action as AtAction;

impl App {
    pub(super) fn accessibility_event(&mut self, event: Event) -> Task<Message> {
        match event {
            Event::Connect(sender) => {
                self.accessibility.connect(sender, window_focused());
                self.accessibility_bounds()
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
                let scope = format!(
                    "{:?}:{:?}:{}",
                    self.route.section, self.route.selected, self.route.modal
                );
                let special = crate::palette::accessibility_focus_key(self).or_else(|| {
                    self.typing
                        .as_ref()
                        .map(|typing| typing.osk.accessibility_key())
                });
                let snapshot = collected.snapshot(
                    self.accessibility.title,
                    &scope,
                    special.as_deref().or(self.focus.focused.as_deref()),
                    self.accessibility.focus,
                    &self.status_line(),
                    self.accessibility.scale.unwrap_or(1.),
                );
                self.accessibility.publish(snapshot)
            }
            Event::Bounds(position, scale) => {
                self.accessibility.bounds(position, scale, self.window_size);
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
                // The person points at the control itself.
                self.focus.displaced = None;
                let message = match (request.action, target.actions) {
                    (AtAction::Click, Some(actions)) => actions.click,
                    (AtAction::Increment, Some(actions)) => actions.increment,
                    (AtAction::Decrement, Some(actions)) => actions.decrement,
                    (AtAction::SetValue, Some(actions)) => {
                        let Some(accesskit::ActionData::NumericValue(value)) = request.data else {
                            return Task::none();
                        };
                        actions.numeric_message(value, target.number)
                    }
                    (AtAction::Click, None) if target.input.is_none() => {
                        let Some(key) = target.key else {
                            return Task::none();
                        };
                        self.input.mode = InputMode::Keyboard;
                        self.focus.focus(key);
                        Some(Message::Navigate(InputMode::Keyboard, "confirm"))
                    }
                    (AtAction::Focus, _) => {
                        self.accessibility.focus = Some(request.target_node);
                        self.input.mode = InputMode::Keyboard;
                        let focus = if let Some(key) = target.key {
                            crate::palette::accessibility_focus(self, &key);
                            if self
                                .typing
                                .as_mut()
                                .is_some_and(|typing| typing.osk.accessibility_focus(&key))
                            {
                                Task::none()
                            } else {
                                self.focus.focus(key);
                                self.apply(Outcome::Nothing)
                            }
                        } else {
                            self.focus.focused = None;
                            Task::none()
                        };
                        return Task::batch([
                            focus,
                            target
                                .input
                                .map_or_else(Task::none, iced::widget::operation::focus),
                            self.accessibility.schedule(),
                        ]);
                    }
                    _ => None,
                };
                message.map_or_else(Task::none, |message| self.update(message))
            }
        }
    }

    pub(super) fn accessibility_bounds(&self) -> Task<Message> {
        if !self.accessibility.active {
            return Task::none();
        }
        self.window_task(|id| {
            window::position(id).then(move |position| {
                window::scale_factor(id)
                    .map(move |scale| Message::Accessibility(Event::Bounds(position, scale)))
            })
        })
    }
}
