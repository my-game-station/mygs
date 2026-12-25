// Adapted from Xalia UiMain, Copyright (c) 2022 Esme Povirk. MIT, see ../../LICENSE-Xalia.
use super::*;
use crate::{Bounds, Command::*};
impl Dom {
    pub fn bounds(&self, i: usize, prefix: &str) -> Option<Rect> {
        let get = |k: &str| {
            self.get(i, &format!("{prefix}_{k}"))
                .number()
                .map(|n| n.round_ties_even() as i32)
        };
        Some(Rect {
            x: get("x")?,
            y: get("y")?,
            width: get("width")?,
            height: get("height")?,
        })
    }
    pub fn can_target(&self, i: usize) -> bool {
        if !self.get(i, "targetable").truth() {
            return false;
        }
        let Some(r) = self.bounds(i, "target") else {
            return false;
        };
        self.ancestors(i)
            .filter_map(|p| self.bounds(p, "scroll_view"))
            .all(|a| {
                a.x.saturating_add(a.width) >= r.x
                    && a.y.saturating_add(a.height) >= r.y
                    && r.x.saturating_add(r.width) >= a.x
                    && r.y.saturating_add(r.height) >= a.y
            })
    }
    fn path(&self, i: usize) -> Vec<usize> {
        let mut path: Vec<_> = std::iter::once(i).chain(self.ancestors(i)).collect();
        path.reverse();
        path
    }
    pub fn target(
        &self,
        bounds: Rect,
        previous: Option<Rect>,
        cmd: Option<Command>,
    ) -> Option<(usize, Rect)> {
        if self.gamepad_owned() {
            return None;
        }
        let mut ids: Vec<_> = (1..self.nodes.len())
            .filter(|&i| self.can_target(i))
            .collect();
        let relative = |i| {
            let r = self.rect(i);
            Rect {
                x: r.x.saturating_sub(bounds.x),
                y: r.y.saturating_sub(bounds.y),
                ..r
            }
        };
        let priority = |i, k| self.get(i, k).number().unwrap_or_default();
        let current = self
            .selected
            .filter(|i| ids.contains(i))
            .or_else(|| ids.iter().copied().find(|&i| Some(relative(i)) == previous))
            .or_else(|| {
                ids.iter().copied().min_by(|&a, &b| {
                    priority(b, "target_priority_important")
                        .total_cmp(&priority(a, "target_priority_important"))
                        .then_with(|| {
                            self.history
                                .get(&self.identity(b))
                                .cmp(&self.history.get(&self.identity(a)))
                        })
                        .then_with(|| {
                            priority(b, "target_priority")
                                .total_cmp(&priority(a, "target_priority"))
                        })
                        .then_with(|| {
                            let mut x = self.path(a);
                            let mut y = self.path(b);
                            x.push(usize::MAX);
                            y.push(usize::MAX);
                            x.cmp(&y)
                        })
                })
            })?;
        let mut chosen = current;
        match cmd {
            Some(d @ (PreviousSection | NextSection)) => {
                let mut pos = HashMap::new();
                for &i in &ids {
                    let r = self.rect(i);
                    for j in self.path(i) {
                        let p = pos.entry(j).or_insert((r.y, r.x));
                        p.0 = p.0.min(r.y);
                        p.1 = p.1.min(r.x);
                    }
                }
                ids.sort_by_cached_key(|&i| {
                    self.path(i)
                        .into_iter()
                        .map(|j| (pos[&j], j))
                        .collect::<Vec<_>>()
                });
                let k = ids.iter().position(|&i| i == current)?;
                chosen = ids[(k + if d == NextSection { 1 } else { ids.len() - 1 }) % ids.len()];
            }
            Some(d @ (Up | Down | Left | Right)) => {
                let from = Bounds::new(self.rect(current), d);
                let mut best: Option<(Bounds, i64)> = None;
                for i in ids {
                    if i == current {
                        continue;
                    }
                    let to = Bounds::new(self.rect(i), d);
                    let (dx, dy) = from.relation(to);
                    let axis = |n, neg, pos| {
                        let a = self.get(i, &format!("target_{neg}_candidate"));
                        let b = self.get(i, &format!("target_{pos}_candidate"));
                        if a.truth() {
                            1
                        } else if b.truth() {
                            -1
                        } else if n > 0 && a != Undefined || n < 0 && b != Undefined {
                            0
                        } else {
                            n
                        }
                    };
                    let (a, b, c, e) = match d {
                        Left => ("right", "left", "up", "down"),
                        Up => ("down", "up", "left", "right"),
                        Down => ("up", "down", "left", "right"),
                        _ => ("left", "right", "up", "down"),
                    };
                    if axis(dx, a, b) >= 0 || matches!(d, Left | Right) && axis(dy, c, e) != 0 {
                        continue;
                    }
                    let offset = (from.cross() - to.cross()).abs();
                    if let Some((prior, distance)) = best {
                        let order = prior.relation(to).0;
                        if order < 0 || order == 0 && offset > distance {
                            continue;
                        }
                    }
                    chosen = i;
                    best = Some((to, offset));
                }
            }
            _ => {}
        }
        Some((chosen, relative(chosen)))
    }
    pub fn scroll_into_view(&self, i: usize) -> Option<(Routine, i16, i16)> {
        if self.providers.iter().any(|p| p.scroll_to(i)) {
            return None;
        }
        let r = self.rect(i);
        for p in self.ancestors(i) {
            if [self.get(p, "hscroll"), self.get(p, "vscroll")].contains(&Node(i)) {
                continue;
            }
            if let (Some(m), Some(v), Run(routine)) = (
                self.get(p, "scroll_target_margin").number(),
                self.bounds(p, "scroll_view"),
                self.get(p, "scroll_view_action"),
            ) {
                let offset = |x: i32, w: i32, a: i32, b: i32| {
                    let start = x as i64 - a as i64 - m as i64;
                    let size = w as i64 + 2 * m as i64;
                    if size > b as i64 {
                        0
                    } else {
                        (start - start.clamp(0, b as i64 - size)) as i16
                    }
                };
                return Some((
                    routine,
                    offset(r.x, r.width, v.x, v.width),
                    offset(r.y, r.height, v.y, v.height),
                ));
            }
        }
        None
    }
}
