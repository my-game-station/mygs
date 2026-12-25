// Adapted from Xalia UiMain, InputSystem and UiDom routines, Copyright (c) 2022 Esme Povirk. MIT, see ../LICENSE-Xalia.
use crate::{
    Command, Highlight, Rect,
    dom::{
        Dom,
        Routine::{self, *},
        Value::*,
    },
    gudl::Rules,
    input::{Input, InputSystem, Kind, State},
};
use std::collections::{BTreeMap, VecDeque};

#[derive(Default)]
struct Binding {
    raw: State,
    children: Vec<Binding>,
    release: Option<Task>,
    previous: State,
    next: Option<u64>,
    mapped: Vec<String>,
    scroll: Option<u64>,
    remainder: [f64; 2],
    pixels: [i32; 2],
    view: bool,
    target: bool,
}
fn direction(s: State) -> Command {
    if s.x.unsigned_abs() > s.y.unsigned_abs() {
        if s.x > 0 {
            Command::Right
        } else {
            Command::Left
        }
    } else if s.y > 0 {
        Command::Down
    } else {
        Command::Up
    }
}
impl Binding {
    fn maps_key(&self, key: &str) -> bool {
        self.mapped.iter().any(|k| k == key) || self.children.iter().any(|b| b.maps_key(key))
    }

    /// Held in a way that acts again or lets go by itself: a repeat, a scroll, a mapped key.
    fn active(&self) -> bool {
        self.next.is_some()
            || self.scroll.is_some()
            || self.release.is_some()
            || !self.mapped.is_empty()
            || self.children.iter().any(Binding::active)
    }

    fn clear_keys(&mut self) {
        self.mapped.clear();
        for child in &mut self.children {
            child.clear_keys();
        }
    }

    /// `more`: newer input is already waiting and may be the release, so time alone must not
    /// act yet.
    fn poll(
        &mut self,
        dom: &Dom,
        r: Option<&Routine>,
        now: u64,
        mut pulse: bool,
        baseline: bool,
        more: bool,
    ) -> Vec<Routine> {
        let mut state = self.raw;
        let mut action = r;
        let mut repeat = None;
        self.view = false;
        self.target = false;
        loop {
            match action {
                Some(Deadzone(a, d)) => {
                    state = state.deadzone(*d);
                    action = Some(a)
                }
                Some(Repeat(a, initial, period)) => {
                    repeat = Some((*initial, *period));
                    action = Some(a)
                }
                Some(CurrentView(a)) => {
                    self.view = true;
                    action = Some(a)
                }
                _ => break,
            }
        }
        let previous = if baseline { state } else { self.previous };
        self.previous = state;
        let press = state.just_pressed(previous);

        if let Some((initial, period)) = repeat.filter(|_| state.pressed()) {
            if press {
                self.next = Some(now + initial as u64)
            } else if !more && self.next.is_some_and(|n| now >= n) {
                pulse = true;
                self.next = Some(now + period as u64)
            }
        } else {
            self.next = None
        }
        let mut output = vec![];
        let mut mapped = vec![];
        let mut routes = vec![];
        if !matches!(action, Some(Release(_))) {
            self.release = None
        }
        // Each branch consumes the same input stream but owns its own timers,
        // held keys and release latch. A sequence forwards its effects in order.
        let mut branches = vec![];
        if let Some(Sequence(a, b)) = action {
            branches.push((Some(a.as_ref()), state));
            branches.push((Some(b.as_ref()), state));
        }
        if let Some(Directions(dirs)) = action {
            if state.kind == Kind::PixelDelta {
                self.pixels[0] += i32::from(state.x);
                self.pixels[1] += i32::from(state.y);
                for (i, (axis, sign)) in [(0, -1), (1, 1), (1, -1), (0, 1)].into_iter().enumerate()
                {
                    while sign * self.pixels[axis] >= 120 {
                        self.pixels[axis] -= sign * 120;
                        if let Some(a) = &dirs[i] {
                            output.push(a.clone())
                        }
                    }
                }
                return output;
            }
            for (a, x) in dirs.iter().zip(state.directions()) {
                let axis = if state.kind == Kind::Disconnected {
                    state
                } else {
                    State {
                        kind: Kind::AnalogButton,
                        x,
                        y: 0,
                    }
                };
                branches.push((a.as_ref(), axis));
            }
        }
        let count = branches.len();
        if count > self.children.len() {
            self.children.resize_with(count, || Self {
                previous: State::new(Kind::Released),
                ..Default::default()
            })
        }
        for (i, child) in self.children.iter_mut().enumerate() {
            let (routine, input) = branches.get(i).copied().unwrap_or_default();
            child.raw = input;
            output.extend(child.poll(dom, routine, now, pulse && input.pressed(), baseline, more));
            self.view |= child.view;
            self.target |= child.target;
        }
        self.children.truncate(count);
        if baseline {
            return Vec::new();
        }
        if matches!(action, Some(Sequence(..))) && output.len() > 1 {
            output = output
                .into_iter()
                .reduce(|a, b| Sequence(Box::new(a), Box::new(b)))
                .into_iter()
                .collect();
        }
        if count == 0
            && let Some(a) = action
        {
            routes.push((a, state.pressed(), previous.pressed()))
        }
        if !matches!(
            action,
            Some(Scroll(..) | SendScroll(_) | ScrollContainer(_))
        ) || state.intensity() < 1000
        {
            self.scroll = None
        }
        for (a, held, was) in routes {
            let start = held && !was && previous.kind != Kind::Disconnected;
            let fire = start || held && pulse || state.kind == Kind::Pulse;
            match a {
                TargetMove => {
                    self.target = true;
                    if (press || pulse) && state.kind == Kind::AnalogJoystick {
                        output.push(Move(direction(state)))
                    }
                }
                Move(_) => {
                    self.target = true;
                    if fire {
                        output.push(a.clone())
                    }
                }
                MapKey(key) => {
                    if held && (start || self.mapped.contains(key)) {
                        mapped.push(key.clone())
                    }
                }
                Release(inner) => {
                    let mut pending = Task::default();
                    pending.push(dom, *inner.clone());
                    if fire {
                        self.release = Some(pending)
                    } else if self.release.as_ref() != Some(&pending) {
                        self.release = None
                    } else if !held
                        && self.release.take().is_some()
                        && state.kind != Kind::Disconnected
                    {
                        output.push(*inner.clone())
                    }
                }
                Scroll(..) | SendScroll(_) | ScrollContainer(_)
                    if state.kind == Kind::PixelDelta =>
                {
                    self.adjust(dom, a, state, 1, &mut output)
                }
                Scroll(..) | SendScroll(_) | ScrollContainer(_)
                    if state.kind == Kind::AnalogJoystick && state.intensity() >= 1000 =>
                {
                    let tick = now * 120;
                    let steps = self.scroll.map_or(1, |last| {
                        if more {
                            0
                        } else {
                            tick.saturating_sub(last) / 1000
                        }
                    });
                    self.scroll = Some(self.scroll.map_or(tick, |last| last + steps * 1000));
                    if steps > 0 {
                        self.adjust(dom, a, state, steps.min(60), &mut output)
                    }
                }
                Dispatch(_) => {}
                _ if fire => output.push(a.clone()),
                _ => {}
            }
        }
        for k in &self.mapped {
            if !mapped.contains(k) {
                output.push(KeyState(k.clone(), false))
            }
        }
        for k in &mapped {
            if !self.mapped.contains(k) {
                output.push(KeyState(k.clone(), true))
            }
        }
        self.mapped = mapped;
        output
    }
    fn adjust(&mut self, dom: &Dom, r: &Routine, s: State, steps: u64, out: &mut Vec<Routine>) {
        let axes = [s.x, s.y];
        let scale = |v: i16, inc: f64| {
            if s.kind == Kind::PixelDelta {
                v as f64
            } else {
                v as f64 * inc * steps as f64 / (3. * 32767.)
            }
        };
        match r {
            Scroll(h, v) => {
                for (bar, axis) in [h, v].into_iter().zip(axes) {
                    if let Some(i) = bar {
                        let n = dom
                            .get(*i, "minimum_increment")
                            .number()
                            .filter(|n| *n != 0.)
                            .unwrap_or(25.);
                        let delta = scale(axis, n);
                        if delta != 0. {
                            out.push(Adjust(*i, delta))
                        }
                    }
                }
            }
            SendScroll(i) | ScrollContainer(i) => {
                let mut pixels = [0; 2];
                for j in 0..2 {
                    let offset = scale(axes[j], 50.) + self.remainder[j];
                    pixels[j] = offset.trunc() as i32;
                    self.remainder[j] = offset - pixels[j] as f64;
                }
                if pixels != [0, 0] {
                    out.push(if matches!(r, ScrollContainer(_)) {
                        ScrollPixels(*i, pixels[0], pixels[1])
                    } else {
                        Wheel(*i, pixels[0], pixels[1])
                    })
                }
            }
            _ => {}
        }
    }
}
#[derive(Default, PartialEq)]
struct Task {
    window: usize,
    queue: VecDeque<(Routine, Vec<String>)>,
    until: u64,
    temporary: Vec<(String, String, crate::dom::Value)>,
}
impl Task {
    // A sequence can lock interaction while waiting for another control.
    // Only undo assignments this task made and explicitly planned to clear.
    fn track_assignment(&mut self, owner: &str, key: &str, value: &crate::dom::Value) {
        self.temporary.retain(|(id, k, _)| id != owner || k != key);
        if *value != Undefined
            && self.queue.iter().any(|(r, ids)| {
                matches!(r, Assign(_, k, v) if k == key && **v == Undefined)
                    && ids.first().is_some_and(|id| id == owner)
            })
        {
            self.temporary
                .push((owner.into(), key.into(), value.clone()));
        }
    }
    fn cancel(&self, dom: &mut Dom) {
        for (owner, key, value) in &self.temporary {
            if let Some(i) = dom.find(owner) {
                dom.clear_assignment_if(i, key, value);
            }
        }
    }
    fn push(&mut self, dom: &Dom, r: Routine) {
        self.window = dom.window;
        if let Sequence(a, b) = r {
            self.push(dom, *b);
            self.push(dom, *a);
            return;
        }
        let mut r = r;
        let mut ids = Vec::new();
        visit_nodes(&mut r, &mut |i| {
            ids.push(dom.identity(*i));
            // Release latches compare the saved tasks across snapshots.
            *i = 0;
        });
        self.queue.push_front((r, ids))
    }
}
fn visit_nodes(r: &mut Routine, f: &mut impl FnMut(&mut usize)) {
    match r {
        Wait(i, _)
        | Perform(i, _)
        | Click(i, _)
        | Message(i, ..)
        | Enable(i, _)
        | Adjust(i, _)
        | SetValue(i, _)
        | ScrollPixels(i, ..)
        | Wheel(i, ..)
        | SendScroll(i)
        | ScrollContainer(i) => f(i),
        Assign(i, _, v) => {
            f(i);
            match &mut **v {
                Node(j) => f(j),
                Run(a) => visit_nodes(a, f),
                _ => {}
            }
        }
        Scroll(x, y) => {
            for i in [x, y].into_iter().flatten() {
                f(i)
            }
        }
        Sequence(a, b) => {
            visit_nodes(a, f);
            visit_nodes(b, f)
        }
        Release(a) | CurrentView(a) | Repeat(a, ..) | Deadzone(a, _) => visit_nodes(a, f),
        Directions(ds) => {
            for a in ds.iter_mut().flatten() {
                visit_nodes(a, f)
            }
        }
        _ => {}
    }
}
/// Caller supplies monotonic milliseconds. Refresh the Dom on provider
/// notifications. Timers and input updates can reuse the same snapshot.
#[derive(Default)]
pub struct Ui {
    inputs: InputSystem,
    idle_changed: bool,
    bindings: BTreeMap<String, Binding>,
    held_keys: Vec<String>,
    selected: Option<String>,
    tasks: Vec<Task>,
    select_at: Option<u64>,
}
impl Ui {
    /// A modal window hides the foreground subtree. Resume its routines only
    /// on the original desktop window, including steps with no node operand.
    pub fn inherit_window(
        &mut self,
        next: &mut Dom,
        old: &Dom,
        window: usize,
        alive: impl Fn(usize) -> bool,
    ) {
        next.inherit_live(old, window, &alive);
        self.tasks.retain(|task| {
            if task.window != window {
                return alive(task.window);
            }
            // Check even delayed steps now, before another page can reuse an identity.
            let valid = task
                .queue
                .iter()
                .all(|(_, ids)| ids.iter().all(|id| next.find(id).is_some()));
            if !valid {
                task.cancel(next);
            }
            valid
        });
    }
    pub fn foreground_changed(&mut self, dom: &Dom) {
        for b in self.bindings.values_mut() {
            b.clear_keys();
        }
        for key in self.held_keys.drain(..) {
            dom.perform(&KeyState(key, false));
        }
    }
    // Several bindings can drive one Windows key. A queued transition
    // remains valid only if it agrees with the combined live bindings.
    fn sync_key(&mut self, dom: &Dom, key: String, down: bool) {
        if self.bindings.values().any(|b| b.maps_key(&key)) != down {
            return;
        }
        if down {
            if !self.held_keys.contains(&key) && dom.perform(&KeyState(key.clone(), true)) {
                self.held_keys.push(key);
            }
        } else if let Some(i) = self.held_keys.iter().position(|k| k == &key) {
            self.held_keys.remove(i);
            dom.perform(&KeyState(key, false));
        }
    }
    pub fn idle_input(&mut self, input: Input) {
        self.idle_changed = true;
        self.inputs.set(input);
        self.inputs.clear_events();
    }
    pub fn reset_inputs(&mut self, dom: &Dom) {
        self.foreground_changed(dom);
        self.idle_changed = false;
        self.inputs = InputSystem::default();
        self.bindings.clear();
    }
    pub fn disconnect(&mut self, dom: &Dom) {
        self.foreground_changed(dom);
        *self = Self::default();
    }
    /// Defer an initial choice for 200 ms while providers discover controls.
    /// `settled`: the rules were just evaluated on this tree with nothing selected.
    pub fn refresh_at(&mut self, d: &mut Dom, rules: &Rules, now: u64, settled: bool) {
        let old = self.selected.as_ref().and_then(|id| d.find(id));
        if old.is_some() || !settled {
            d.evaluate(rules, old);
        }
        if old.is_some_and(|i| d.can_target(i)) {
            return;
        }
        self.selected = None;
        if old.is_some() {
            d.evaluate(rules, None)
        }
        if d.get(0, "any_targetable_elements").truth() {
            self.select_at.get_or_insert(now + 200);
        } else {
            self.select_at = None
        }
    }
    /// Immediate reconciliation for an already settled tree.
    pub fn refresh(&mut self, d: &mut Dom, rules: &Rules) {
        self.select_at = None;
        let old = self.selected.as_ref().and_then(|id| d.find(id));
        d.evaluate(rules, old);
        let selected = d.target(Rect::default(), None, None).map(|(i, _)| i);
        if old != selected {
            d.evaluate(rules, selected)
        }
        self.selected = selected.map(|i| d.identity(i));
    }
    fn poll_bindings(&mut self, d: &Dom, now: u64, baseline: bool, more: bool) {
        for binding in self.bindings.values_mut() {
            binding.raw = State::default()
        }
        for (name, state) in
            self.inputs
                .states(|name| match d.get(0, &format!("action_on_{name}")) {
                    Run(Dispatch(next)) => Some(next),
                    _ => None,
                })
        {
            let binding = self.bindings.entry(name).or_insert_with(|| Binding {
                previous: State::new(Kind::Released),
                ..Default::default()
            });
            binding.raw = state;
        }
        for (name, b) in &mut self.bindings {
            let r = d.get(0, &format!("action_on_{name}")).routine();
            for action in b.poll(d, r.as_ref(), now, false, baseline, more) {
                let mut task = Task::default();
                task.push(d, action);
                self.tasks.push(task)
            }
        }
        // Pixel deltas and pulses are events, never held state.
        self.inputs.clear_events();
        self.bindings
            .retain(|_, b| b.raw.kind != Kind::Disconnected);
    }
    /// Whether `update` has something to do soon without new input.
    pub fn active(&self) -> bool {
        self.select_at.is_some()
            || !self.tasks.is_empty()
            || !self.held_keys.is_empty()
            || self.bindings.values().any(Binding::active)
    }
    pub fn update(&mut self, d: &mut Dom, rules: &Rules, input: Option<Input>, now: u64) {
        self.select_due(d, rules, now);
        self.answer(d, rules, input, now, false);
    }
    /// Whether a control was chosen, so a press can be meant for it.
    pub fn has_selection(&self) -> bool {
        self.selected.is_some()
    }
    /// Make the first choice `refresh_at` deferred, once it is due.
    pub fn select_due(&mut self, d: &mut Dom, rules: &Rules, now: u64) {
        if self.select_at.is_some_and(|t| now >= t) {
            self.refresh(d, rules)
        }
    }
    /// `update` without the deferred choice. Whether it acted on the launcher, which may look
    /// different from the snapshot now. `more`: input queued after this one is still to come.
    pub fn answer(
        &mut self,
        d: &mut Dom,
        rules: &Rules,
        input: Option<Input>,
        now: u64,
        more: bool,
    ) -> bool {
        let mut acted = false;
        // Reconcile hidden changes against the visible rules before consuming
        // a fresh edge. Seed nested bindings too, without arming any actions.
        if std::mem::take(&mut self.idle_changed) {
            self.foreground_changed(d);
            self.bindings.clear();
            self.poll_bindings(d, now, true, more);
        }
        if let Some(input) = input {
            self.inputs.set(input)
        }
        self.poll_bindings(d, now, false, more);
        for mut task in std::mem::take(&mut self.tasks) {
            if task.window == d.window && task.until <= now {
                let mut dispatched = std::collections::HashSet::new();
                while let Some((mut r, id)) = task.queue.pop_front() {
                    let mut ids = id.iter();
                    let mut gone = false;
                    visit_nodes(
                        &mut r,
                        &mut |i| match ids.next().and_then(|id| d.find(id)) {
                            Some(index) => *i = index,
                            None => gone = true,
                        },
                    );
                    if gone {
                        task.cancel(d);
                        self.refresh(d, rules);
                        task.queue.clear();
                        break;
                    }
                    match r {
                        Wait(i, ref predicate) if !d.matches(i, predicate) => {
                            task.queue.push_front((r, id));
                            break;
                        }
                        Wait(..) => {}
                        Delay(ms) => {
                            task.until = now + ms;
                            break;
                        }
                        Assign(i, k, v) => {
                            task.track_assignment(&id[0], &k, &v);
                            d.assign(i, k, *v);
                            self.refresh(d, rules)
                        }
                        Move(dir) => {
                            let old = self.selected.as_ref().and_then(|id| d.find(id));
                            if old.is_none() {
                                continue;
                            }
                            if let Some((i, _)) = d.target(Rect::default(), None, Some(dir)) {
                                if old == Some(i) {
                                    let key = match dir {
                                        Command::Left => "adjust_value_left_action",
                                        Command::Right => "adjust_value_right_action",
                                        _ => continue,
                                    };
                                    if let Run(a) = d.get(i, key) {
                                        task.push(d, a)
                                    }
                                } else {
                                    self.selected = Some(d.identity(i));
                                    d.remember(i);
                                    d.evaluate(rules, Some(i));
                                    if let Some((a, x, y)) = d.scroll_into_view(i) {
                                        let mut out = vec![];
                                        Binding::default().adjust(
                                            d,
                                            &a,
                                            State {
                                                kind: Kind::PixelDelta,
                                                x,
                                                y,
                                            },
                                            1,
                                            &mut out,
                                        );
                                        for a in out.into_iter().rev() {
                                            task.push(d, a)
                                        }
                                    }
                                }
                            }
                        }
                        KeyState(key, down) => self.sync_key(d, key, down),
                        Dispatch(name) => {
                            if dispatched.insert(name.clone())
                                && let Run(a) = d.get(0, &format!("action_on_{name}"))
                            {
                                task.push(d, a)
                            }
                        }
                        CurrentView(a) | Deadzone(a, _) | Repeat(a, ..) => task.push(d, *a),
                        _ => {
                            d.perform(&r);
                            acted = true;
                        }
                    }
                }
            }
            if !task.queue.is_empty() {
                self.tasks.push(task)
            }
        }
        acted
    }
    pub fn highlights(&self, d: &Dom, window: Rect) -> Vec<Highlight> {
        let mut result = vec![];
        let mut add = |kind: &str, r: Rect| {
            if r.width < 1 || r.height < 1 {
                return;
            }
            result.push(Highlight {
                kind: kind.into(),
                rect: Rect {
                    x: r.x.saturating_sub(window.x),
                    y: r.y.saturating_sub(window.y),
                    ..r
                },
            })
        };
        if self.bindings.values().any(|b| b.target)
            && let Some(i) = self.selected.as_ref().and_then(|id| d.find(id))
        {
            add("target", d.rect(i))
        }
        if self.bindings.values().any(|b| b.view)
            && let Node(i) = d.get(0, "current_view")
            && let Some(r) = d.bounds(i, "scroll_pane").or_else(|| d.bounds(i, "target"))
        {
            add("secondary", r)
        }
        result
    }
}

#[cfg(test)]
mod provider_tests {
    use super::*;
    #[test]
    fn scroll_container_preserves_both_axes_and_wheel_override() {
        let d = Dom::default();
        for (input, output) in [
            (ScrollContainer(3), ScrollPixels(3, 20, -6)),
            (SendScroll(3), Wheel(3, 20, -6)),
        ] {
            let mut binding = Binding {
                raw: State {
                    kind: Kind::PixelDelta,
                    x: 20,
                    y: -6,
                },
                ..Default::default()
            };
            assert_eq!(
                binding.poll(&d, Some(&input), 0, false, false, false),
                [output]
            );
        }
        let mut nodes = vec![];
        for mut r in [ScrollPixels(3, 20, -6), SetValue(2, "hello".into())] {
            visit_nodes(&mut r, &mut |i| nodes.push(*i));
        }
        assert_eq!(nodes, [3, 2]);
    }
}
