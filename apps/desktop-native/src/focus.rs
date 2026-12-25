//! Directional focus for controller and keyboard. Views describe their focusable items (a stable key,
//! a box, a group) and `Focus` picks the next item; nothing here knows about iced widgets.
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// A press this soon after something else came up was meant for what was there before.
const UNREAD: Duration = Duration::from_millis(400);

/// Whether what came up at `since` is too new at `now` to be answered.
pub fn unread(since: Option<Instant>, now: Instant) -> bool {
    since.is_some_and(|since| now.saturating_duration_since(since) < UNREAD)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Direction {
    Up,
    Down,
    Left,
    Right,
}

impl Direction {
    fn vertical(self) -> bool {
        matches!(self, Direction::Up | Direction::Down)
    }
    fn forward(self) -> bool {
        matches!(self, Direction::Down | Direction::Right)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Rect {
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    pub const fn new(left: f32, top: f32, width: f32, height: f32) -> Self {
        Self {
            left,
            top,
            width,
            height,
        }
    }
    fn center(&self) -> (f32, f32) {
        (self.left + self.width / 2.0, self.top + self.height / 2.0)
    }
}

/// How a group moves inside itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Layout {
    #[default]
    Grid,
    List,
    Row,
    /// A row that goes on in a second line when it does not fit: Left and Right walk all of
    /// it, Up and Down go between the lines.
    Wrap,
    Free,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FocusGroup {
    pub rect: Rect,
    /// Position in layout order: the group's declared order, then first appearance.
    pub order: f32,
    pub layout: Layout,
    /// Item to enter on: the group's memory or its current item.
    pub entry: Option<usize>,
}

/// The nearest item in `direction` from `current`, or `current` when nothing lies that way.
pub fn directional_target(
    rects: &[Rect],
    current: Option<usize>,
    direction: Direction,
) -> Option<usize> {
    if rects.is_empty() {
        return None;
    }
    let Some(current) = current else {
        return Some(0);
    };
    let (ax, ay) = rects[current].center();
    let mut best = current;
    let mut score = f32::INFINITY;
    for (i, b) in rects.iter().enumerate() {
        if i == current {
            continue;
        }
        let (bx, by) = b.center();
        let (dx, dy) = (bx - ax, by - ay);
        let primary = match direction {
            Direction::Left => -dx,
            Direction::Right => dx,
            Direction::Up => -dy,
            Direction::Down => dy,
        };
        let secondary = if direction.vertical() {
            dx.abs()
        } else {
            dy.abs()
        };
        if primary > 2.0 {
            let s = primary + secondary * 3.0;
            if s < score {
                score = s;
                best = i;
            }
        }
    }
    Some(best)
}

fn union(rects: impl Iterator<Item = Rect>) -> Rect {
    let (mut left, mut top, mut right, mut bottom) = (
        f32::INFINITY,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::NEG_INFINITY,
    );
    for r in rects {
        left = left.min(r.left);
        top = top.min(r.top);
        right = right.max(r.left + r.width);
        bottom = bottom.max(r.top + r.height);
    }
    Rect::new(left, top, right - left, bottom - top)
}

/// Rows of a grid: items whose centre lies inside the first item's height share a row.
fn grid_rows(rects: &[Rect], members: &[usize]) -> Vec<Vec<usize>> {
    let mut sorted = members.to_vec();
    sorted.sort_by(|a, b| rects[*a].top.total_cmp(&rects[*b].top));
    let mut rows: Vec<Vec<usize>> = Vec::new();
    for i in sorted {
        match rows.last_mut() {
            Some(row) if rects[i].center().1 < rects[row[0]].top + rects[row[0]].height => {
                row.push(i)
            }
            _ => rows.push(vec![i]),
        }
    }
    for row in &mut rows {
        row.sort_by(|a, b| rects[*a].left.total_cmp(&rects[*b].left));
    }
    rows
}

fn step(list: &[usize], at: usize, forward: bool) -> Option<usize> {
    let next = if forward {
        at.checked_add(1)?
    } else {
        at.checked_sub(1)?
    };
    list.get(next).copied()
}

fn within_group(
    rects: &[Rect],
    members: &[usize],
    layout: Layout,
    current: usize,
    direction: Direction,
) -> Option<usize> {
    let at = members.iter().position(|m| *m == current)?;
    match layout {
        Layout::Free => {
            let local: Vec<Rect> = members.iter().map(|i| rects[*i]).collect();
            let found = members[directional_target(&local, Some(at), direction)?];
            (found != current).then_some(found)
        }
        Layout::List | Layout::Row => {
            if direction.vertical() != (layout == Layout::List) {
                return None;
            }
            step(members, at, direction.forward())
        }
        Layout::Wrap if !direction.vertical() => step(members, at, direction.forward()),
        Layout::Grid | Layout::Wrap => {
            let rows = grid_rows(rects, members);
            let r = rows.iter().position(|row| row.contains(&current))?;
            if !direction.vertical() {
                let c = rows[r].iter().position(|i| *i == current)?;
                return step(&rows[r], c, direction.forward());
            }
            let next = rows.get(if direction.forward() {
                r + 1
            } else {
                r.checked_sub(1)?
            })?;
            let x = rects[current].center().0;
            next.iter().copied().min_by(|a, b| {
                (rects[*a].center().0 - x)
                    .abs()
                    .total_cmp(&(rects[*b].center().0 - x).abs())
            })
        }
    }
}

/// True when `to` lies wholly past `from`'s edge in that direction.
fn beyond(from: &Rect, to: &Rect, direction: Direction) -> bool {
    let slack = 8.0;
    match direction {
        Direction::Down => to.top >= from.top + from.height - slack,
        Direction::Up => to.top + to.height <= from.top + slack,
        Direction::Right => to.left >= from.left + from.width - slack,
        Direction::Left => to.left + to.width <= from.left + slack,
    }
}

/// Group-based target: move inside the current item's group first; at the
/// group's edge cross to the adjacent group in that direction, chosen by layout order, and
/// enter it on its memory, its current item, or the item nearest the one being left.
pub fn group_target(
    rects: &[Rect],
    group_of: &[usize],
    groups: &[FocusGroup],
    current: Option<usize>,
    direction: Direction,
) -> Option<usize> {
    if rects.is_empty() {
        return None;
    }
    let members =
        |g: usize| -> Vec<usize> { (0..rects.len()).filter(|i| group_of[*i] == g).collect() };
    let Some(current) = current else {
        let first = (0..groups.len())
            .filter(|g| !members(*g).is_empty())
            .min_by(|a, b| groups[*a].order.total_cmp(&groups[*b].order))?;
        return groups[first]
            .entry
            .or_else(|| members(first).first().copied());
    };
    let g = group_of[current];
    if let Some(inside) = within_group(rects, &members(g), groups[g].layout, current, direction) {
        return Some(inside);
    }
    // A free group spreads across the screen; its edge is the item itself.
    let from = if groups[g].layout == Layout::Free {
        rects[current]
    } else {
        groups[g].rect
    };
    let order = groups[g].order;
    let ahead = |h: usize| {
        if direction.forward() {
            groups[h].order > order
        } else {
            groups[h].order < order
        }
    };
    let target = (0..groups.len())
        .filter(|h| {
            *h != g && !members(*h).is_empty() && beyond(&from, &groups[*h].rect, direction)
        })
        .min_by(|a, b| {
            ahead(*b).cmp(&ahead(*a)).then(
                (groups[*a].order - order)
                    .abs()
                    .total_cmp(&(groups[*b].order - order).abs()),
            )
        })?;
    if let Some(entry) = groups[target].entry {
        return Some(entry);
    }
    let into = members(target);
    // A list entered from the side starts at its top (a new Settings pane opens on row 1).
    if groups[target].layout == Layout::List && !direction.vertical() {
        return into.first().copied();
    }
    let mut candidates = vec![rects[current]];
    candidates.extend(into.iter().map(|i| rects[*i]));
    match directional_target(&candidates, Some(0), direction) {
        Some(near) if near > 0 => Some(into[near - 1]),
        _ => {
            let (x, y) = rects[current].center();
            let distance = |j: usize| {
                let (cx, cy) = rects[j].center();
                (cx - x).hypot(cy - y)
            };
            into.iter()
                .copied()
                .min_by(|a, b| distance(*a).total_cmp(&distance(*b)))
        }
    }
}

/// One focusable control as a view lays it out.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    /// Stable name (the web app's `focusKey`), so a re-rendered screen finds the same control.
    pub key: String,
    pub rect: Rect,
    /// The focus group by name; ungrouped items share one free group.
    pub group: Option<String>,
    /// Back buttons and cover actions: pointer and Tab controls, never directional targets.
    pub skip: bool,
    /// The group's current item (open category, selected tab), entered when it has no memory.
    pub entry: bool,
}

impl Item {
    pub fn new(key: impl Into<String>, rect: Rect) -> Self {
        Self {
            key: key.into(),
            rect,
            group: None,
            skip: false,
            entry: false,
        }
    }
    pub fn in_group(mut self, group: impl Into<String>) -> Self {
        self.group = Some(group.into());
        self
    }
    pub fn skipped(mut self) -> Self {
        self.skip = true;
        self
    }
    pub fn current(mut self) -> Self {
        self.entry = true;
        self
    }
}

/// How a named group lays out; a group without one is a grid at order 0.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct GroupInfo {
    pub layout: Layout,
    pub order: i32,
}

/// The names of a window's rows begin with this.
pub const WINDOW_ROW: &str = "dialog-row-";

/// The focused control and each group's last focused control.
#[derive(Clone, Debug, Default)]
pub struct Focus {
    pub focused: Option<String>,
    /// When the app, not the person, put it there. A confirm waits until that can be seen.
    pub displaced: Option<Instant>,
    /// The app put it there only because the main action could not take it. It goes back once
    /// that can, unless anything else has moved it meanwhile.
    pub stands_in: bool,
    memory: HashMap<String, String>,
}

impl Focus {
    pub fn focus(&mut self, key: impl Into<String>) {
        self.stands_in = false;
        self.focused = Some(key.into());
    }

    /// Forgets the last focus in the rows of a window (`ui::dialog::items`): every window opens
    /// afresh. The page keeps its own.
    pub fn forget_window(&mut self) {
        self.memory
            .retain(|group, _| !group.starts_with(WINDOW_ROW));
    }

    /// Port of `moveFocus`: true when focus moved to another item.
    pub fn move_focus(
        &mut self,
        items: &[Item],
        groups: &HashMap<String, GroupInfo>,
        direction: Direction,
    ) -> bool {
        let items: Vec<&Item> = items.iter().filter(|i| !i.skip).collect();
        let index = self
            .focused
            .as_ref()
            .and_then(|key| items.iter().position(|i| &i.key == key));
        let rects: Vec<Rect> = items.iter().map(|i| i.rect).collect();
        let mut keys: Vec<Option<&str>> = Vec::new();
        let group_of: Vec<usize> = items
            .iter()
            .map(|item| {
                let key = item.group.as_deref();
                if !keys.contains(&key) {
                    keys.push(key);
                }
                keys.iter().position(|k| *k == key).unwrap_or_default()
            })
            .collect();
        if let Some(index) = index
            && let Some(name) = keys[group_of[index]]
        {
            self.memory
                .insert(name.to_owned(), items[index].key.clone());
        }
        let focus_groups: Vec<FocusGroup> = keys
            .iter()
            .enumerate()
            .map(|(g, key)| {
                let members: Vec<usize> = (0..items.len()).filter(|i| group_of[*i] == g).collect();
                let remembered = key
                    .and_then(|name| self.memory.get(name))
                    .and_then(|k| members.iter().copied().find(|i| &items[*i].key == k));
                let info = key
                    .and_then(|name| groups.get(name))
                    .cloned()
                    .unwrap_or_default();
                FocusGroup {
                    rect: union(members.iter().map(|i| rects[*i])),
                    order: info.order as f32 * 1e4 + g as f32,
                    layout: if key.is_none() {
                        Layout::Free
                    } else {
                        info.layout
                    },
                    entry: remembered.or_else(|| members.iter().copied().find(|i| items[*i].entry)),
                }
            })
            .collect();
        let Some(next) = group_target(&rects, &group_of, &focus_groups, index, direction) else {
            return false;
        };
        if let Some(name) = keys[group_of[next]] {
            self.memory.insert(name.to_owned(), items[next].key.clone());
        }
        self.stands_in &= Some(next) == index;
        self.focused = Some(items[next].key.clone());
        Some(next) != index
    }
}

/// Focus memory per screen: each screen remembers its last focused control
/// and gets it back on return. Content that loads later may take focus only while the
/// player has not moved since the screen opened.
#[derive(Clone, Debug, Default)]
pub struct ScreenFocus {
    last: HashMap<String, String>,
    screen: String,
    moved: bool,
}

impl ScreenFocus {
    pub fn screen(&self) -> &str {
        &self.screen
    }
    pub fn open(&mut self, screen: impl Into<String>) {
        self.screen = screen.into();
        self.moved = false;
    }
    pub fn moved(&mut self) {
        self.moved = true;
    }
    pub fn untouched(&self) -> bool {
        !self.moved
    }
    pub fn remember(&mut self, screen: impl Into<String>, key: impl Into<String>) {
        self.last.insert(screen.into(), key.into());
    }
    /// The remembered control of `screen`, if it is still on screen and focusable.
    pub fn recall<'a>(&self, screen: &str, items: &'a [Item]) -> Option<&'a Item> {
        let key = self.last.get(screen)?;
        items
            .iter()
            .find(|i| &i.key == key && !i.skip && i.rect.width > 0.0)
    }
}

/// A stepped control's next value, clamped and rounded like the web app's `steppedValue`.
pub fn stepped_value(value: f64, delta: f64, step: f64, min: f64, max: f64) -> f64 {
    let next = ((value + delta * step) * 1e6).round() / 1e6;
    next.clamp(min, max)
}

#[cfg(test)]
mod tests {
    //! Ported from navigationGroups.test.ts, navigationGrid.test.ts and navigation.test.ts.
    use super::*;
    use Direction::*;

    fn button(key: &str, left: f32, top: f32) -> Item {
        Item::new(key, Rect::new(left, top, 100.0, 40.0))
    }
    fn sized(key: &str, left: f32, top: f32, width: f32, height: f32) -> Item {
        Item::new(key, Rect::new(left, top, width, height))
    }
    fn layouts(entries: &[(&str, Layout, i32)]) -> HashMap<String, GroupInfo> {
        entries
            .iter()
            .map(|(name, layout, order)| {
                (
                    name.to_string(),
                    GroupInfo {
                        layout: *layout,
                        order: *order,
                    },
                )
            })
            .collect()
    }
    fn at(focus: &Focus) -> &str {
        focus.focused.as_deref().unwrap_or("")
    }

    /// A game page: Back (mouse only), an action row, tabs below and a content list.
    fn game_page() -> (Vec<Item>, HashMap<String, GroupInfo>) {
        let items = vec![
            button("back", 0.0, 0.0).skipped(),
            button("play", 0.0, 60.0).in_group("actions"),
            button("more", 120.0, 60.0).in_group("actions"),
            button("favorite", 240.0, 60.0).in_group("actions"),
            button("overview", 0.0, 140.0).in_group("tabs"),
            button("saves", 120.0, 140.0).in_group("tabs"),
            sized("row-1", 0.0, 220.0, 600.0, 40.0).in_group("content"),
            sized("row-2", 0.0, 270.0, 600.0, 40.0).in_group("content"),
        ];
        (items, layouts(&[("content", Layout::List, 0)]))
    }

    #[test]
    fn moves_within_a_group_in_layout_order_before_leaving_it() {
        let (items, groups) = game_page();
        let mut focus = Focus::default();
        focus.focus("play");
        assert!(focus.move_focus(&items, &groups, Right));
        assert_eq!(at(&focus), "more");
        focus.move_focus(&items, &groups, Right);
        assert_eq!(at(&focus), "favorite");
        // The edge of the row: no other group lies to the right, so focus stays.
        assert!(!focus.move_focus(&items, &groups, Right));
        assert_eq!(at(&focus), "favorite");
    }

    #[test]
    fn crosses_to_the_adjacent_group_only_at_its_edge_and_never_lands_on_back() {
        let (items, groups) = game_page();
        let mut focus = Focus::default();
        focus.focus("play");
        // Up from the action row: only Back is above, and Back is skipped.
        assert!(!focus.move_focus(&items, &groups, Up));
        assert_eq!(at(&focus), "play");
        focus.move_focus(&items, &groups, Down);
        assert_eq!(at(&focus), "overview");
        focus.move_focus(&items, &groups, Down);
        assert_eq!(at(&focus), "row-1");
        focus.move_focus(&items, &groups, Down);
        assert_eq!(at(&focus), "row-2");
        // A list group moves by order; Left and Right do not walk inside it.
        assert!(!focus.move_focus(&items, &groups, Left));
        focus.move_focus(&items, &groups, Up);
        focus.move_focus(&items, &groups, Up);
        // Back into the tabs on the tab it left from.
        assert_eq!(at(&focus), "overview");
    }

    #[test]
    fn grid_groups_move_by_rows_and_columns_and_cross_by_layout_order() {
        let items = vec![
            button("search", 300.0, 0.0).in_group("header"),
            button("filters", 420.0, 0.0).in_group("header"),
            sized("g1", 0.0, 100.0, 180.0, 280.0).in_group("games"),
            sized("g2", 200.0, 100.0, 180.0, 280.0).in_group("games"),
            sized("g3", 400.0, 100.0, 180.0, 280.0).in_group("games"),
            sized("g4", 0.0, 400.0, 180.0, 280.0).in_group("games"),
        ];
        let groups = layouts(&[("header", Layout::Grid, 1), ("games", Layout::Grid, 2)]);
        let mut focus = Focus::default();
        focus.focus("g3");
        focus.move_focus(&items, &groups, Down);
        // Row below has only g4: the nearest column in that row.
        assert_eq!(at(&focus), "g4");
        focus.move_focus(&items, &groups, Up);
        assert_eq!(at(&focus), "g1");
        focus.move_focus(&items, &groups, Right);
        assert_eq!(at(&focus), "g2");
        // The top row is the grid's edge: Up crosses to the header group, even from a
        // column the header does not cover.
        focus.focus("g1");
        assert!(focus.move_focus(&items, &groups, Up));
        assert_eq!(at(&focus), "search");
        // Down returns to the tile the grid last held (group memory).
        focus.move_focus(&items, &groups, Down);
        assert_eq!(at(&focus), "g1");
    }

    #[test]
    fn a_side_rail_and_its_pane_cross_left_and_right_and_keep_the_row_each_held() {
        let rail = [
            button("cat-1", 0.0, 0.0).in_group("rail").current(),
            button("cat-2", 0.0, 50.0).in_group("rail"),
        ];
        let pane = [
            sized("row-1", 200.0, 0.0, 400.0, 40.0).in_group("pane"),
            sized("row-2", 200.0, 50.0, 400.0, 40.0).in_group("pane"),
            sized("row-3", 200.0, 100.0, 400.0, 40.0).in_group("pane"),
        ];
        let groups = layouts(&[("rail", Layout::List, 0), ("pane", Layout::List, 0)]);
        let items: Vec<Item> = rail.iter().chain(pane.iter()).cloned().collect();
        let mut focus = Focus::default();
        focus.focus("row-3");
        // Entering a group without memory lands on its current item (the open category).
        focus.move_focus(&items, &groups, Left);
        assert_eq!(at(&focus), "cat-1");
        focus.move_focus(&items, &groups, Down);
        assert_eq!(at(&focus), "cat-2");
        // Down at the end of the rail stays: the pane is beside, not below.
        assert!(!focus.move_focus(&items, &groups, Down));
        focus.move_focus(&items, &groups, Right);
        assert_eq!(at(&focus), "row-3");
        // A new pane (another category) is entered on its first row, not the nearest one.
        // The web app keys memory by the pane element; here a new pane is a new group name.
        let next = [
            sized("new-1", 200.0, 0.0, 400.0, 40.0).in_group("pane-2"),
            sized("new-2", 200.0, 50.0, 400.0, 40.0).in_group("pane-2"),
        ];
        let groups = layouts(&[("rail", Layout::List, 0), ("pane-2", Layout::List, 0)]);
        let items: Vec<Item> = rail.iter().chain(next.iter()).cloned().collect();
        focus.focus("cat-2");
        focus.move_focus(&items, &groups, Right);
        assert_eq!(at(&focus), "new-1");
    }

    #[test]
    fn remembers_focus_per_screen_and_lets_late_content_take_focus_only_while_untouched() {
        let mut screens = ScreenFocus::default();
        let mut items = vec![button("local:a", 0.0, 0.0), button("local:b", 200.0, 0.0)];
        screens.open("Library");
        screens.remember("Library", "local:b");
        screens.open("Devices");
        assert_eq!(
            screens.recall("Library", &items).map(|i| i.key.as_str()),
            Some("local:b")
        );
        assert!(screens.recall("Devices", &items).is_none());
        // Late content: untouched since the screen opened, so it may take focus.
        assert!(screens.untouched());
        screens.moved();
        assert!(!screens.untouched());
        // Opening a screen again resets the player's movement.
        screens.open("Library");
        assert!(screens.untouched());
        // A remembered control that is gone is not recalled.
        items.pop();
        assert!(screens.recall("Library", &items).is_none());
    }

    #[test]
    fn back_buttons_never_receive_directional_focus_even_when_they_are_the_only_target() {
        let items = vec![
            button("back", 0.0, 0.0).skipped(),
            button("play", 0.0, 60.0).in_group("actions"),
        ];
        let groups = HashMap::new();
        let mut focus = Focus::default();
        focus.focus("play");
        assert!(!focus.move_focus(&items, &groups, Up));
        assert!(!focus.move_focus(&items, &groups, Left));
        assert_eq!(at(&focus), "play");
    }

    #[test]
    fn grid_directions_move_between_game_covers_rather_than_their_download_overlays() {
        // The cover's download action is a pointer control (`data-cover-action`).
        let items = vec![
            sized("first", 0.0, 0.0, 180.0, 280.0),
            sized("download", 120.0, 0.0, 36.0, 280.0).skipped(),
            sized("next", 200.0, 0.0, 180.0, 280.0),
        ];
        let mut focus = Focus::default();
        focus.focus("first");
        focus.move_focus(&items, &HashMap::new(), Right);
        assert_eq!(at(&focus), "next");
    }

    #[test]
    fn down_skips_the_selected_cover_download_and_up_returns_to_the_previous_cover() {
        let items = vec![
            sized("card", 0.0, 0.0, 180.0, 280.0),
            sized("download", 0.0, 220.0, 36.0, 36.0).skipped(),
            sized("next", 0.0, 330.0, 180.0, 280.0),
        ];
        let mut focus = Focus::default();
        focus.focus("card");
        focus.move_focus(&items, &HashMap::new(), Down);
        assert_eq!(at(&focus), "next");
        focus.move_focus(&items, &HashMap::new(), Up);
        assert_eq!(at(&focus), "card");
    }

    #[test]
    fn nothing_focused_enters_the_first_group_in_layout_order() {
        let items = vec![
            button("tile", 0.0, 100.0).in_group("games"),
            button("search", 0.0, 0.0).in_group("header"),
        ];
        let groups = layouts(&[("header", Layout::Row, 1), ("games", Layout::Grid, 2)]);
        let mut focus = Focus::default();
        assert!(focus.move_focus(&items, &groups, Down));
        assert_eq!(at(&focus), "search");
        assert!(!Focus::default().move_focus(&[], &groups, Down));
    }

    #[test]
    fn stepped_values_round_and_clamp() {
        assert_eq!(stepped_value(0.1, 1.0, 0.2, 0.0, 1.0), 0.3);
        assert_eq!(stepped_value(0.9, 1.0, 0.2, 0.0, 1.0), 1.0);
        assert_eq!(stepped_value(3.0, -1.0, 5.0, 0.0, f64::INFINITY), 0.0);
    }
}
