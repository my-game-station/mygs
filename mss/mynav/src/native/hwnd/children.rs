// Adapted from Xalia Win32, Copyright (c) 2022 Esme Povirk. MIT, see ../../../LICENSE-Xalia.
use super::{
    provider::{Control, Defaults, Target, Windows},
    remote_process_memory::{Layout, Remote},
    win32::*,
    *,
};
use mss_mynav::{Action, Element, gudl::Rules};
use std::{collections::HashSet, rc::Rc};

const LIMIT: i32 = 2048;
impl Windows {
    pub fn expand(&mut self, d: &mut Dom, rules: &Rules) {
        let mut controls: Vec<_> = self.nodes.iter().map(|(&i, &(c, _))| (i, c)).collect();
        controls.sort_by_key(|(i, _)| *i);
        d.attach(Rc::new(Defaults(controls.iter().copied().collect())));
        if !controls.iter().any(|(_, c)| {
            matches!(
                c.kind,
                ListView | ListBox | Header | UpDown | TreeView | Tab
            ) || c.style & (WS_VSCROLL.0 | WS_HSCROLL.0) != 0
        }) {
            return;
        }
        // Let explicit GUDL recursion choices (including virtual and MSAA) win.
        d.evaluate(rules, None);
        for (i, c) in controls {
            if self.nodes.len() >= 4096 {
                break;
            }
            let method = d.get(i, "recurse_method");
            let full = method == Text("win32_list".into()) || method == Text("win32_tree".into());
            let mut unit = 1;
            match (c.kind, method) {
                (ListBox, Text(ref m)) if m == "win32_list_visible" || m == "win32_list" => {
                    self.list_box(d, i, c, full)
                }
                (Tab, Text(ref m)) if m == "win32_tab" => self.tabs(d, i, c),
                (Header, Text(ref m)) if m == "win32_header" => self.header(d, i, c),
                (TreeView, Text(ref m)) if m == "win32_tree" || m == "win32_tree_visible" => {
                    self.tree(d, i, c, full)
                }
                (ListView, Text(ref m)) if m == "win32_list_visible" || m == "win32_list" => {
                    unit = self.list_view(d, i, c, full)
                }
                (UpDown, Text(ref m)) if m == "win32_updown_button" => {
                    for j in 0..2 {
                        let r = up_down_button::bounds(c.client, c.style & 64 != 0, j != 0);
                        let n = self.child(d, i, c, Target::Item, j, r);
                        up_down_button::populate(&mut Props::new(d, n), r);
                    }
                }
                _ => (),
            }
            if d.get(i, "win32_use_nonclient").truth() {
                for (vertical, mask) in [(true, WS_VSCROLL.0), (false, WS_HSCROLL.0)] {
                    if c.style & mask == 0 {
                        continue;
                    }
                    if let Some((r, state)) = actions::bar_rect(c.hwnd, vertical, false) {
                        let n = self.child(
                            d,
                            i,
                            c,
                            Target::Bar(vertical, unit),
                            if vertical { -5 } else { -6 },
                            r,
                        );
                        let mut p = Props::new(d, n);
                        nonclient::populate(&mut p, vertical, r, state);
                        actions::bar_info(&mut p, c, vertical, false)
                    }
                }
            }
        }
    }
    fn child(
        &mut self,
        d: &mut Dom,
        parent: usize,
        c: Control,
        target: Target,
        id: i32,
        r: Rect,
    ) -> usize {
        // Reuse an accessible child when it describes the same native item.
        let existing = d.children(parent).iter().copied().find(|&j| {
            !self.nodes.contains_key(&j)
                && (d.get(j, "is_msaa_element").truth() || d.get(j, "is_uia_element").truth())
                && d.rect(j) == r
        });
        let n = existing.unwrap_or_else(|| {
            d.add(
                parent,
                &Element {
                    rect: r,
                    visible: true,
                    enabled: true,
                    ..Default::default()
                },
            )
        });
        self.nodes.insert(n, (c, target));
        let owner = self.by_handle[&(c.hwnd.0 as usize)];
        let mut p = Props::new(d, n);
        let key = match target {
            Target::Tree(h) => format!("tree-{h}"),
            _ => id.to_string(),
        };
        p.put(
            "hwnd_id",
            Text(format!("{}:{}/{key}", c.pid, c.hwnd.0 as usize)),
        );
        if matches!(target, Target::Bar(..)) {
            msaa_child::inherit(&mut p, owner)
        } else {
            msaa_child::populate(&mut p, owner, id.saturating_add(1))
        }
        n
    }
    fn list_box(&mut self, d: &mut Dom, i: usize, c: Control, full: bool) {
        let Some(height) = query(c.hwnd, LB_GETITEMHEIGHT).filter(|n| *n > 0) else {
            return;
        };
        let top = query(c.hwnd, LB_GETTOPINDEX).unwrap_or(0).max(0);
        let page = list_box_item::page(c.client.height, height);
        let (first, last) = if full {
            (0, c.count)
        } else {
            (top, c.count.min(top.saturating_add(page)))
        };
        let selected = query(c.hwnd, LB_GETCURSEL);
        for j in (first..last).take(LIMIT as usize) {
            let r = list_box_item::bounds(c.client, top, j, height, c.scale);
            let n = self.child(d, i, c, Target::ListBoxRow(j), j, r);
            let mut p = Props::new(d, n);
            list_box_item::populate(&mut p, r);
            p.put("selected", Bool(selected == Some(j)));
            p.put("select", Run(Routine::Perform(n, Action::Select)));
        }
    }
    fn tabs(&mut self, d: &mut Dom, i: usize, c: Control) {
        let Some(mut mem) = Remote::open(c.hwnd) else {
            return;
        };
        let mut rects = Vec::new();
        let selection = query(c.hwnd, TCM_GETCURSEL);
        let outer = d.rect(i);
        for j in 0..c.count.min(LIMIT) {
            let Some(raw) = mem.bounds(TCM_GETITEMRECT, j as usize, 0) else {
                break;
            };
            rects.push(raw);
            let r = item_rects::screen(raw, outer, 1.);
            let name = mem
                .read_item(Layout::Tab, j as usize)
                .map(|v| v.0)
                .unwrap_or_default();
            let n = self.child(d, i, c, Target::Item, j, r);
            let mut p = Props::new(d, n);
            tab_item::populate(&mut p, r, raw, name, selection == Some(j));
        }
        if rects.len() == c.count as usize {
            d.set(i, "win32_item_rects", ItemRects(rects.into()))
        }
    }
    fn header(&mut self, d: &mut Dom, i: usize, c: Control) {
        let Some(mut mem) = Remote::open(c.hwnd) else {
            return;
        };
        for j in 0..c.count.min(LIMIT) {
            let Some(raw) = mem.bounds(HDM_GETITEMRECT, j as usize, 0) else {
                break;
            };
            let r = item_rects::screen(raw, c.client, c.scale);
            let n = self.child(d, i, c, Target::Item, j, r);
            let mut p = Props::new(d, n);
            header_item::populate(&mut p, r);
            if let Some((name, ..)) = mem.read_item(Layout::Header, j as usize) {
                p.put("name", Text(name))
            }
        }
    }
    fn list_view(&mut self, d: &mut Dom, i: usize, c: Control, full: bool) -> i32 {
        let Some(mut mem) = Remote::open(c.hwnd) else {
            return 1;
        };
        let mut columns = vec![];
        if c.view == 1
            && let Some(header) = send(c.hwnd, LVM_GETHEADER, 0, 0).filter(|&v| v != 0)
            && let Some(&n) = self.by_handle.get(&header)
        {
            let hc = self.nodes[&n].0;
            if let Some(mut buf) = Remote::open(hc.hwnd) {
                for j in 0..hc.count.min(256) {
                    let Some(raw) = buf.bounds(HDM_GETITEMRECT, j as usize, 0) else {
                        break;
                    };
                    columns.push(item_rects::screen(raw, hc.client, hc.scale))
                }
            }
        }
        let mut unit = if c.view == 3 {
            query(c.hwnd, LVM_GETCOLUMNWIDTH).unwrap_or(1).max(1)
        } else {
            1
        };
        let (first, count) = if c.view == 1 && !full {
            (
                query(c.hwnd, LVM_GETTOPINDEX).unwrap_or(0).max(0),
                query(c.hwnd, LVM_GETCOUNTPERPAGE)
                    .unwrap_or(0)
                    .saturating_add(1),
            )
        } else {
            (0, c.count)
        };
        for j in first..c.count.min(first.saturating_add(count.min(LIMIT))) {
            if self.nodes.len() >= 4096 {
                break;
            }
            let mut rects = [Rect::default(); 4];
            for (k, r) in rects.iter_mut().enumerate() {
                let Some(raw) = mem.bounds(LVM_GETITEMRECT, j as usize, k) else {
                    return unit;
                };
                if k == 3 && c.view == 1 {
                    unit = raw.height.max(1)
                }
                *r = item_rects::screen(raw, c.client, c.scale);
            }
            let row = rects[3];
            let n = self.child(d, i, c, Target::ListRow(j, None), j, row);
            let mut p = Props::new(d, n);
            list_view_item::populate(&mut p, j, c.view, rects, c.extended & 4 != 0);
            if let Some((name, ..)) = mem.read_item(Layout::List, j as usize) {
                p.put("name", Text(name))
            }
            p.put("select", Run(Routine::Perform(n, Action::Select)));
            if c.view == 1 {
                p.put("recurse_method", Text("win32_listview_cell".into()))
            }
            for (col, &header) in columns.iter().enumerate() {
                let r = list_view_cell::bounds(row, header, col == 0);
                let cell = self.child(d, n, c, Target::ListRow(j, Some(header)), col as i32, r);
                let mut p = Props::new(d, cell);
                p.put(
                    "hwnd_id",
                    Text(format!("{}:{}/row-{j}/{col}", c.pid, c.hwnd.0 as usize)),
                );
                list_view_cell::populate(&mut p, r);
                let click = if col == 0 { row } else { r };
                self.points.insert(
                    cell,
                    (
                        click.x.saturating_add(click.width / 2),
                        click.y.saturating_add(click.height / 2),
                    ),
                );
            }
        }
        unit
    }
    fn tree(&mut self, d: &mut Dom, i: usize, c: Control, full: bool) {
        let Some(mut mem) = Remote::open(c.hwnd) else {
            return;
        };
        let next = |kind: u32, h: usize| {
            send(c.hwnd, TVM_GETNEXTITEM, kind as usize, h as isize).unwrap_or(0)
        };
        let mut stack = vec![(i, next(TVGN_ROOT, 0), 0)];
        let mut seen = HashSet::new();
        while let Some((parent, h, depth)) = stack.pop() {
            if h == 0 || !seen.insert(h) {
                continue;
            }
            if seen.len() > LIMIT as usize || depth > 64 {
                break;
            }
            let Some((name, state, children)) = mem.read_item(Layout::Tree, h) else {
                break;
            };
            let raw = mem.bounds(TVM_GETITEMRECT, 1, h).unwrap_or_default();
            let r = item_rects::screen(raw, c.client, c.scale);
            let n = self.child(d, parent, c, Target::Tree(h), h as i32, r);
            let mut p = Props::new(d, n);
            tree_view_item::populate(&mut p, r, state, children, c.style, c.extended);
            p.put("name", Text(name));
            p.put("select", Run(Routine::Perform(n, Action::Select)));
            if children != 0 {
                p.put("expand", Run(Routine::Perform(n, Action::ExpandCollapse)));
                p.put("collapse", Run(Routine::Perform(n, Action::Collapse)));
            }
            stack.push((parent, next(TVGN_NEXT, h), depth));
            if children != 0 && (full || state & 32 != 0) {
                p.put("recurse_method", Text(recurse(TreeView, full).into()));
                stack.push((n, next(TVGN_CHILD, h), depth + 1));
            }
        }
    }
}
