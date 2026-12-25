// Adapted from Xalia UiaProvider, Copyright (c) 2022 Esme Povirk. MIT, see ../../LICENSE-Xalia.
pub(super) const ROLES: &[&str] = &[
    "button",
    "calendar",
    "check_box",
    "combo_box",
    "edit",
    "hyperlink",
    "image",
    "list_item",
    "list",
    "menu",
    "menu_bar",
    "menu_item",
    "progress_bar",
    "radio_button",
    "scroll_bar",
    "slider",
    "spinner",
    "status_bar",
    "tab",
    "tab_item",
    "text",
    "tool_bar",
    "tool_tip",
    "tree",
    "tree_item",
    "custom",
    "group",
    "thumb",
    "data_grid",
    "data_item",
    "document",
    "split_button",
    "window",
    "pane",
    "header",
    "header_item",
    "table",
    "title_bar",
    "separator",
    "semantic_zoom",
    "app_bar",
];

use mss_mynav::Action;

fn role(id: i32) -> Option<&'static str> {
    ROLES.get(id.checked_sub(50000)? as usize).copied()
}

pub(super) fn names(name: &str) -> Vec<String> {
    let extra: &[&str] = match name {
        "button" => &["push_button", "pushbutton"],
        "tab_item" => &["tabitem", "page_tab", "pagetab"],
        "tab" => &["page_tab_list", "pagetablist"],
        "text" => &["label"],
        "hyperlink" => &["link"],
        "spinner" => &["spin_button", "spinbutton"],
        _ => return super::msaa::names(name),
    };
    std::iter::once(name)
        .chain(extra.iter().copied())
        .map(String::from)
        .collect()
}

// UIA_PATTERN_ID. Value and scrolling use parameterized routines.
fn actions(pattern: i32) -> &'static [Action] {
    use Action::*;
    match pattern {
        10000 => &[Invoke],
        10005 => &[ExpandCollapse, Collapse],
        10010 => &[Select],
        10015 => &[Toggle],
        10018 => &[Default],
        _ => &[],
    }
}

// Explicit MSAA default actions call the accessible object first. A
// successful action must never run again through its bridge.
pub(super) fn dispatch(
    action: Action,
    uia: impl FnOnce() -> bool,
    msaa: impl FnOnce() -> bool,
) -> bool {
    if action == Action::Default {
        return msaa() || uia();
    }
    uia() || msaa()
}

#[cfg(test)]
mod tests {
    #[test]
    fn dispatch_falls_back_only_after_failure() {
        assert!(dispatch(
            Action::Default,
            || panic!("ran UIA twice"),
            || true
        ));
        for a in [
            Action::Invoke,
            Action::Toggle,
            Action::Select,
            Action::Focus,
            Action::Collapse,
            Action::ExpandCollapse,
        ] {
            assert!(dispatch(a, || true, || panic!("duplicate MSAA action")));
            let tried = std::cell::Cell::new(false);
            assert!(dispatch(
                a,
                || {
                    tried.set(true);
                    false
                },
                || tried.get()
            ));
            assert!(!dispatch(a, || false, || false));
        }
    }
    use super::*;
    #[test]
    fn control_ids_are_not_msaa_ids() {
        assert_eq!(role(49999), None);
        assert_eq!(
            names(role(50019).unwrap()),
            ["tab_item", "tabitem", "page_tab", "pagetab"]
        );
        assert_eq!(
            names(role(50016).unwrap()),
            ["spinner", "spin_button", "spinbutton"]
        );
        assert_eq!(role(50028), Some("data_grid"));
        assert_eq!(role(50040), Some("app_bar"));
        assert_eq!(role(50041), None);
    }
    #[test]
    fn only_action_patterns_offer_buttons() {
        use Action::*;
        assert_eq!(actions(10000), [Invoke]);
        assert_eq!(actions(10005), [ExpandCollapse, Collapse]);
        assert_eq!(actions(10010), [Select]);
        assert_eq!(actions(10015), [Toggle]);
        assert_eq!(actions(10018), [Default]);
        assert!(actions(10003).is_empty());
    }
}

fn normalize_id(id: Vec<i32>, hwnd: i32) -> Vec<i32> {
    // UiaAppendRuntimeId identifies a fragment relative to the owning HWND.
    if let [3, tail @ ..] = id.as_slice() {
        [42, hwnd, 4]
            .into_iter()
            .chain(tail.iter().copied())
            .collect()
    } else {
        id
    }
}

// UIA percentages describe the scrollable part of the content. ViewSize
// describes the visible fraction of the whole content.
fn scroll_percent(position: f64, view: f64, size: i32, pixels: i32) -> f64 {
    if pixels == 0
        || size <= 0
        || !position.is_finite()
        || !(0.0..=100.).contains(&position)
        || !(0. < view && view < 100.)
    {
        return -1.;
    }
    (position + 100. * f64::from(pixels) * view / (f64::from(size) * (100. - view))).clamp(0., 100.)
}
fn adjusted(value: f64, delta: f64, min: f64, max: f64) -> Option<f64> {
    ([value, delta, min, max].iter().all(|n| n.is_finite()) && min <= max)
        .then(|| (value + delta).clamp(min, max))
}

use mss_mynav::dom::{Dom, Value::*};
fn control_type(d: &mut Dom, i: usize, id: i32) {
    let value = if let Some(role) = role(id) {
        let aliases = names(role);
        for key in &aliases {
            d.set(i, key, Bool(true));
        }
        Names(aliases)
    } else {
        Int(id.into())
    };
    for k in ["uia_control_type", "role", "control_type"] {
        d.set(i, k, value.clone());
    }
}

#[cfg(test)]
mod values {
    use super::*;
    #[test]
    fn relative_runtime_ids_include_their_owning_window() {
        assert_eq!(normalize_id(vec![3, 2, -1], 99), [42, 99, 4, 2, -1]);
        assert_eq!(normalize_id(vec![42, 12], 99), [42, 12]);
        assert_ne!(normalize_id(vec![3, 1], 99), normalize_id(vec![3, 1], 100));
    }
    #[test]
    fn scroll_percentage_excludes_viewport_and_preserves_untouched_axes() {
        assert_eq!(scroll_percent(10., 20., 100, 40), 20.);
        assert_eq!(scroll_percent(90., 50., 200, 100), 100.);
        assert_eq!(scroll_percent(5., 50., 200, -100), 0.);
        assert_eq!(scroll_percent(30., 20., 100, 0), -1.);
        assert_eq!(scroll_percent(-1., 20., 100, 20), -1.);
        assert_eq!(scroll_percent(0., 100., 100, 20), -1.);
    }
    #[test]
    fn ranges_reject_bad_providers_and_clamp() {
        assert_eq!(adjusted(5., -20., -1., 10.), Some(-1.));
        assert_eq!(adjusted(5., 20., 0., 10.), Some(10.));
        assert_eq!(adjusted(2., 0.25, 0., 3.), Some(2.25));
        assert_eq!(adjusted(2., 0., 3., 0.), None);
        assert_eq!(adjusted(f64::NAN, 1., 0., 10.), None);
    }
    #[test]
    fn aliases_include_gudl_tab_names_and_numeric_unknowns() {
        let mut d = Dom::default();
        control_type(&mut d, 0, 50019);
        assert_eq!(d.get(0, "page_tab"), Bool(true));
        assert_eq!(d.get(0, "role"), d.get(0, "uia_control_type"));
        control_type(&mut d, 0, 50999);
        assert_eq!(d.get(0, "uia_control_type"), Int(50999.into()));
    }
}

#[cfg(windows)]
pub(super) use com::Control;
#[cfg(windows)]
mod com {
    use crate::native::{
        providers::{Handles, Snapshot},
        *,
    };
    use mss_mynav::{Action, Element, dom::Value::*};
    use std::collections::HashSet;
    use windows::{
        Win32::System::Ole::*,
        core::{BSTR, HSTRING, Interface},
    };

    // Wine may implement GetCurrentPattern but not GetCurrentPatternAs.
    fn pattern<T: Interface>(e: &IUIAutomationElement, id: UIA_PATTERN_ID) -> Option<T> {
        unsafe {
            e.GetCurrentPatternAs(id)
                .or_else(|_| e.GetCurrentPattern(id)?.cast())
                .ok()
        }
    }
    unsafe fn take_id(a: *mut SAFEARRAY) -> Option<Vec<i32>> {
        // GetRuntimeId transfers a one-dimensional SAFEARRAY of LONG.
        unsafe {
            if a.is_null() {
                return None;
            }
            let result = (|| {
                if SafeArrayGetDim(a) != 1 || SafeArrayGetElemsize(a) != 4 {
                    return None;
                }
                let lo = SafeArrayGetLBound(a, 1).ok()?;
                let hi = SafeArrayGetUBound(a, 1).ok()?;
                if !(0..128).contains(&hi.checked_sub(lo)?) {
                    return None;
                }
                (lo..=hi)
                    .map(|i| {
                        let mut n = 0i32;
                        SafeArrayGetElement(a, &i, (&raw mut n).cast()).ok()?;
                        Some(n)
                    })
                    .collect()
            })();
            let _ = SafeArrayDestroy(a);
            result
        }
    }

    // AccessibleProvider.UiaProviderFromIAccessibleBackground checks
    // the UIA wrapper service, then the native IAccessibleEx service.
    fn bridge(acc: &IAccessible, id: i32) -> Option<IRawElementProviderSimple> {
        use windows_core::{GUID, IUnknown};
        const WRAP: GUID = GUID::from_u128(0xad6af07f_2bca_4858_9a1a_c8d099b840e7);
        let sp = acc.cast::<IServiceProvider>().ok()?;
        unsafe {
            if id == 0
                && let Ok(raw) = sp.QueryService::<IUnknown>(&WRAP)
                && let Ok(p) = raw.cast()
            {
                return Some(p);
            }
            let ex = sp.QueryService::<IAccessibleEx>(&IAccessibleEx::IID).ok()?;
            if id != 0 {
                ex.GetObjectForChild(id).ok()?.cast().ok()
            } else {
                ex.cast().ok()
            }
        }
    }
    pub(in crate::native) struct Control {
        e: IUIAutomationElement,
        path: String,
        has_runtime: bool,
        bounds: Option<Rect>,
        kind: Option<i32>,
        enabled: Option<bool>,
        offscreen: Option<bool>,
        focused: Option<bool>,
        focusable: Option<bool>,
        name: Option<String>,
        invoke: Option<IUIAutomationInvokePattern>,
        toggle: Option<IUIAutomationTogglePattern>,
        select: Option<IUIAutomationSelectionItemPattern>,
        expand: Option<IUIAutomationExpandCollapsePattern>,
        value: Option<IUIAutomationValuePattern>,
        range: Option<IUIAutomationRangeValuePattern>,
        scroll: Option<IUIAutomationScrollPattern>,
        scroll_item: Option<IUIAutomationScrollItemPattern>,
        legacy: Option<IUIAutomationLegacyIAccessiblePattern>,
    }
    impl Control {
        fn read(e: &IUIAutomationElement, path: String, has_runtime: bool) -> Self {
            unsafe {
                Self {
                    e: e.clone(),
                    path,
                    has_runtime,
                    bounds: e.CurrentBoundingRectangle().ok().map(rect),
                    kind: e.CurrentControlType().ok().map(|t| t.0).filter(|n| *n != 0),
                    enabled: e.CurrentIsEnabled().ok().map(|b| b.as_bool()),
                    offscreen: e.CurrentIsOffscreen().ok().map(|b| b.as_bool()),
                    focused: e.CurrentHasKeyboardFocus().ok().map(|b| b.as_bool()),
                    focusable: e.CurrentIsKeyboardFocusable().ok().map(|b| b.as_bool()),
                    name: e.CurrentName().ok().map(|s| s.to_string()),
                    invoke: pattern(e, UIA_InvokePatternId),
                    toggle: pattern(e, UIA_TogglePatternId),
                    select: pattern(e, UIA_SelectionItemPatternId),
                    expand: pattern(e, UIA_ExpandCollapsePatternId),
                    value: pattern(e, UIA_ValuePatternId),
                    range: pattern(e, UIA_RangeValuePatternId),
                    scroll: pattern(e, UIA_ScrollPatternId),
                    scroll_item: pattern(e, UIA_ScrollItemPatternId),
                    legacy: pattern(e, UIA_LegacyIAccessiblePatternId),
                }
            }
        }
        fn element(&self) -> Element {
            let mut actions = vec![];
            for (id, present) in [
                (UIA_InvokePatternId, self.invoke.is_some()),
                (UIA_TogglePatternId, self.toggle.is_some()),
                (UIA_SelectionItemPatternId, self.select.is_some()),
                (UIA_ExpandCollapsePatternId, self.expand.is_some()),
                (
                    UIA_LegacyIAccessiblePatternId,
                    self.legacy.as_ref().is_some_and(|l| unsafe {
                        l.CurrentDefaultAction().is_ok_and(|s| !s.is_empty())
                    }),
                ),
            ] {
                if present {
                    actions.extend_from_slice(super::actions(id.0));
                }
            }
            if self.focusable == Some(true) {
                actions.push(Action::Focus)
            }
            Element {
                role: self.kind.and_then(super::role).unwrap_or_default().into(),
                name: self.name.clone().unwrap_or_default(),
                rect: self.bounds.unwrap_or_default(),
                focusable: self.focusable.unwrap_or_default(),
                focused: self.focused.unwrap_or_default(),
                selected: self
                    .select
                    .as_ref()
                    .is_some_and(|p| unsafe { p.CurrentIsSelected().is_ok_and(|v| v.as_bool()) }),
                enabled: self.enabled.unwrap_or(true),
                visible: !self.offscreen.unwrap_or(false),
                actions,
            }
        }
        pub(in crate::native) fn scroll_to(&self) -> bool {
            self.scroll_item
                .as_ref()
                .is_some_and(|s| unsafe { s.ScrollIntoView().is_ok() })
        }
        pub(in crate::native) fn scroll(&self, x: i32, y: i32) -> bool {
            let (Some(p), Some(r)) = (&self.scroll, self.bounds) else {
                return false;
            };
            unsafe {
                let percent = |pos: windows::core::Result<f64>,
                               view: windows::core::Result<f64>,
                               size,
                               delta| {
                    super::scroll_percent(pos.unwrap_or(-1.), view.unwrap_or(0.), size, delta)
                };
                let h = percent(
                    p.CurrentHorizontalScrollPercent(),
                    p.CurrentHorizontalViewSize(),
                    r.width,
                    x,
                );
                let v = percent(
                    p.CurrentVerticalScrollPercent(),
                    p.CurrentVerticalViewSize(),
                    r.height,
                    y,
                );
                (h >= 0. || v >= 0.) && p.SetScrollPercent(h, v).is_ok()
            }
        }
        pub(in crate::native) fn adjust(&self, delta: f64) -> bool {
            let Some(p) = &self.range else { return false };
            unsafe {
                let (Ok(value), Ok(min), Ok(max)) =
                    (p.CurrentValue(), p.CurrentMinimum(), p.CurrentMaximum())
                else {
                    return false;
                };
                super::adjusted(value, delta, min, max).is_some_and(|n| p.SetValue(n).is_ok())
            }
        }
        pub(in crate::native) fn set(&self, s: &str) -> bool {
            unsafe {
                if let Some(p) = &self.value
                    && p.SetValue(&BSTR::from(s)).is_ok()
                {
                    return true;
                }
                if let Some(p) = &self.range
                    && let Ok(n) = s.parse::<f64>()
                    && n.is_finite()
                    && p.SetValue(n).is_ok()
                {
                    return true;
                }
                self.legacy
                    .as_ref()
                    .is_some_and(|p| p.SetValue(&HSTRING::from(s)).is_ok())
            }
        }
        pub(in crate::native) fn point(&self) -> Option<(i32, i32)> {
            let mut p = POINT::default();
            unsafe { self.e.GetClickablePoint(&mut p) }
                .ok()?
                .as_bool()
                .then_some((p.x, p.y))
        }
    }
    impl Snapshot {
        pub(in crate::native) fn automation(
            &mut self,
            uia: &IUIAutomation,
            hwnd: HWND,
            settings: &msaa::Settings,
        ) {
            unsafe {
                let mut bridged = vec![];
                let mut fragments = HashMap::new();
                for (i, h) in self.handles.iter().enumerate() {
                    let Some(m) = &h.msaa else { continue };
                    let (a, id) = m.pair();
                    if let Some(raw) = bridge(a, id) {
                        bridged.push(i);
                        if let Ok(f) = raw.cast::<IRawElementProviderFragment>()
                            && let Ok(array) = f.GetRuntimeId()
                            && let Some(id) = take_id(array)
                        {
                            fragments.insert(
                                super::normalize_id(id, self.owner(i).unwrap_or(hwnd).0 as i32),
                                i,
                            );
                        }
                    }
                }
                let walker = uia
                    .RawViewWalker()
                    .or_else(|_| uia.ControlViewWalker())
                    .ok();
                let mut stack = Vec::new();
                if let Ok(root) = uia.ElementFromHandle(hwnd) {
                    stack.push((root, 1, 0));
                }
                let mut seen = HashSet::new();
                let ids = self
                    .handles
                    .iter()
                    .enumerate()
                    .filter_map(|(i, h)| Some((h.msaa.as_ref()?.key(), i)))
                    .collect::<HashMap<_, _>>();
                for ordinal in 0..2048 {
                    let Some((e, parent, depth)) = stack.pop() else {
                        break;
                    };
                    let owner = self.owner(parent).unwrap_or(hwnd);
                    let runtime = e
                        .GetRuntimeId()
                        .ok()
                        .and_then(|a| take_id(a))
                        .map(|id| super::normalize_id(id, owner.0 as i32));
                    if let Some(id) = &runtime
                        && !seen.insert(id.clone())
                    {
                        continue;
                    }
                    if depth > 0
                        && let Some(w) = &walker
                        && let Ok(sibling) = w.GetNextSiblingElement(&e)
                    {
                        stack.push((sibling, parent, depth));
                    }
                    let path = runtime
                        .as_ref()
                        .map_or_else(|| format!("index:{ordinal}"), |id| format!("uia:{id:?}"));
                    let descend = settings.descend(&path);
                    let c = Control::read(&e, path, runtime.is_some());
                    let legacy = c
                        .legacy
                        .as_ref()
                        .and_then(|p| Some((p.GetIAccessible().ok()?, p.CurrentChildId().ok()?)));
                    let existing = if depth == 0 {
                        Some(1)
                    } else {
                        e.CurrentNativeWindowHandle()
                            .ok()
                            .filter(|h| !h.is_invalid())
                            .or(match runtime.as_deref() {
                                Some([42, id]) => Some(HWND(*id as usize as *mut _)),
                                _ => None,
                            })
                            .and_then(|h| self.lookup(h))
                            .or_else(|| fragments.get(runtime.as_ref()?).copied())
                            .or_else(|| {
                                legacy.as_ref().and_then(|(a, id)| {
                                    ids.get(&msaa::Control::object_key(a, *id)).copied()
                                })
                            })
                            .filter(|i| self.handles[*i].uia.is_none())
                    };
                    let item = c.element();
                    let handle = Handles {
                        uia: Some(c),
                        ..Default::default()
                    };
                    let index = match existing {
                        Some(i) => self.merge(i, item, handle),
                        None => self.add(parent, item, handle),
                    };
                    if self.handles[index].msaa.is_none()
                        && let Some((acc, id)) = legacy
                    {
                        let m = msaa::Control::legacy(
                            acc,
                            id,
                            self.owner(index).unwrap_or(owner),
                            index,
                        );
                        self.merge(
                            index,
                            m.element(),
                            Handles {
                                msaa: Some(m),
                                ..Default::default()
                            },
                        );
                    }
                    if descend
                        && depth < 32
                        && let Some(w) = &walker
                        && let Ok(child) = w.GetFirstChildElement(&e)
                    {
                        stack.push((child, index, depth + 1));
                    }
                }
                // A partial walker can skip a native fragment entirely.
                for i in bridged {
                    if self.handles[i].uia.is_some() {
                        continue;
                    }
                    let Some(m) = &self.handles[i].msaa else {
                        continue;
                    };
                    let owner = self.owner(i).unwrap_or(hwnd);
                    let (acc, child) = m.pair();
                    let Ok(e) = uia.ElementFromIAccessible(acc, child) else {
                        continue;
                    };
                    let id = e
                        .GetRuntimeId()
                        .ok()
                        .and_then(|a| take_id(a))
                        .map(|id| super::normalize_id(id, owner.0 as i32));
                    if id.as_ref().is_some_and(|id| !seen.insert(id.clone())) {
                        continue;
                    }
                    let path = id
                        .as_ref()
                        .map_or_else(|| format!("bridge:{i}"), |v| format!("uia:{v:?}"));
                    let c = Control::read(&e, path, id.is_some());
                    self.merge(
                        i,
                        c.element(),
                        Handles {
                            uia: Some(c),
                            ..Default::default()
                        },
                    );
                }
            }
        }
    }
    impl Handles {
        pub(in crate::native) fn perform_uia(&self, a: Action) -> bool {
            let Some(c) = &self.uia else { return false };
            unsafe {
                let result = match a {
                    Action::Invoke => c.invoke.as_ref().map(|p| p.Invoke()),
                    Action::Toggle => c.toggle.as_ref().map(|p| p.Toggle()),
                    Action::Select => c.select.as_ref().map(|p| p.Select()),
                    Action::Collapse => c.expand.as_ref().map(|p| p.Collapse()),
                    Action::ExpandCollapse => c.expand.as_ref().map(|p| p.Expand()),
                    Action::Focus => Some(c.e.SetFocus()),
                    _ => None,
                };
                if result.is_some_and(|r| r.is_ok()) {
                    return true;
                }
                let Some(p) = &c.legacy else { return false };
                match a {
                    Action::Select => p.Select(SELFLAG_TAKESELECTION as i32),
                    Action::Focus => p.Select(SELFLAG_TAKEFOCUS as i32),
                    Action::Click => return false,
                    _ => p.DoDefaultAction(),
                }
                .is_ok()
            }
        }
        pub(in crate::native) fn populate_uia(&self, d: &mut Dom, i: usize) -> u32 {
            let Some(c) = &self.uia else { return 0 };
            let e = &c.e;
            d.set(i, "is_uia_element", Bool(true));
            d.set(
                i,
                "is_uia_fragment",
                Bool(c.bounds.is_some() || c.has_runtime),
            );
            d.set(i, "uia_path", Text(c.path.clone()));
            if c.has_runtime && self.hwnd.is_none() {
                d.set(i, "hwnd_id", Text(c.path.clone()));
            }
            if let Some(id) = c.kind {
                super::control_type(d, i, id);
            }
            if let Some(r) = c.bounds {
                for (k, n) in [
                    ("x", r.x),
                    ("y", r.y),
                    ("width", r.width),
                    ("height", r.height),
                ] {
                    d.set(i, &format!("uia_{k}"), Num(n.into()));
                    if r.width > 0 && r.height > 0 {
                        d.set(i, k, Num(n.into()));
                    }
                }
            }
            if let Some(name) = &c.name {
                d.set(i, "uia_name", Text(name.clone()));
                if !name.is_empty() && self.msaa.is_none() {
                    d.set(i, "name", Text(name.clone()));
                }
            }
            for (k, flag) in [
                ("enabled", c.enabled),
                ("offscreen", c.offscreen),
                ("focused", c.focused),
                ("keyboard_focusable", c.focusable),
            ] {
                if let Some(b) = flag {
                    d.set(i, &format!("uia_{k}"), Bool(b));
                    d.set(i, k, Bool(b));
                    if k == "enabled" && d.get(i, "msaa_state") == Undefined && self.hwnd.is_none()
                    {
                        d.set(i, "disabled", Bool(!b));
                    }
                    if matches!(k, "enabled" | "offscreen") {
                        d.set(i, &format!("uia_is_{k}"), Bool(b));
                    }
                    if k == "offscreen" {
                        d.set(i, "visible", Bool(!b));
                    }
                    if k == "keyboard_focusable" {
                        d.set(i, "focusable", Bool(b));
                    }
                }
            }
            unsafe {
                for (key, result) in [
                    ("automation_id", e.CurrentAutomationId()),
                    ("class_name", e.CurrentClassName()),
                    ("framework_id", e.CurrentFrameworkId()),
                ] {
                    if let Ok(v) = result {
                        d.set(i, &format!("uia_{key}"), Text(v.to_string()));
                        if !v.is_empty() {
                            d.set(i, key, Text(v.to_string()));
                        }
                    }
                }
                if let Ok(orientation) = e.CurrentOrientation()
                    && matches!(orientation.0, 1 | 2)
                {
                    let name = if orientation.0 == 1 {
                        "horizontal"
                    } else {
                        "vertical"
                    };
                    d.set(i, name, Bool(true));
                    d.set(i, "uia_orientation", Names(vec![name.into()]));
                }
                if let Some(p) = &c.expand
                    && let Ok(state) = p.CurrentExpandCollapseState()
                    && let Some(&s) = ["collapsed", "expanded", "partially_expanded", "leaf_node"]
                        .get(state.0 as usize)
                {
                    d.set(i, "uia_expand_collapse_state", Names(super::names(s)));
                    d.set(i, "expanded", Bool(state.0 == 1));
                    d.set(i, "collapsed", Bool(state.0 == 0));
                }
                if let Some(p) = &c.toggle {
                    d.set(i, "uia_toggle", Run(Routine::Perform(i, Action::Toggle)));
                    if let Ok(state) = p.CurrentToggleState()
                        && let Some(&s) = ["off", "on", "indeterminate"].get(state.0 as usize)
                    {
                        d.set(i, "uia_toggle_state", Names(vec![s.into()]));
                        d.set(i, "checked", Bool(state.0 == 1));
                    }
                }
                if let Some(p) = &c.select {
                    d.set(i, "uia_select", Run(Routine::Perform(i, Action::Select)));
                    if let Ok(b) = p.CurrentIsSelected() {
                        d.set(i, "selected", Bool(b.as_bool()));
                    }
                }
                if let Some(p) = &c.range {
                    for (k, result) in [
                        ("range_value", p.CurrentValue()),
                        ("minimum", p.CurrentMinimum()),
                        ("maximum", p.CurrentMaximum()),
                        ("minimum_increment", p.CurrentSmallChange()),
                    ] {
                        if let Ok(v) = result
                            && v.is_finite()
                        {
                            d.set(i, &format!("uia_{k}"), Num(v));
                            d.set(i, if k == "range_value" { "value" } else { k }, Num(v));
                        }
                    }
                }
                if e.CurrentIsPassword().is_ok_and(|b| !b.as_bool())
                    && let Some(s) = c
                        .value
                        .as_ref()
                        .and_then(|p| p.CurrentValue().ok())
                        .or_else(|| c.legacy.as_ref()?.CurrentValue().ok())
                {
                    d.set(i, "uia_value", Text(s.to_string()));
                    if c.range.is_none() {
                        d.set(i, "value", Text(s.to_string()));
                    }
                }
                if c.value.is_some() || c.range.is_some() || c.legacy.is_some() {
                    d.set(i, "uia_set_value", Method(i, "set_value".into()));
                    d.set(i, "set_value", Method(i, "set_value".into()));
                }
                if c.scroll.is_some() {
                    d.set(
                        i,
                        "uia_adjust_scroll_container",
                        Run(Routine::ScrollContainer(i)),
                    );
                }
                e.CurrentProcessId().unwrap_or_default() as u32
            }
        }
    }
    #[cfg(test)]
    mod arrays {
        use super::*;
        use windows::Win32::System::Variant::{VT_I2, VT_I4};
        #[test]
        fn runtime_id_handles_nonzero_bounds_and_missing_arrays() {
            unsafe {
                let a = SafeArrayCreateVector(VT_I4, 3, 2);
                assert!(!a.is_null());
                for (index, value) in [(3, 42i32), (4, -32)] {
                    SafeArrayPutElement(a, &index, (&raw const value).cast()).unwrap();
                }
                assert_eq!(take_id(a), Some(vec![42, -32]));
                assert_eq!(take_id(std::ptr::null_mut()), None);
                assert_eq!(take_id(SafeArrayCreateVector(VT_I2, 0, 2)), None);
                assert_eq!(take_id(SafeArrayCreateVector(VT_I4, 0, 129)), None);
            }
        }
    }
}

#[cfg(windows)]
pub(super) use events::Events;
#[cfg(windows)]
mod events {
    use crate::native::*;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    use windows::Win32::System::Variant::VARIANT;
    use windows_core::{Ref, implement};

    // The sender and event payload belong to the calling COM apartment.
    // Coalesce invalidations without retaining either or calling back into UIA.
    #[implement(
        IUIAutomationPropertyChangedEventHandler,
        IUIAutomationStructureChangedEventHandler
    )]
    struct Handler(Arc<AtomicBool>);
    impl IUIAutomationPropertyChangedEventHandler_Impl for Handler_Impl {
        fn HandlePropertyChangedEvent(
            &self,
            _: Ref<IUIAutomationElement>,
            _: UIA_PROPERTY_ID,
            _: &VARIANT,
        ) -> windows_core::Result<()> {
            self.0.store(true, Ordering::Release);
            Ok(())
        }
    }
    impl IUIAutomationStructureChangedEventHandler_Impl for Handler_Impl {
        fn HandleStructureChangedEvent(
            &self,
            _: Ref<IUIAutomationElement>,
            _: StructureChangeType,
            _: *const SAFEARRAY,
        ) -> windows_core::Result<()> {
            self.0.store(true, Ordering::Release);
            Ok(())
        }
    }
    const PROPERTIES: &[UIA_PROPERTY_ID] = &[
        UIA_AutomationIdPropertyId,
        UIA_ClassNamePropertyId,
        UIA_ControlTypePropertyId,
        UIA_FrameworkIdPropertyId,
        UIA_IsEnabledPropertyId,
        UIA_IsOffscreenPropertyId,
        UIA_BoundingRectanglePropertyId,
        UIA_NamePropertyId,
        UIA_HasKeyboardFocusPropertyId,
        UIA_IsKeyboardFocusablePropertyId,
        UIA_OrientationPropertyId,
        UIA_ExpandCollapseExpandCollapseStatePropertyId,
        UIA_ToggleToggleStatePropertyId,
        UIA_SelectionItemIsSelectedPropertyId,
        UIA_ValueValuePropertyId,
        UIA_RangeValueValuePropertyId,
        UIA_ScrollHorizontalScrollPercentPropertyId,
        UIA_ScrollVerticalScrollPercentPropertyId,
    ];

    fn listen(rx: mpsc::Receiver<usize>, dirty: Arc<AtomicBool>) {
        unsafe {
            let Ok(uia) =
                CoCreateInstance::<_, IUIAutomation>(&CUIAutomation, None, CLSCTX_INPROC_SERVER)
            else {
                return;
            };
            let properties: IUIAutomationPropertyChangedEventHandler =
                Handler(dirty.clone()).into();
            let structure: IUIAutomationStructureChangedEventHandler = Handler(dirty).into();
            let mut subscription = None;
            // Both registration and removal happen on this MTA thread.
            loop {
                let next = rx.recv();
                if let Some((root, props, tree)) = subscription.take() {
                    if props {
                        let _ = uia.RemovePropertyChangedEventHandler(&root, &properties);
                    }
                    if tree {
                        let _ = uia.RemoveStructureChangedEventHandler(&root, &structure);
                    }
                }
                let Ok(hwnd) = next else { break };
                if hwnd == 0 {
                    continue;
                }
                let Ok(root) = uia.ElementFromHandle(HWND(hwnd as *mut _)) else {
                    continue;
                };
                let props = uia
                    .AddPropertyChangedEventHandlerNativeArray(
                        &root,
                        TreeScope_Subtree,
                        None,
                        &properties,
                        PROPERTIES,
                    )
                    .is_ok();
                let tree = uia
                    .AddStructureChangedEventHandler(&root, TreeScope_Subtree, None, &structure)
                    .is_ok();
                subscription = Some((root, props, tree));
            }
        }
    }
    pub(in crate::native) struct Events {
        tx: Option<mpsc::SyncSender<usize>>,
        thread: Option<thread::JoinHandle<()>>,
        hwnd: usize,
        dirty: Arc<AtomicBool>,
    }
    impl Events {
        pub(in crate::native) fn new() -> Self {
            let (tx, rx) = mpsc::sync_channel(1);
            let dirty = Arc::new(AtomicBool::new(false));
            let flag = dirty.clone();
            let thread = thread::Builder::new()
                .spawn(move || unsafe {
                    if CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() {
                        listen(rx, flag);
                        CoUninitialize();
                    }
                })
                .ok();
            Self {
                tx: Some(tx),
                thread,
                hwnd: 0,
                dirty,
            }
        }
        pub(in crate::native) fn poll(&mut self, window: Option<HWND>) -> bool {
            let hwnd = window.map_or(0, |w| w.0 as usize);
            if self.hwnd != hwnd && self.tx.as_ref().is_some_and(|tx| tx.try_send(hwnd).is_ok()) {
                self.hwnd = hwnd;
            }
            self.dirty.swap(false, Ordering::AcqRel)
        }
    }
    impl Drop for Events {
        fn drop(&mut self) {
            self.tx.take();
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }
    #[cfg(test)]
    mod tests {
        use super::*;
        #[test]
        fn callbacks_accept_null_senders_and_coalesce() {
            let dirty = Arc::new(AtomicBool::new(false));
            let p: IUIAutomationPropertyChangedEventHandler = Handler(dirty.clone()).into();
            let s: IUIAutomationStructureChangedEventHandler = Handler(dirty.clone()).into();
            unsafe {
                p.HandlePropertyChangedEvent(None, UIA_IsOffscreenPropertyId, &VARIANT::default())
                    .unwrap();
                assert!(dirty.swap(false, Ordering::AcqRel));
                s.HandleStructureChangedEvent(
                    None,
                    StructureChangeType_ChildrenInvalidated,
                    std::ptr::null(),
                )
                .unwrap();
                assert!(dirty.swap(false, Ordering::AcqRel));
                assert!(!dirty.swap(false, Ordering::AcqRel));
            }
        }
    }
}
