// Adapted from Xalia UiMain, Copyright (c) 2022 Esme Povirk.
// MIT license and permission notice in ../LICENSE-Xalia.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Command {
    Up,
    Down,
    Left,
    Right,
    Activate,
    Back,
    NextSection,
    PreviousSection,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    Window {
        hwnd: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        client: Option<Rect>,
        title: String,
        width: i32,
        height: i32,
    },
    Hello {
        helper: String,
        build: String,
    },
    Highlight {
        boxes: Vec<Highlight>,
    },
    Log {
        line: String,
    },
}

pub mod input;
pub mod provider;
pub mod ui;
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Highlight {
    pub kind: String,
    pub rect: Rect,
}
pub mod dom;
pub mod gudl;
pub mod protocol;
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Action {
    Invoke,
    Toggle,
    Select,
    ExpandCollapse,
    Collapse,
    Default,
    Click,
    Focus,
}

#[derive(Debug, Default)]
pub struct Element {
    pub role: String,
    pub name: String,
    pub rect: Rect,
    pub focusable: bool,
    pub enabled: bool,
    pub visible: bool,
    pub selected: bool,
    pub focused: bool,
    pub actions: Vec<Action>,
}

// Rotate the requested direction onto positive x. Widen before computing
// edges and doubled centres, including for monitors left of the origin.
#[derive(Clone, Copy)]
struct Bounds(i64, i64, i64, i64);
impl Bounds {
    fn new(rect: Rect, d: Command) -> Self {
        let [x, y, w, h] = [rect.x, rect.y, rect.width, rect.height].map(i64::from);
        match d {
            Command::Left => Self(-x - w, y, w, h),
            Command::Up => Self(-y - h, x, h, w),
            Command::Down => Self(y, x, h, w),
            _ => Self(x, y, w, h),
        }
    }
    fn cross(self) -> i64 {
        self.1 * 2 + self.3
    }
    fn relation(self, b: Self) -> (i64, i64) {
        let Self(x, y, w, h) = self;
        let sx = (x + w).min(b.0 + b.2) - x.max(b.0);
        let sy = (y + h).min(b.1 + b.3) - y.max(b.1);
        if sx >= 0 && sy >= 0 {
            let dx = 2 * x + w - 2 * b.0 - b.2;
            let dy = self.cross() - b.cross();
            let (ax, ay) = (dx.abs() - sx, dy.abs() - sy);
            return (
                if ax < ay { 0 } else { dx.signum() },
                if ay < ax { 0 } else { dy.signum() },
            );
        }
        let side = |a, len, c, size| {
            if a >= c + size {
                1
            } else if a + len <= c {
                -1
            } else {
                0
            }
        };
        (side(x, w, b.0, b.2), side(y, h, b.1, b.3))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn menu() -> Vec<Element> {
        [
            ("Play", 0, 0),
            ("Options", 0, 40),
            ("Exit", 0, 80),
            ("Apply", 0, 130),
            ("Cancel", 110, 130),
        ]
        .into_iter()
        .map(|(name, x, y)| Element {
            name: name.into(),
            rect: Rect {
                x,
                y,
                width: 100,
                height: 30,
            },
            enabled: true,
            visible: true,
            actions: vec![Action::Click],
            ..Default::default()
        })
        .collect()
    }
    #[test]
    fn list_and_row() {
        use Command::*;
        let mut dom = dom::Dom::default();
        for item in menu() {
            dom.add(0, &item);
        }
        let rules=gudl::parse("child{targetable:enabled and visible;target_x:x;target_y:y;target_width:width;target_height:height;}").unwrap();
        let navigate = |dom: &mut dom::Dom, i: usize, d| {
            dom.evaluate(&rules, Some(i + 1));
            dom.target(Rect::default(), None, Some(d)).unwrap().0 - 1
        };
        for (i, d, j) in [
            (0, Down, 1),
            (1, Up, 0),
            (2, Down, 3),
            (3, Right, 4),
            (4, Left, 3),
            (4, Up, 2),
            (0, Right, 0),
            (0, PreviousSection, 4),
            (4, NextSection, 0),
        ] {
            assert_eq!(navigate(&mut dom, i, d), j);
        }
        dom.set(2, "enabled", dom::Value::Bool(false));
        dom.set(3, "visible", dom::Value::Bool(false));
        assert_eq!(navigate(&mut dom, 0, Down), 3);
        dom.set(2, "enabled", dom::Value::Bool(true));
        dom.set(2, "y", dom::Value::Num(24.));
        assert_eq!(navigate(&mut dom, 0, Down), 1);
    }
}
