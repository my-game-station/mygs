// Adapted from Xalia IUiDomProvider, Copyright (c) 2022 Esme Povirk. MIT, see ../LICENSE-Xalia.
use crate::{
    Element,
    dom::{Dom, Routine, Value},
};

/// Single-threaded provider. Node 0 is the desktop. Other indices are stable
/// for this Dom's lifetime only. Keep COM references in the provider.
/// Attach with Dom::attach. Return Undefined to defer to the next provider.
/// Queue OS events and call Dom::evaluate on the owning thread after a batch.
pub trait Provider {
    /// Snapshot children in navigation order. Use Dom::add directly when
    /// combining several accessibility trees or appending on notification.
    fn children(&self, _node: usize) -> Vec<Element> {
        vec![]
    }
    /// Read cached native properties here. A provider that needs other DOM
    /// values can override evaluate and use dom.get.
    fn identifier(&self, _node: usize, _key: &str) -> Value {
        Value::Undefined
    }
    fn evaluate(&self, _dom: &Dom, node: usize, key: &str) -> Value {
        self.identifier(node, key)
    }
    /// Return Method(node, name) from identifier to expose a provider method.
    fn apply(&self, _node: usize, _key: &str, _args: &[Value]) -> Value {
        Value::Undefined
    }
    /// Fallback after declarations and assignments.
    fn late(&self, _node: usize, _key: &str) -> Value {
        Value::Undefined
    }
    /// Late aliases can depend on declarations such as recurse.
    fn evaluate_late(&self, _dom: &Dom, node: usize, key: &str) -> Value {
        self.late(node, key)
    }
    fn clickable_point(&self, _node: usize) -> Option<(i32, i32)> {
        None
    }
    fn scroll_to(&self, _node: usize) -> bool {
        false
    }
    /// Terminal routine, including offset adjustments. Return true on success.
    fn perform(&self, _dom: &Dom, _routine: &Routine) -> bool {
        false
    }
}
