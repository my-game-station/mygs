// Adapted from Xalia UiDom and UiMain, Copyright (c) 2022 Esme Povirk.
// MIT, see ../LICENSE-Xalia.
use crate::{
    Action, Command, Element, Rect,
    gudl::{Block, Expr, Rules},
    provider::Provider,
};
use Value::*;
use num_bigint::BigInt;
use num_traits::{FromPrimitive, Signed, ToPrimitive, Zero};
use std::{collections::HashMap, rc::Rc};

#[derive(Clone, Debug, PartialEq)]
pub struct Predicate(Expr);

#[derive(Clone, Debug, PartialEq)]
pub enum Routine {
    TargetMove,
    Release(Box<Routine>),
    CurrentView(Box<Routine>),
    Delay(u64),
    Dispatch(String),
    KeyState(String, bool),
    SendScroll(usize),
    ScrollContainer(usize),
    ScrollPixels(usize, i32, i32),
    SetValue(usize, String),
    Wheel(usize, i32, i32),
    Keyboard,
    Wait(usize, Predicate),
    Key(String),
    MapKey(String),
    Move(Command),
    Perform(usize, Action),
    Click(usize, bool),
    Sequence(Box<Routine>, Box<Routine>),
    Repeat(Box<Routine>, u32, u32),
    Deadzone(Box<Routine>, f64),
    Directions(Vec<Option<Routine>>),
    Assign(usize, String, Box<Value>),
    Enable(usize, bool),
    Scroll(Option<usize>, Option<usize>),
    Message(usize, u32, usize, isize),
    Adjust(usize, f64),
}
#[derive(Clone, Debug, PartialEq, Default)]
pub enum Value {
    #[default]
    Undefined,
    Bool(bool),
    Int(BigInt),
    Num(f64),
    Text(String),
    Names(Vec<String>),
    Rectangle(Rect),
    ItemRects(Rc<[Rect]>),
    Node(usize),
    Method(usize, String),
    StringMethod(String, String),
    Run(Routine),
}
impl Value {
    pub fn truth(&self) -> bool {
        match self {
            Undefined | Bool(false) => false,
            Int(n) => !n.is_zero(),
            Num(n) => *n != 0.,
            Text(t) => !t.is_empty(),
            _ => true,
        }
    }
    pub fn number(&self) -> Option<f64> {
        match self {
            Int(n) => n.to_f64(),
            Num(n) => Some(*n),
            _ => None,
        }
    }
    pub fn routine(self) -> Option<Routine> {
        if let Run(r) = self { Some(r) } else { None }
    }
    fn binary(self, op: &str, b: Value) -> Value {
        match (self, op, b) {
            (Int(a), op, Int(b)) => match op {
                "+" => Int(a + b),
                "-" => Int(a - b),
                "*" => Int(a * b),
                "~/" | "%" if !b.is_zero() => {
                    let mut q = &a / &b;
                    if a.signum() != b.signum() && !(&a % &b).is_zero() {
                        q -= 1;
                    }
                    if op == "%" { Int(a - q * b) } else { Int(q) }
                }
                "/" => Num(a.to_f64().unwrap() / b.to_f64().unwrap()),
                "=" | "==" => Bool(a == b),
                "!=" => Bool(a != b),
                "<" => Bool(a < b),
                ">" => Bool(a > b),
                "<=" => Bool(a <= b),
                ">=" => Bool(a >= b),
                _ => Undefined,
            },
            (Int(a), op, Num(b)) | (Num(b), op, Int(a)) if matches!(op, "=" | "==" | "!=") => {
                Bool((b.fract() == 0. && BigInt::from_f64(b) == Some(a)) ^ (op == "!="))
            }
            (Int(a), op, Num(b)) if matches!(op, "<" | ">" | "<=" | ">=") => {
                compare_integer(&a, b, op, false)
            }
            (Num(a), op, Int(b)) if matches!(op, "<" | ">" | "<=" | ">=") => {
                compare_integer(&b, a, op, true)
            }
            (Int(a), op, b) => Num(a.to_f64().unwrap()).binary(op, b),
            (a, op, Int(b)) => a.binary(op, Num(b.to_f64().unwrap())),
            (Text(a), op, Text(b)) if matches!(op, "<" | ">" | "<=" | ">=") => {
                compare(a.encode_utf16().cmp(b.encode_utf16()), op)
            }
            (a, "=" | "==", b) => Bool(a == b),
            (a, "!=", b) => Bool(a != b),
            (Run(a), "+", Run(b)) => Run(Routine::Sequence(Box::new(a), Box::new(b))),
            (Text(a), "+", Text(b)) => Text(a + &b),
            (Num(a), op, Num(b)) => match op {
                "+" => Num(a + b),
                "-" => Num(a - b),
                "*" => Num(a * b),
                "/" => Num(a / b),
                "~/" => Num((a / b).floor()),
                "%" => Num(a - (a / b).floor() * b),
                "<" => Bool(a < b),
                ">" => Bool(a > b),
                "<=" => Bool(a <= b),
                ">=" => Bool(a >= b),
                _ => Undefined,
            },
            _ => Undefined,
        }
    }
}
fn compare_integer(a: &BigInt, b: f64, op: &str, reverse: bool) -> Value {
    use std::cmp::Ordering;
    let order = if let Some(floor) = BigInt::from_f64(b.floor()) {
        a.cmp(&floor).then(if b.fract() != 0. {
            Ordering::Less
        } else {
            Ordering::Equal
        })
    } else if b.is_nan() {
        return Undefined;
    } else if b.is_sign_positive() {
        Ordering::Less
    } else {
        Ordering::Greater
    };
    compare(if reverse { order.reverse() } else { order }, op)
}
fn compare(order: std::cmp::Ordering, op: &str) -> Value {
    Bool(match op {
        "<" => order.is_lt(),
        ">" => order.is_gt(),
        "<=" => order.is_le(),
        _ => order.is_ge(),
    })
}
type Properties = HashMap<String, Value>;
#[derive(Default)]
struct Entry {
    parent: Option<usize>,
    children: Vec<usize>,
    index: usize,
    properties: Properties,
    declarations: Properties,
    assigned: Properties,
    removed: bool,
    virtual_child: bool,
    rect: Rect,
}
pub struct Dom {
    nodes: Vec<Entry>,
    selected: Option<usize>,
    providers: Vec<Rc<dyn Provider>>,
    history: HashMap<String, u64>,
    // A modal dialog can temporarily hide the subtree owning an assignment.
    pub(crate) window: usize,
    dormant: HashMap<(usize, String, String), (Value, Option<String>)>,
}
impl Default for Dom {
    fn default() -> Self {
        Self {
            nodes: vec![Entry::default()],
            selected: None,
            providers: vec![],
            history: HashMap::new(),
            window: 0,
            dormant: HashMap::new(),
        }
    }
}
impl Dom {
    pub fn attach(&mut self, p: Rc<dyn Provider>) {
        self.providers.push(p)
    }
    pub fn populate(&mut self, i: usize) {
        for p in self.providers.clone() {
            for child in p.children(i) {
                self.add(i, &child);
            }
        }
    }
    pub fn clickable_point(&self, i: usize) -> Option<(i32, i32)> {
        if let Some(r) = self.bounds(i, "target") {
            return Some((
                r.x.saturating_add(r.width / 2),
                r.y.saturating_add(r.height / 2),
            ));
        }
        self.providers
            .iter()
            .find_map(|p| p.clickable_point(i))
            .or_else(|| {
                let r = self.rect(i);
                (r.width > 0 && r.height > 0).then(|| {
                    (
                        r.x.saturating_add(r.width / 2),
                        r.y.saturating_add(r.height / 2),
                    )
                })
            })
    }
    pub fn perform(&self, r: &Routine) -> bool {
        self.providers.iter().any(|p| p.perform(self, r))
    }
    pub fn assign(&mut self, i: usize, k: String, v: Value) {
        if !self.dormant.is_empty() {
            self.dormant
                .remove(&(self.window, self.identity(i), k.clone()));
        }
        if v == Undefined {
            self.nodes[i].assigned.remove(&k);
        } else {
            self.nodes[i].assigned.insert(k, v);
        }
    }
    pub(crate) fn clear_assignment_if(&mut self, i: usize, key: &str, value: &Value) {
        if self.nodes[i].assigned.get(key) == Some(value) {
            self.assign(i, key.into(), Undefined);
        }
    }
    pub fn inherit(&mut self, old: &Dom) {
        self.inherit_live(old, old.window, |_| true);
    }
    pub(crate) fn inherit_live(&mut self, old: &Dom, window: usize, alive: impl Fn(usize) -> bool) {
        self.window = window;
        self.history.clone_from(&old.history);
        let mut pending = old.dormant.clone();
        for (j, entry) in old.nodes.iter().enumerate().filter(|(_, e)| !e.removed) {
            for (key, value) in &entry.assigned {
                let target = if let Node(n) = value {
                    Some(old.identity(*n))
                } else {
                    None
                };
                pending.insert(
                    (old.window, old.identity(j), key.clone()),
                    (value.clone(), target),
                );
            }
        }
        for ((source, owner, key), (value, target)) in pending {
            if source != window {
                if alive(source) {
                    self.dormant.insert((source, owner, key), (value, target));
                }
                continue;
            }
            let node = target.as_deref().and_then(|id| self.find(id));
            if let Some(i) = self.find(&owner)
                && (target.is_none() || node.is_some())
            {
                self.nodes[i].assigned.insert(key, node.map_or(value, Node));
            } else if window == 0 {
                // Without a native window identity a dialog can hide the whole tree.
                self.dormant.insert((source, owner, key), (value, target));
            }
        }
    }
    pub fn remember(&mut self, i: usize) {
        let next = self.history.values().max().copied().unwrap_or(0) + 1;
        self.history.insert(self.identity(i), next);
    }

    pub fn add(&mut self, parent: usize, item: &Element) -> usize {
        let i = self.nodes.len();
        let index = self.nodes[parent].children.len();
        self.nodes[parent].children.push(i);
        self.nodes.push(Entry {
            parent: Some(parent),
            index,
            rect: item.rect,
            ..Default::default()
        });
        let role = item.role.to_ascii_lowercase();
        let mut names = vec![role.clone()];
        match role.as_str() {
            "button" => names.extend(["pushbutton".into(), "push_button".into()]),
            "edit" => names.push("text_box".into()),
            "list" => names.push("list_box".into()),
            "scroll_bar" => names.push("scrollbar".into()),
            "image" => names.push("bitmap".into()),
            "group" => names.push("grouping".into()),
            "hyperlink" => names.push("link".into()),
            _ => {}
        }
        for name in &names {
            self.set(i, name, Bool(true))
        }
        self.set(i, "role", Names(names.clone()));
        self.set(i, "control_type", Names(names));
        self.set(i, "name", Text(item.name.clone()));
        for (k, v) in [
            ("visible", item.visible),
            ("enabled", item.enabled),
            ("focused", item.focused),
            ("focusable", item.focusable),
            ("selected", item.selected),
        ] {
            self.set(i, k, Bool(v))
        }
        for (k, v) in [
            ("x", item.rect.x),
            ("y", item.rect.y),
            ("width", item.rect.width),
            ("height", item.rect.height),
        ] {
            self.set(i, k, Num(v.into()))
        }
        for &a in &item.actions {
            let key = match a {
                Action::Invoke => "uia_invoke",
                Action::Default => "msaa_do_default_action",
                Action::Toggle => "toggle_checked",
                Action::Select => "select",
                Action::Focus => "set_focus",
                Action::ExpandCollapse => "uia_expand",
                Action::Collapse => "uia_collapse",
                Action::Click => "click",
            };
            self.set(i, key, Run(Routine::Perform(i, a)));
        }
        if let Some(&a) = item.actions.iter().filter(|a| **a != Action::Focus).min() {
            self.set(i, "do_default_action", Run(Routine::Perform(i, a)));
        }
        i
    }
    /// Retire a subtree without recycling node numbers. An outstanding
    /// routine must never address a replacement through the same index.
    pub fn remove(&mut self, i: usize) {
        let Some(parent) = self.nodes[i].parent.take() else {
            return;
        };
        let index = self.nodes[i].index;
        self.nodes[parent].children.remove(index);
        for j in index..self.nodes[parent].children.len() {
            let child = self.nodes[parent].children[j];
            self.nodes[child].index = j;
        }
        while let Some(&child) = self.nodes[i].children.last() {
            self.remove(child)
        }
        if self.selected == Some(i) {
            self.selected = None
        }
        self.nodes[i] = Entry {
            removed: true,
            ..Default::default()
        };
    }
    fn sync_virtual(&mut self) -> bool {
        let mut changed = false;
        for i in 1..self.nodes.len() {
            if self.nodes[i].removed || self.nodes[i].virtual_child {
                continue;
            }
            let desired = if self.get(i, "recurse_method") == Text("virtual".into()) {
                self.get(i, "virtual_child_count")
                    .number()
                    .unwrap_or_default()
                    .round_ties_even() as usize
            } else {
                0
            };
            let existing: Vec<_> = self.nodes[i]
                .children
                .iter()
                .copied()
                .filter(|&j| self.nodes[j].virtual_child)
                .collect();
            changed |= existing.len() != desired;
            for &j in existing.iter().skip(desired).rev() {
                self.remove(j)
            }
            for j in existing.len()..desired {
                let child = self.add(i, &Element::default());
                self.nodes[child].properties.clear();
                self.nodes[child].virtual_child = true;
                self.set(child, "virtual_child_index", Int(j.into()));
            }
        }
        changed
    }
    pub fn set(&mut self, i: usize, key: &str, v: Value) {
        self.nodes[i].properties.insert(key.into(), v);
    }
    pub fn children(&self, i: usize) -> &[usize] {
        &self.nodes[i].children
    }
    fn siblings(&self, i: usize) -> &[usize] {
        self.nodes[i]
            .parent
            .map_or(&[], |p| &self.nodes[p].children)
    }
    fn ancestors(&self, i: usize) -> impl Iterator<Item = usize> + '_ {
        std::iter::successors(self.nodes[i].parent, |&p| self.nodes[p].parent)
    }
    pub fn get(&self, i: usize, key: &str) -> Value {
        if self.nodes.get(i).is_none_or(|e| e.removed) {
            return Undefined;
        }
        for p in &self.providers {
            let v = p.evaluate(self, i, key);
            if v != Undefined {
                return v;
            }
        }
        let e = &self.nodes[i];
        match key {
            "assign"
            | "child_at_index"
            | "repeat_action"
            | "do_action"
            | "map_directions"
            | "adjust_scrollbars"
            | "adjust_value"
            | "radial_deadzone"
            | "on_release"
            | "wait"
            | "wait_until"
            | "enum"
            | "hex"
            | "environ"
            | "send_key"
            | "map_to_key"
            | "wrap_current_view_action"
            | "send_message"
            | "win32_has_window_property"
            | "client_x_to_screen"
            | "client_y_to_screen"
            | "is_child_of"
            | "is_parent_of"
            | "is_sibling_of"
            | "is_ancestor_of"
            | "is_descendent_of"
            | "this_or_ancestor_matches"
            | "this_or_descendent_matches"
            | "ancestor_matches"
            | "descendent_matches"
            | "child_matches"
            | "first_child_matches"
            | "last_child_matches"
            | "parent_matches" => return Method(i, key.into()),
            "sibling_matches"
            | "first_sibling_matches"
            | "last_sibling_matches"
            | "previous_sibling_matches"
            | "next_sibling_matches"
                if e.parent.is_some() =>
            {
                return Method(i, key.into());
            }
            _ => {}
        }
        if let Some(v) = e
            .declarations
            .get(key)
            .filter(|v| **v != Undefined)
            .or_else(|| e.assigned.get(key))
            .or_else(|| e.properties.get(key))
        {
            return v.clone();
        }
        let node = |n: Option<&usize>| n.copied().map_or(Undefined, Node);
        match key {
            "true" => Bool(true),
            "false" => Bool(false),
            "element_identifier" => Text(format!("element-{i}")),
            "any_targetable_elements" => Bool((1..self.nodes.len()).any(|j| self.can_target(j))),
            "show_keyboard" => Run(Routine::Keyboard),
            "send_scroll" => Run(Routine::SendScroll(i)),
            "this" => Node(i),
            "root" => Node(0),
            "is_root" => Bool(i == 0),
            "targeted_element" => self.selected.map_or(Undefined, Node),
            "targeted" => Bool(Some(i) == self.selected),
            "parent" => e.parent.map_or(Undefined, Node),
            "child_count" => Int(e.children.len().into()),
            "index_in_parent" if i != 0 => Int(e.index.into()),
            "selected_item" => node(
                e.children
                    .iter()
                    .find(|&&child| self.get(child, "selected").truth()),
            ),
            "first_child" => node(e.children.first()),
            "last_child" => node(e.children.last()),
            "first_sibling" => node(self.siblings(i).first()),
            "last_sibling" => node(self.siblings(i).last()),
            "next_sibling" => node(self.siblings(i).get(e.index + 1)),
            "previous_sibling" => node(self.siblings(i).get(e.index.wrapping_sub(1))),
            "target_move_down" | "target_move_up" | "target_move_left" | "target_move_right"
            | "target_next" | "target_previous" | "target_move"
                if !(1..self.nodes.len()).any(|j| self.can_target(j)) =>
            {
                Undefined
            }
            "target_move_down" => Run(Routine::Move(Command::Down)),
            "target_move_up" => Run(Routine::Move(Command::Up)),
            "target_move_left" => Run(Routine::Move(Command::Left)),
            "target_move_right" => Run(Routine::Move(Command::Right)),
            "target_next" => Run(Routine::Move(Command::NextSection)),
            "target_previous" => Run(Routine::Move(Command::PreviousSection)),
            "target_move" => Run(Routine::TargetMove),
            "send_click" | "send_right_click" => Run(Routine::Click(i, key == "send_right_click")),
            "pid" | "process_name" if i != 0 && e.parent != Some(0) => {
                self.get(e.parent.unwrap(), key)
            }
            "active" => self.get(i, "win32_gui_active"),
            _ => self
                .providers
                .iter()
                .map(|p| p.evaluate_late(self, i, key))
                .find(|v| v != &Undefined)
                .unwrap_or(Undefined),
        }
    }
    fn find_descendant(&self, i: usize, cond: &Expr) -> Option<usize> {
        let mut stack: Vec<_> = self.nodes[i].children.iter().rev().copied().collect();
        while let Some(j) = stack.pop() {
            if self.eval(j, cond).truth() {
                return Some(j);
            }
            stack.extend(self.nodes[j].children.iter().rev().copied())
        }
        None
    }
    fn query(&self, i: usize, key: &str, cond: &Expr) -> Value {
        let e = &self.nodes[i];
        let matches = |&j: &usize| self.eval(j, cond).truth();
        let siblings = self.siblings(i);
        let first = |nodes: &[usize]| nodes.iter().copied().find(matches);
        let last = |nodes: &[usize]| nodes.iter().rev().copied().find(matches);
        let result = match key {
            "parent_matches" => e.parent.filter(matches),
            "child_matches" | "first_child_matches" => first(&e.children),
            "last_child_matches" => last(&e.children),
            "ancestor_matches" => self.ancestors(i).find(matches),
            "this_or_ancestor_matches" => std::iter::once(i).chain(self.ancestors(i)).find(matches),
            "this_or_descendent_matches" if matches(&i) => Some(i),
            "this_or_descendent_matches" | "descendent_matches" => self.find_descendant(i, cond),
            "sibling_matches" | "first_sibling_matches" => first(siblings),
            "last_sibling_matches" => last(siblings),
            "previous_sibling_matches" => siblings[..e.index].iter().rev().copied().find(matches),
            "next_sibling_matches" => siblings.iter().skip(e.index + 1).copied().find(matches),
            _ => None,
        };
        result.map_or(Undefined, Node)
    }
    fn eval(&self, i: usize, expr: &Expr) -> Value {
        self.in_context(i, &Node(i), expr)
    }
    fn in_context(&self, i: usize, ctx: &Value, expr: &Expr) -> Value {
        use Expr::*;
        let eval = |x| self.in_context(i, ctx, x);
        match expr {
            Id(k) if k == "undefined" => Undefined,
            Id(k) if k == "true" || k == "false" => Bool(k == "true"),
            Id(k) => match ctx {
                Value::Text(t) if matches!(k.as_str(), "startswith" | "endswith") => {
                    StringMethod(t.clone(), k.clone())
                }
                Method(_, m) => self.member(m, k),
                Rectangle(r) => match k.as_str() {
                    "x" | "left" => Int(r.x.into()),
                    "y" | "top" => Int(r.y.into()),
                    "width" => Int(r.width.into()),
                    "height" => Int(r.height.into()),
                    "right" => Int(r.x.saturating_add(r.width).into()),
                    "bottom" => Int(r.y.saturating_add(r.height).into()),
                    _ => Undefined,
                },
                Value::Node(j) => self.get(*j, k),
                Names(names) if k == "name" => {
                    names.first().cloned().map_or(Undefined, Value::Text)
                }
                Names(names) => Bool(names.contains(k)),
                _ => Undefined,
            },
            Text(t) => Value::Text(t.clone()),
            Integer(n) => Int(n.clone()),
            Number(n) => Num(*n),
            Unary(op, e) => match (op.as_str(), eval(e)) {
                ("not", v) => Bool(!v.truth()),
                ("-", Int(n)) => Int(-n),
                ("+", Int(n)) => Int(n),
                ("-", Num(n)) => Num(-n),
                ("+", Num(n)) => Num(n),
                _ => Undefined,
            },
            Binary(op, a, b) => {
                if op == "." {
                    let receiver = eval(a);
                    if let Expr::Text(k) = &**b {
                        return match receiver {
                            Node(j) => self.get(j, k),
                            Method(_, m) => self.member(&m, k),
                            Names(names) => Bool(names.contains(k)),
                            _ => Undefined,
                        };
                    }
                    return self.in_context(
                        if let Node(j) = receiver { j } else { i },
                        &receiver,
                        b,
                    );
                }
                let left = eval(a);
                match op.as_str() {
                    "and" if !left.truth() => left,
                    "or" if left.truth() => left,
                    "and" | "or" => eval(b),
                    _ => left.binary(op, eval(b)),
                }
            }
            Call(f, args) => {
                let receiver = eval(f);
                if let StringMethod(t, m) = receiver {
                    return Bool(args.iter().any(|arg| {
                        let Value::Text(s) = eval(arg) else {
                            return false;
                        };
                        if m == "startswith" {
                            t.starts_with(&s)
                        } else {
                            t.ends_with(&s)
                        }
                    }));
                }
                let Method(j, k) = receiver else {
                    if let (ItemRects(rects), [arg]) = (&receiver, args.as_slice()) {
                        return eval(arg)
                            .number()
                            .filter(|n| *n > 0. && n.fract() == 0.)
                            .and_then(|n| rects.get(n as usize))
                            .copied()
                            .map_or(Undefined, Rectangle);
                    }
                    let [arg] = args.as_slice() else {
                        return Undefined;
                    };
                    let Value::Text(key) = eval(arg) else {
                        return Undefined;
                    };
                    return match receiver {
                        Node(n) => self.get(n, &key),
                        Names(names) => Bool(names.contains(&key)),
                        _ => Undefined,
                    };
                };
                if k == "wait_until" && args.len() == 1 {
                    self.eval(j, &args[0]);
                    return Run(Routine::Wait(j, Predicate(args[0].clone())));
                }
                if k.ends_with("_matches") && args.len() == 1 {
                    return self.query(j, &k, &args[0]);
                }
                let values = args.iter().map(eval).collect::<Vec<_>>();
                if matches!(
                    k.as_str(),
                    "send_key" | "map_to_key" | "do_action" | "environ"
                ) {
                    return match values.as_slice() {
                        [Value::Text(key)] => self.member(&k, key),
                        [v] if matches!(k.as_str(), "send_key" | "map_to_key") => {
                            v.number().map_or(Undefined, |n| {
                                self.member(&k, &(n.round_ties_even() as i32).to_string())
                            })
                        }
                        _ => Undefined,
                    };
                }
                self.call(j, &k, &values)
            }
        }
    }
    fn member(&self, k: &str, key: &str) -> Value {
        match k {
            "do_action" => Run(Routine::Dispatch(key.into())),
            "environ" => self.get(0, &format!("environ.{key}")),
            "send_key" => Run(Routine::Key(key.into())),
            "map_to_key" => Run(Routine::MapKey(key.into())),
            _ => Undefined,
        }
    }
    fn call(&self, i: usize, k: &str, args: &[Value]) -> Value {
        use Routine::*;
        if k == "hex" {
            let [Int(n)] = args else { return Undefined };
            let mut bits = 4usize;
            while n.bits() >= bits as u64
                && !(n.is_negative() && n == &-(BigInt::from(1) << (bits - 1)))
            {
                bits += 4;
            }
            let u = if n.is_negative() {
                n + (BigInt::from(1) << bits)
            } else {
                n.clone()
            };
            return Text(format!("0x{:0width$x}", u, width = bits / 4));
        }
        let normalized: Vec<_> = args
            .iter()
            .map(|v| {
                if let Int(n) = v {
                    Num(n.to_f64().unwrap())
                } else {
                    v.clone()
                }
            })
            .collect();
        match (k, normalized.as_slice()) {
            ("wait", [Num(t)]) => Run(Delay((t * 1000.) as u64)),
            ("enum", a) if a.is_empty() || a.iter().any(|v| !matches!(v, Text(_))) => Undefined,
            ("is_child_of", [Node(j)]) => Bool(self.nodes[*j].parent == Some(i)),
            ("is_parent_of", [Node(j)]) => Bool(self.nodes[i].parent == Some(*j)),
            ("is_sibling_of", [Node(j)]) => Bool(self.nodes[i].parent == self.nodes[*j].parent),
            ("is_ancestor_of", [Node(j)]) => Bool(self.ancestors(*j).any(|p| p == i)),

            ("enum", _) => Names(
                args.iter()
                    .filter_map(|v| {
                        if let Text(s) = v {
                            Some(s.clone())
                        } else {
                            None
                        }
                    })
                    .collect(),
            ),
            ("child_at_index", [Num(n)]) if *n >= 0. => self.nodes[i]
                .children
                .get(n.round_ties_even() as usize)
                .copied()
                .map_or(Undefined, Node),
            ("is_descendent_of", [Node(p)]) => Bool(self.ancestors(i).any(|a| a == *p)),
            ("win32_has_window_property", [Text(key)]) => self.get(i, key),
            ("client_x_to_screen", [Num(x)]) => self.get(i, "client_x").binary("+", Num(*x)),
            ("client_y_to_screen", [Num(y)]) => self.get(i, "client_y").binary("+", Num(*y)),
            ("assign", [Text(key), _]) => Run(Assign(i, key.clone(), Box::new(args[1].clone()))),
            ("send_message", [Num(m), Num(w), Num(l)]) => {
                Run(Message(i, *m as u32, *w as usize, *l as isize))
            }
            ("adjust_scrollbars", [a, b]) => {
                let index = |v: &Value| if let Node(i) = v { Some(*i) } else { None };
                match (index(a), index(b)) {
                    (None, None) => Undefined,
                    (h, v) => Run(Scroll(h, v)),
                }
            }
            ("adjust_value", [Num(n)]) => Run(Adjust(i, *n)),
            ("repeat_action", [Run(r), a, rest @ ..]) => {
                let Some(delay) = a.number().filter(|n| *n > 0.) else {
                    return Run(r.clone());
                };
                let period = rest
                    .first()
                    .and_then(Value::number)
                    .filter(|n| *n > 0.)
                    .unwrap_or(delay);
                Run(Repeat(Box::new(r.clone()), delay as u32, period as u32))
            }
            ("radial_deadzone", [Run(r), Num(d)]) => Run(Deadzone(Box::new(r.clone()), *d)),
            ("map_directions", [_, _, _, _]) => Run(Directions(
                args.iter().cloned().map(Value::routine).collect(),
            )),
            ("wrap_current_view_action", [Run(r), ..]) => Run(CurrentView(Box::new(r.clone()))),
            ("on_release", [Run(r), ..]) => Run(Release(Box::new(r.clone()))),
            _ => self
                .providers
                .iter()
                .map(|p| p.apply(i, k, args))
                .find(|v| v != &Undefined)
                .unwrap_or(Undefined),
        }
    }
    // Read a node's previous declarations while evaluating it. This also
    // handles forward references and rules which intentionally retain a value.
    pub fn evaluate(&mut self, rules: &Rules, selected: Option<usize>) {
        self.selected = selected;
        // Iterate to quiescence, allowing a forward chain through every node
        // and declaration. Malformed cyclic rules must not hang the helper.
        for _ in 0..(self.nodes.len() + rules.rules.len() + 1) * 2 {
            let mut changed = false;
            for i in 0..self.nodes.len() {
                if self.nodes[i].removed {
                    continue;
                }
                let mut next = Properties::new();
                // Nothing a rule reads changes until this node's rules are done.
                let mut judged = vec![None; rules.blocks.len()];
                for rule in &rules.rules {
                    if rule
                        .declarations
                        .iter()
                        .all(|(k, _)| k != "stop" && next.contains_key(k))
                        || !self.holds(i, rules, rule.block, &mut judged)
                    {
                        continue;
                    }
                    let mut stop = false;
                    for (k, expr) in &rule.declarations {
                        if k != "stop" && next.contains_key(k) {
                            continue;
                        }
                        let v = self.eval(i, expr);
                        stop |= k == "stop" && v.truth();
                        next.insert(k.clone(), v);
                    }
                    if stop {
                        break;
                    }
                }
                if self.nodes[i].declarations != next {
                    self.nodes[i].declarations = next;
                    changed = true
                }
            }
            if !changed && !self.sync_virtual() {
                break;
            }
        }
    }
    fn holds(&self, i: usize, rules: &Rules, block: usize, judged: &mut [Option<bool>]) -> bool {
        if let Some(known) = judged[block] {
            return known;
        }
        let Block { parent, own } = &rules.blocks[block];
        let holds = parent.is_none_or(|parent| self.holds(i, rules, parent, judged))
            && self.eval(i, own).truth();
        judged[block] = Some(holds);
        holds
    }
    pub fn gamepad_owned(&self) -> bool {
        self.nodes[0].children.iter().any(|&i| {
            self.get(i, "active").truth() && self.get(i, "application_supports_gamepad").truth()
        })
    }
    pub fn matches(&self, i: usize, condition: &Predicate) -> bool {
        self.eval(i, &condition.0).truth()
    }
    pub fn find(&self, identity: &str) -> Option<usize> {
        // The selected node is asked for most, on every pass.
        self.selected
            .into_iter()
            .chain(0..self.nodes.len())
            .find(|&i| !self.nodes[i].removed && self.identity(i) == identity)
    }
    pub fn identity(&self, i: usize) -> String {
        if let Text(id) = self.get(i, "hwnd_id") {
            return id;
        }
        let Some(p) = self.nodes[i].parent else {
            return String::new();
        };
        format!(
            "{}/{:?}:{:?}:{}",
            self.identity(p),
            self.get(i, "role"),
            self.get(i, "name"),
            self.nodes[i].index
        )
    }
    pub fn rect(&self, i: usize) -> Rect {
        if let Some(r) = self.bounds(i, "target") {
            return r;
        }
        let number = |k, default| self.get(i, k).number().map_or(default, |n| n as i32);
        let r = self.nodes[i].rect;
        Rect {
            x: number("target_x", r.x),
            y: number("target_y", r.y),
            width: number("target_width", r.width),
            height: number("target_height", r.height),
        }
    }
}
mod navigation;
