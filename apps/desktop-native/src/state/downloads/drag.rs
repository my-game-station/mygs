//! The drag preview changes only local slots. A drop is a single jobs.reorder.
use super::*;

#[derive(Debug, Clone)]
pub struct Drag {
    pub id: String,
    order: Vec<String>,
    pub moved: bool,
}

impl Downloads {
    pub(super) fn local_order(&self) -> Vec<String> {
        self.groups()
            .queued
            .into_iter()
            .filter(|j| j.host_id.is_none())
            .map(|j| j.id)
            .collect()
    }
    pub fn begin_drag(&mut self, id: String) {
        let order = self.local_order();
        if self.acting == 0 && order.len() > 1 && order.contains(&id) {
            self.reorder_motion
                .begin(order.iter().position(|row| row == &id).unwrap());
            self.drag = Some(Drag {
                id,
                order,
                moved: false,
            });
        }
    }
    #[cfg(test)]
    pub fn drag_over(&mut self, target: &str) {
        self.drag_over_at(target, std::time::Instant::now(), false);
    }
    pub fn drag_over_at(&mut self, target: &str, now: std::time::Instant, reduced: bool) {
        let Some(Drag { id, order, moved }) = &mut self.drag else {
            return;
        };
        let Some(from) = order.iter().position(|j| j == id) else {
            return;
        };
        let Some(to) = order.iter().position(|j| j == target) else {
            return;
        };
        if from == to {
            return;
        }
        *moved = true;
        if !reduced {
            self.reorder_motion.reorder(order, from, to, now, true);
        }
        let row = order.remove(from);
        order.insert(to, row);
    }
    pub fn preview(&self, queued: &mut [Job]) {
        let order = self
            .drag
            .as_ref()
            .map(|drag| &drag.order)
            .or(self.pending_reorder.as_ref());
        let Some(order) = order else { return };
        let mut local: HashMap<_, _> = queued
            .iter()
            .filter(|j| j.host_id.is_none())
            .map(|j| (j.id.clone(), j.clone()))
            .collect();
        let mut sorted: Vec<_> = order.iter().filter_map(|id| local.remove(id)).collect();
        sorted.extend(queued.iter().filter_map(|row| local.remove(&row.id)));
        for (row, job) in queued
            .iter_mut()
            .filter(|j| j.host_id.is_none())
            .zip(sorted)
        {
            *row = job;
        }
    }
    #[cfg(test)]
    pub fn drop_drag(&mut self, cancel: bool) -> Vec<Request> {
        self.drop_drag_at(cancel, None)
    }

    pub fn drop_drag_at(
        &mut self,
        cancel: bool,
        motion_at: Option<std::time::Instant>,
    ) -> Vec<Request> {
        let Some(Drag { id, order, .. }) = self.drag.take() else {
            return vec![];
        };
        let current = self.local_order();
        let valid = !cancel
            && self.acting == 0
            && current != order
            && current.len() == order.len()
            && current.iter().all(|j| order.contains(j));
        if let Some(at) = motion_at {
            let dest = if valid { &order } else { &current };
            self.reorder_motion.settle(&id, &order, dest, at);
        } else {
            self.reorder_motion.clear();
        }
        if !valid {
            return vec![];
        }
        let Some(index) = order.iter().position(|j| j == &id) else {
            return vec![];
        };
        let payload = json!({"id":id,"before":order.get(index+1)});
        self.pending_reorder = Some(order);
        self.acting += 1;
        vec![Request {
            then: Then::Acted,
            op: "jobs.reorder",
            payload,
        }]
    }
}

#[test]
fn pressing_a_row_does_not_paint_a_reorder_before_motion() {
    let mut d = Downloads {
        drag: Some(Drag {
            id: "a".into(),
            order: vec!["a".into(), "b".into()],
            moved: false,
        }),
        ..Default::default()
    };
    d.drag_over("a");
    assert!(!d.drag.as_ref().unwrap().moved);
    d.drag_over("b");
    assert!(d.drag.as_ref().unwrap().moved);
    assert!(d.drop_drag(true).is_empty());
}
