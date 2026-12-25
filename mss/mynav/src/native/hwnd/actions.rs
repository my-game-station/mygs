// Adapted from Xalia Win32, Copyright (c) 2022 Esme Povirk. MIT, see ../../../LICENSE-Xalia.
use super::{
    command_thread::Priority,
    nonclient_scroll::Range,
    provider::{Control, Target, Windows},
    remote_process_memory::Remote,
    win32::*,
    *,
};
use mss_mynav::Action;
use windows::Win32::{
    System::Threading::{AttachThreadInput, GetCurrentThreadId},
    UI::Input::KeyboardAndMouse::{EnableWindow, GetFocus, SetFocus},
};

pub(super) fn bar_rect(h: HWND, vertical: bool, control: bool) -> Option<(Rect, u32)> {
    let object = if control {
        OBJID_CLIENT
    } else if vertical {
        OBJID_VSCROLL
    } else {
        OBJID_HSCROLL
    };
    let mut info = SCROLLBARINFO {
        cbSize: size_of::<SCROLLBARINFO>() as u32,
        ..Default::default()
    };
    unsafe { GetScrollBarInfo(h, object, &mut info).ok()? };
    Some((crate::native::rect(info.rcScrollBar), info.rgstate[0]))
}
fn bar(vertical: bool, control: bool) -> SCROLLBAR_CONSTANTS {
    if control {
        SB_CTL
    } else if vertical {
        SB_VERT
    } else {
        SB_HORZ
    }
}
fn range(h: HWND, vertical: bool, control: bool) -> Option<Range> {
    let mut info = SCROLLINFO {
        cbSize: size_of::<SCROLLINFO>() as u32,
        fMask: SIF_PAGE | SIF_POS | SIF_RANGE,
        ..Default::default()
    };
    unsafe { GetScrollInfo(h, bar(vertical, control), &mut info).ok()? };
    let page = i32::try_from(info.nPage).ok()?;
    Some(Range {
        min: info.nMin,
        max: info.nMax.saturating_sub(page).saturating_add(1),
        page,
        pos: info.nPos,
    })
}
pub(super) fn bar_info(p: &mut Props, c: Control, vertical: bool, control: bool) {
    if let Some(range) = range(c.hwnd, vertical, control) {
        let pixels = bar_rect(c.hwnd, vertical, control)
            .map_or(0, |(r, _)| if vertical { r.height } else { r.width });
        let by_item =
            c.kind == ListView && ((c.view == 1 && vertical) || (c.view == 3 && !vertical));
        let inc = if by_item || c.kind == ListBox || pixels <= 0 {
            1
        } else {
            range.increment(pixels, c.dpi)
        };
        range.populate(p, inc)
    }
}
fn focus(h: HWND) -> bool {
    unsafe {
        let own = GetCurrentThreadId();
        let other = GetWindowThreadProcessId(h, None);
        if other == 0 || !AttachThreadInput(own, other, true).as_bool() {
            return false;
        }
        let _ = SetFocus(Some(h));
        let ok = GetFocus() == h;
        let _ = AttachThreadInput(own, other, false);
        ok
    }
}
fn adjust(
    c: Control,
    target: Target,
    vertical: bool,
    delta: f64,
    set_info: bool,
) -> Option<(f64, bool)> {
    let h = c.hwnd;
    if let Target::Bar(_, unit) = target {
        if c.kind == ListBox && vertical {
            let top = query(h, LB_GETTOPINDEX)?;
            let (next, rem) = list_box_scroll::offset(top, query(h, LB_GETCOUNT)?, delta);
            if next != top {
                send(h, LB_SETTOPINDEX, next as usize, 0)?;
            }
            return Some((rem, next != top));
        }
        if c.kind == ListView {
            let by_item = (c.view == 1 && vertical) || (c.view == 3 && !vertical);
            let (pixels, rem) = list_view_scroll::offset(delta, if by_item { unit } else { 1 });
            if pixels != 0 {
                let (x, y) = if vertical { (0, pixels) } else { (pixels, 0) };
                if send(h, LVM_SCROLL, x as usize, y as isize)? == 0 {
                    return None;
                }
            }
            return Some((rem, pixels != 0));
        }
    }
    let track = c.kind == TrackBar;
    let control = matches!(target, Target::Window);
    let range = if track {
        Range {
            min: query(h, TBM_GETRANGEMIN)?,
            max: query(h, TBM_GETRANGEMAX)?,
            pos: query(h, WM_USER)?,
            page: 0,
        }
    } else {
        range(h, vertical, control)?
    };
    let (next, rem) = range.offset(delta, track)?;
    if next == range.pos {
        return Some((rem, false));
    }
    if track {
        send(h, TBM_SETPOS, 1, next as isize)?;
    } else if control || set_info {
        let info = SCROLLINFO {
            cbSize: size_of::<SCROLLINFO>() as u32,
            fMask: SIF_POS,
            nPos: next,
            ..Default::default()
        };
        unsafe {
            SetScrollInfo(h, bar(vertical, control), &info, true);
        }
    }
    let (dest, l) = if control {
        (unsafe { GetAncestor(h, GA_PARENT) }, h.0 as isize)
    } else {
        (h, 0)
    };
    for w in nonclient_scroll::notifications(next) {
        send(dest, if vertical { WM_VSCROLL } else { WM_HSCROLL }, w, l)?;
    }
    Some((rem, true))
}
impl Windows {
    fn valid(&self, c: Control) -> bool {
        unsafe {
            GetForegroundWindow() == self.active
                && (self.active == c.hwnd || IsChild(self.active, c.hwnd).as_bool())
                && pid(c.hwnd) == c.pid
        }
    }
    pub(super) fn execute(&self, d: &Dom, r: &Routine) -> bool {
        use Routine::*;
        let i = match *r {
            Message(i, ..) | Enable(i, _) | Perform(i, _) | Adjust(i, _) => i,
            _ => return false,
        };
        let Some(&(c, target)) = self.nodes.get(&i) else {
            return false;
        };
        let h = c.hwnd;
        if !self.valid(c) && !(matches!(r, Enable(_, true)) && pid(h) == c.pid) {
            return false;
        }
        let ok = match (r.clone(), target) {
            (Message(_, m, w, l), Target::Window) => send(h, m, w, l).is_some(),
            (Enable(_, b), Target::Window) => {
                unsafe {
                    let _ = EnableWindow(h, b);
                }
                true
            }
            (Perform(_, Action::Focus), Target::Window) => {
                let raw = h.0 as usize;
                self.worker
                    .submit(Priority::User, move || focus(HWND(raw as _)))
                    .and_then(|rx| rx.recv().ok())
                    .unwrap_or(false)
            }
            (Perform(_, Action::Click), Target::Window) if c.kind == Button => {
                send(h, BM_CLICK, 0, 0).is_some()
            }
            (Perform(_, Action::Toggle), Target::ListRow(j, _)) => {
                let index = j as usize;
                send(h, LVM_GETITEMSTATE, index, 0xf000)
                    .and_then(|state| Remote::open(h)?.toggle(index, state as i32))
                    .is_some()
            }
            (Perform(_, Action::Select), Target::ListBoxRow(j)) => {
                send(h, LB_SETCURSEL, j as usize, 0).is_some()
            }
            (Perform(_, Action::Select), Target::ListRow(j, _)) => Remote::open(h)
                .and_then(|mut m| m.select(j as usize))
                .is_some(),
            (Perform(_, Action::Select), Target::Tree(id)) => {
                send(h, TVM_SELECTITEM, TVGN_CARET as usize, id as isize).is_some()
            }
            (Perform(_, a @ (Action::ExpandCollapse | Action::Collapse)), Target::Tree(id)) => {
                send(
                    h,
                    TVM_EXPAND,
                    if a == Action::Collapse { 1 } else { 2 },
                    id as isize,
                )
                .is_some()
            }
            (Adjust(_, n), _) => {
                let vertical = match target {
                    Target::Bar(v, _) => v,
                    Target::Window if c.kind == TrackBar => c.style & 2 != 0,
                    Target::Window if c.kind == ScrollBar => c.style & 1 != 0,
                    _ => return false,
                };
                let mut cache = self.remainder.borrow_mut();
                let rem = cache.entry((h.0 as usize, vertical)).or_default();
                let set_info = d.get(i, "win32_use_set_scroll_info").truth();
                // Only an actual move requires new geometry. Accumulating a
                // fractional stick delta must not trigger a snapshot per tick.
                if let Some((next, moved)) = adjust(c, target, vertical, n + *rem, set_info) {
                    *rem = next;
                    if moved {
                        connection::invalidate()
                    }
                }
                // Never fall back to an arrow key on a failed native adjustment.
                return true;
            }
            _ => return false,
        };
        if ok {
            connection::invalidate()
        }
        ok
    }
    pub(super) fn ensure_visible(&self, i: usize) -> bool {
        let Some(&(c, target)) = self.nodes.get(&i) else {
            return false;
        };
        if !self.valid(c) {
            return false;
        }
        let h = c.hwnd;
        match target {
            Target::ListBoxRow(j) => {
                let Some(top) = query(h, LB_GETTOPINDEX) else {
                    return false;
                };
                let Some(height) = query(h, LB_GETITEMHEIGHT).filter(|n| *n > 0) else {
                    return false;
                };
                if let Some(next) =
                    list_box_item::scroll_to(j, top, list_box_item::page(c.client.height, height))
                {
                    send(h, LB_SETTOPINDEX, next as usize, 0);
                }
            }
            Target::ListRow(j, column) => {
                send(h, LVM_ENSUREVISIBLE, j as usize, 1);
                if let Some(r) = column {
                    let x = list_view_scroll::horizontal(c.client, r);
                    if x != 0 {
                        send(h, LVM_SCROLL, x as usize, 0);
                    }
                }
            }
            Target::Tree(id) => {
                send(h, TVM_ENSUREVISIBLE, 0, id as isize);
            }
            _ => return false,
        }
        connection::invalidate();
        true
    }
}
