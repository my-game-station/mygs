use super::{Actions, End, Spec};
use crate::app::Message;
use accesskit::{Action, Node, NodeId, Role, TreeId, TreeInfo, TreeUpdate};
use iced::advanced::widget::{Id, Operation, operation};
use iced::{Rectangle, Vector};
use std::{
    any::Any,
    collections::HashMap,
    hash::{Hash, Hasher},
};

#[derive(Clone, Debug)]
pub struct Target<M = Message> {
    pub key: Option<String>,
    pub input: Option<Id>,
    pub number: Option<f64>,
    pub actions: Option<Actions<M>>,
}

#[derive(Clone, Debug)]
struct Entry<M> {
    spec: Spec,
    parent: Option<usize>,
    bounds: Rectangle,
    input: Option<Id>,
    focused: bool,
    named: bool,
    actions: Option<Actions<M>>,
}

#[derive(Clone, Debug)]
pub struct Collect<M = Message> {
    stack: Vec<usize>,
    entries: Vec<Entry<M>>,
    translation: Vector,
    scroll: Option<Vector>,
    hidden: usize,
}

impl<M> Default for Collect<M> {
    fn default() -> Self {
        Self {
            stack: Vec::new(),
            entries: Vec::new(),
            translation: Vector::ZERO,
            scroll: None,
            hidden: 0,
        }
    }
}

impl<M> Collect<M> {
    fn add(&mut self, spec: Spec, bounds: Rectangle) -> usize {
        let index = self.entries.len();
        self.entries.push(Entry {
            named: !spec.label.is_empty(),
            spec,
            parent: self.stack.last().copied(),
            bounds: bounds - self.translation,
            input: None,
            focused: false,
            actions: None,
        });
        index
    }
}

impl<M: Clone + Send + 'static> Operation<Collect<M>> for Collect<M> {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation<Collect<M>>)) {
        if self.hidden > 0 {
            return;
        }
        let previous = self.translation;
        self.translation = previous + self.scroll.take().unwrap_or_default();
        operate(self);
        self.translation = previous;
    }

    fn scrollable(
        &mut self,
        _: Option<&Id>,
        _: Rectangle,
        _: Rectangle,
        translation: Vector,
        _: &mut dyn operation::Scrollable,
    ) {
        if self.hidden == 0 {
            self.scroll = Some(translation);
        }
    }

    fn custom(&mut self, _: Option<&Id>, bounds: Rectangle, metadata: &mut dyn Any) {
        if let Some(spec) = metadata.downcast_ref::<Spec>() {
            if self.hidden > 0 || spec.hidden {
                self.hidden += 1;
            } else {
                let index = self.add(spec.clone(), bounds);
                self.stack.push(index);
            }
        } else if metadata.is::<End>() {
            if self.hidden > 0 {
                self.hidden -= 1;
            } else {
                self.stack.pop();
            }
        } else if self.hidden == 0
            && let Some(actions) = metadata.downcast_ref::<Actions<M>>()
            && let Some(&index) = self.stack.last()
        {
            self.entries[index].actions = Some(actions.clone());
        }
    }

    fn text(&mut self, _: Option<&Id>, bounds: Rectangle, words: &str) {
        if self.hidden > 0 || words.trim().is_empty() {
            return;
        }
        if let Some(index) = self.stack.iter().rev().copied().find(|&i| {
            let spec = &self.entries[i].spec;
            spec.interactive || spec.key.is_some() || spec.role == Role::Heading
        }) {
            if self.entries[index].spec.label.is_empty() {
                self.entries[index].spec.label = words.to_owned();
            }
        } else {
            self.add(Spec::new(Role::Label, words), bounds);
        }
    }

    fn focusable(
        &mut self,
        id: Option<&Id>,
        bounds: Rectangle,
        state: &mut dyn operation::Focusable,
    ) {
        if self.hidden > 0 {
            return;
        }
        if let Some(&i) = self.stack.last()
            && matches!(
                self.entries[i].spec.role,
                Role::TextInput
                    | Role::SearchInput
                    | Role::PasswordInput
                    | Role::NumberInput
                    | Role::MultilineTextInput
            )
        {
            self.entries[i].input = id.cloned();
            self.entries[i].focused = state.is_focused();
        } else if let Some(&i) = self
            .stack
            .iter()
            .rev()
            .find(|&&i| self.entries[i].spec.key.is_some())
        {
            let mut spec = Spec::new(Role::TextInput, &self.entries[i].spec.label);
            spec.interactive = true;
            let i = self.add(spec, bounds);
            self.entries[i].input = id.cloned();
            self.entries[i].focused = state.is_focused();
        }
    }

    fn finish(&self) -> operation::Outcome<Collect<M>> {
        operation::Outcome::Some(self.clone())
    }
}

pub const ROOT: NodeId = NodeId(0);
pub const STATUS: NodeId = NodeId(1);

pub struct Snapshot<M = Message> {
    pub tree: TreeUpdate,
    pub targets: HashMap<NodeId, Target<M>>,
}

impl<M> Collect<M> {
    pub fn snapshot(
        &self,
        title: &str,
        scope: &str,
        focus_key: Option<&str>,
        assistive_focus: Option<NodeId>,
        status: &str,
        scale: f32,
    ) -> Snapshot<M>
    where
        M: Clone,
    {
        let mut root = Node::new(Role::Window);
        root.set_label(title);
        let modal = self
            .entries
            .iter()
            .rposition(|e| e.spec.role == Role::Dialog || e.spec.focus_scope);
        let mut nodes = vec![
            (ROOT, root),
            (
                STATUS,
                live_node(Role::Status, status, accesskit::Live::Polite),
            ),
        ];
        let mut targets = HashMap::new();
        let mut indices: Vec<Option<usize>> = vec![None; self.entries.len()];
        let mut groups = HashMap::new();
        let mut focus = ROOT;
        let mut actual = None;
        let mut occurrences = HashMap::new();
        for (i, entry) in self.entries.iter().enumerate() {
            let spec = &entry.spec;
            let outside = modal.is_some_and(|m| groups.get(&entry.parent) != Some(&m) && m != i);
            if !outside && let Some(m) = modal {
                groups.insert(Some(i), m);
            }
            if outside && spec.live.is_none() {
                continue;
            }
            let parent_chain = || std::iter::successors(entry.parent, |&p| self.entries[p].parent);
            let same_control = parent_chain().any(|p| self.entries[p].spec.interactive);
            let bound = parent_chain().find(|&p| self.entries[p].spec.key.is_some());
            let fallback = spec.key.is_some()
                && spec.role == Role::GenericContainer
                && !spec.label.is_empty()
                && !self.entries[i + 1..]
                    .iter()
                    .take_while(|n| n.parent.is_some_and(|p| p >= i))
                    .any(|n| n.spec.interactive);
            if spec.role == Role::GenericContainer && !fallback {
                continue;
            }
            if same_control && spec.role == Role::Label {
                continue;
            }
            let interactive = spec.interactive || fallback;
            let inherited = || {
                parent_chain().take_while(|p| self.entries[*p].spec.role == Role::GenericContainer)
            };
            let role = if fallback {
                Role::Button
            } else if interactive {
                inherited()
                    .find_map(|p| self.entries[p].spec.role_override)
                    .unwrap_or(spec.role)
            } else {
                spec.role
            };
            let key = spec
                .key
                .as_deref()
                .or_else(|| bound.and_then(|p| self.entries[p].spec.key.as_deref()));
            let explicit_label = bound
                .filter(|&p| self.entries[p].named)
                .map(|p| self.entries[p].spec.label.as_str());
            let label = if interactive
                && !entry.named
                && let Some(label) = explicit_label
            {
                label
            } else if !spec.label.is_empty() {
                spec.label.as_str()
            } else if role == Role::Dialog {
                self.entries[i + 1..]
                    .iter()
                    .take_while(|n| n.parent.is_some_and(|p| p >= i))
                    .find(|n| n.spec.role == Role::Heading)
                    .map(|n| n.spec.label.as_str())
                    .or_else(|| {
                        parent_chain().find_map(|p| {
                            let ancestor = &self.entries[p].spec;
                            (ancestor.role == Role::Dialog && !ancestor.label.is_empty())
                                .then_some(ancestor.label.as_str())
                        })
                    })
                    .unwrap_or("Dialog")
            } else {
                bound.map_or("", |p| self.entries[p].spec.label.as_str())
            };
            if interactive && label.is_empty() {
                continue;
            }
            let mut node = if let Some(live) = spec.live {
                live_node(role, label, live)
            } else {
                let mut node = Node::new(role);
                if !label.is_empty() {
                    if role == Role::Label {
                        node.set_value(label);
                    } else {
                        node.set_label(label);
                    }
                }
                node
            };
            if role == Role::Dialog {
                node.set_modal();
            }
            if let Some(level) = spec.level {
                node.set_level(level);
            }
            if let Some(selected) = spec.selected.or_else(|| {
                parent_chain()
                    .take_while(|p| self.entries[*p].spec.role == Role::GenericContainer)
                    .find_map(|p| self.entries[p].spec.selected)
            }) {
                node.set_selected(selected);
            }
            if let Some(expanded) = spec.expanded {
                let expanded = parent_chain()
                    .take_while(|p| self.entries[*p].spec.role == Role::GenericContainer)
                    .find_map(|p| self.entries[p].spec.expanded)
                    .unwrap_or(expanded);
                node.set_expanded(expanded);
            }
            if let Some(checked) = spec
                .checked
                .or_else(|| inherited().find_map(|p| self.entries[p].spec.checked))
            {
                node.set_toggled(checked.into());
            }
            if let Some(value) = &spec.value {
                node.set_value(value.as_str());
                if matches!(role, Role::NumberInput | Role::SpinButton)
                    && let Ok(number) = value.parse::<f64>()
                    && number.is_finite()
                {
                    node.set_numeric_value(number);
                }
            }
            if let Some((value, min, max, step)) = spec.range {
                node.set_numeric_value(value);
                node.set_min_numeric_value(min);
                node.set_max_numeric_value(max);
                node.set_numeric_value_step(step);
            }
            let b = entry.bounds;
            let s = f64::from(scale);
            node.set_bounds(accesskit::Rect::new(
                f64::from(b.x) * s,
                f64::from(b.y) * s,
                f64::from(b.x + b.width) * s,
                f64::from(b.y + b.height) * s,
            ));
            let mut hash = std::hash::DefaultHasher::new();
            scope.hash(&mut hash);
            role.hash(&mut hash);
            key.hash(&mut hash);
            if (key.is_none() || bound.is_some() && spec.key.is_none()) && spec.live.is_none() {
                label.hash(&mut hash);
            }
            let tag = hash.finish();
            let occurrence = occurrences.entry(tag).or_insert(0_u64);
            occurrence.hash(&mut hash);
            *occurrence += 1;
            let id = NodeId(hash.finish().max(2));
            let disabled = spec.disabled || parent_chain().any(|p| self.entries[p].spec.disabled);
            if disabled {
                node.set_disabled();
            } else if interactive && !outside {
                node.add_action(Action::Focus);
                let actions = &entry.actions;
                if fallback || actions.as_ref().is_some_and(|a| a.click.is_some()) {
                    node.add_action(Action::Click);
                }
                if actions.as_ref().is_some_and(|a| a.increment.is_some()) {
                    node.add_action(Action::Increment);
                }
                if actions.as_ref().is_some_and(|a| a.decrement.is_some()) {
                    node.add_action(Action::Decrement);
                }
                if actions.as_ref().is_some_and(|a| {
                    a.set_number.is_some()
                        || node.numeric_value().is_some()
                            && (a.increment.is_some() || a.decrement.is_some())
                }) {
                    node.add_action(Action::SetValue);
                }
                targets.insert(
                    id,
                    Target {
                        key: key.map(str::to_owned),
                        input: entry.input.clone(),
                        number: node.numeric_value(),
                        actions: actions.clone(),
                    },
                );
                if key.is_some() && key == focus_key && focus == ROOT {
                    focus = id;
                }
                if entry.focused {
                    actual = Some(id);
                }
            }
            let parent = if outside {
                0
            } else {
                parent_chain().find_map(|p| indices[p]).unwrap_or(0)
            };
            nodes[parent].1.push_child(id);
            indices[i] = Some(nodes.len());
            nodes.push((id, node));
        }
        nodes[0].1.push_child(STATUS);
        let focus = assistive_focus
            .filter(|id| targets.contains_key(id))
            .or((focus != ROOT).then_some(focus))
            .or(actual)
            .or(modal.and_then(|i| indices[i].map(|n| nodes[n].0)))
            .unwrap_or(ROOT);
        let mut tree = TreeInfo::new(ROOT);
        tree.toolkit_name = Some("iced".to_owned());
        tree.toolkit_version = Some("0.14".to_owned());
        Snapshot {
            tree: TreeUpdate {
                nodes,
                tree: Some(tree),
                tree_id: TreeId::ROOT,
                focus,
            },
            targets,
        }
    }
}

fn live_node(role: Role, label: &str, live: accesskit::Live) -> Node {
    let mut node = Node::new(role);
    node.set_label(label);
    node.set_live(live);
    node.set_live_atomic();
    node
}
