use super::collect::{Collect, Snapshot, Target};
use crate::app::Message;
use accesskit::{
    ActionHandler, ActionRequest, ActivationHandler, DeactivationHandler, NodeId, TreeUpdate,
};
use iced::{Task, futures::SinkExt};
use std::collections::HashMap;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

#[derive(Clone, Debug)]
pub enum Event<M = Message> {
    Connect(UnboundedSender<Event<M>>),
    Activate,
    Deactivate,
    Collect,
    Snapshot(Box<Collect<M>>),
    Action(ActionRequest),
    Bounds(Option<iced::Point>, f32),
}

pub trait AccessMessage: Sized + Clone + Send + 'static {
    fn accessibility(event: Event<Self>) -> Self;
}

impl AccessMessage for Message {
    fn accessibility(event: Event<Self>) -> Self {
        Self::Accessibility(event)
    }
}

pub fn events<M: AccessMessage>() -> impl iced::futures::Stream<Item = M> {
    iced::stream::channel(16, async |mut output| {
        let (sender, mut receiver) = unbounded_channel();
        if output
            .send(M::accessibility(Event::Connect(sender)))
            .await
            .is_err()
        {
            return;
        }
        while let Some(event) = receiver.recv().await {
            if output.send(M::accessibility(event)).await.is_err() {
                break;
            }
        }
    })
}

#[derive(Clone)]
struct Handler<M>(UnboundedSender<Event<M>>);

impl<M: Send + 'static> ActivationHandler for Handler<M> {
    fn request_initial_tree(&mut self) -> Option<TreeUpdate> {
        let _ = self.0.send(Event::Activate);
        None
    }
}

impl<M: Send + 'static> DeactivationHandler for Handler<M> {
    fn deactivate_accessibility(&mut self) {
        let _ = self.0.send(Event::Deactivate);
    }
}

impl<M: Send + 'static> ActionHandler for Handler<M> {
    fn do_action(&mut self, request: ActionRequest) {
        let _ = self.0.send(Event::Action(request));
    }
}

pub struct Session<M = Message> {
    adapter: Option<accesskit_unix::Adapter>,
    pub active: bool,
    queued: bool,
    collecting: bool,
    pending: Vec<ActionRequest>,
    changed_during_collection: bool,
    previous: Option<TreeUpdate>,
    pub targets: HashMap<NodeId, Target<M>>,
    pub focus: Option<NodeId>,
    pub scale: Option<f32>,
    pub title: &'static str,
}

impl<M> Default for Session<M> {
    fn default() -> Self {
        Self {
            adapter: None,
            active: false,
            queued: false,
            collecting: false,
            pending: Vec::new(),
            changed_during_collection: false,
            previous: None,
            targets: HashMap::new(),
            focus: None,
            scale: None,
            title: "",
        }
    }
}

impl<M: AccessMessage> Session<M> {
    pub fn connect(&mut self, sender: UnboundedSender<Event<M>>, focused: bool) {
        let handler = Handler(sender);
        let mut adapter = accesskit_unix::Adapter::new(handler.clone(), handler.clone(), handler);
        adapter.update_window_focus_state(focused);
        self.adapter = Some(adapter);
    }

    pub fn window_focus(&mut self, focused: bool) {
        if let Some(adapter) = &mut self.adapter {
            adapter.update_window_focus_state(focused);
        }
    }

    pub fn bounds(&mut self, position: Option<iced::Point>, scale: f32, size: iced::Size) {
        self.scale = Some(scale);
        if let Some(adapter) = &mut self.adapter {
            let at = position.unwrap_or_default();
            let rect = accesskit::Rect::new(
                f64::from(at.x * scale),
                f64::from(at.y * scale),
                f64::from((at.x + size.width) * scale),
                f64::from((at.y + size.height) * scale),
            );
            // MyGS draws its own window decorations.
            adapter.set_root_window_bounds(rect, rect);
        }
    }

    pub fn schedule(&mut self) -> Task<M> {
        self.changed_during_collection |= self.collecting;
        if self.active && !self.queued {
            self.queued = true;
            Task::done(M::accessibility(Event::Collect))
        } else {
            Task::none()
        }
    }

    pub fn ready_action(&mut self, request: ActionRequest) -> Option<ActionRequest> {
        if !self.active || request.target_tree != accesskit::TreeId::ROOT {
            return None;
        }
        if self.queued {
            // A fresh tree can retire the requested node. Resolve it after publication.
            self.pending.push(request);
            None
        } else {
            Some(request)
        }
    }

    pub fn collect(&mut self) -> Task<M> {
        if self.active {
            self.collecting = true;
            self.changed_during_collection = false;
            iced::advanced::widget::operate(Collect::default())
                .map(|tree| M::accessibility(Event::Snapshot(Box::new(tree))))
        } else {
            Task::none()
        }
    }

    pub fn activate(&mut self, active: bool) {
        self.active = active;
        self.previous = None;
        self.queued = false;
        self.collecting = false;
        self.changed_during_collection = false;
        self.pending.clear();
        self.targets.clear();
        self.focus = None;
    }

    pub fn publish(&mut self, snapshot: Snapshot<M>) -> Task<M> {
        self.queued = false;
        self.collecting = false;
        if !self.active {
            return Task::none();
        }
        self.targets = snapshot.targets;
        if let Some(adapter) = &mut self.adapter {
            let mut update = snapshot.tree.clone();
            if let Some(previous) = &self.previous {
                let old: HashMap<_, _> = previous
                    .nodes
                    .iter()
                    .map(|(id, node)| (*id, node))
                    .collect();
                update.nodes.retain(|(id, node)| old.get(id) != Some(&node));
                update.tree = None;
            }
            if !update.nodes.is_empty()
                || self
                    .previous
                    .as_ref()
                    .is_none_or(|p| p.focus != update.focus)
            {
                adapter.update_if_active(|| update);
            }
        }
        self.previous = Some(snapshot.tree);
        if std::mem::take(&mut self.changed_during_collection) {
            self.schedule()
        } else {
            Task::batch(
                self.pending
                    .drain(..)
                    .map(|request| Task::done(M::accessibility(Event::Action(request)))),
            )
        }
    }
}
