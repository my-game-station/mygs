use super::*;
use crate::i18n::tr;
/// Cards beside each other on a shelf at this window width, where they begin, and how wide.
pub(super) fn columns(app: &App) -> (usize, f32, f32) {
    let width = ui::page::width(app.window_size.width);
    let left = tokens::gutter(app.window_size.width);
    let columns = ((width + SHELF_GAP) / (tokens::DEVICE_CARD_WIDTH + SHELF_GAP))
        .floor()
        .max(1.0) as usize;
    let card = (width - (columns - 1) as f32 * SHELF_GAP) / columns as f32;
    (columns, left, card)
}

pub(super) const TOP: f32 = tokens::WINDOW_CHROME_HEIGHT + tokens::SPACE_8;
pub(super) const SHELF_GAP: f32 = tokens::SPACE_4;
/// A section's title and the room under it.
const HEADING: f32 = tokens::SPACE_8 + tokens::SPACE_3;

/// The places of a shelf's cards.
pub(super) fn shelf_keys(
    app: &App,
    keys: Vec<String>,
    group: &'static str,
    y: &mut f32,
    out: &mut Vec<(String, Rect, &'static str)>,
) {
    let (columns, left, card) = columns(app);
    for line in keys.chunks(columns) {
        for (i, key) in line.iter().enumerate() {
            let x = left + i as f32 * (card + SHELF_GAP);
            let rect = Rect::new(x, *y, card, tokens::DEVICE_SHELF);
            out.push((key.clone(), rect, group));
        }
        *y += tokens::DEVICE_SHELF + SHELF_GAP;
    }
    if !keys.is_empty() {
        *y -= SHELF_GAP;
    }
}

/// The page's controls with their boxes, laid out as the view draws them.
pub(super) fn list_layout(app: &App, all: &[Device]) -> Vec<(String, Rect, &'static str)> {
    let left = tokens::gutter(app.window_size.width);
    let width = ui::page::width(app.window_size.width);
    let mut out = Vec::new();
    let head = tokens::HEADER_HEIGHT - tokens::SPACE_8;
    let mut x = left + width;
    for (key, wide) in headers(app).into_iter().rev() {
        x -= wide;
        // More is an icon alone, a square.
        let tall = if key == MORE {
            wide
        } else {
            tokens::BUTTON_HEIGHT
        };
        let rect = Rect::new(x, TOP + (head - tall) / 2., wide, tall);
        out.insert(0, (key.to_owned(), rect, "group-actions"));
        x -= tokens::SPACE_2;
    }
    let mut y = TOP + head;
    if app.devices.controllers.joined() {
        // Its Leave button lies inside the bar's padding.
        let pad = tokens::SPACE_4 + tokens::LINE;
        let leave = ui::button::width(tr("Leave"), true, Look::Secondary);
        let rect = Rect::new(
            left + width - pad - leave,
            y + tokens::SPACE_3 + tokens::LINE,
            leave,
            tokens::BUTTON_HEIGHT,
        );
        out.push(("devices:unjoin".into(), rect, "joined"));
        y += tokens::BUTTON_HEIGHT + tokens::SPACE_6 + tokens::SPACE_8 + 2. * tokens::LINE;
    }
    y += HEADING;
    controllers::list_keys(app, &mut y, &mut out);
    y += tokens::SPACE_8 + HEADING;
    let shown = shelved(app, all)
        .into_iter()
        .map(|d| card_key(&d))
        .collect();
    shelf_keys(app, shown, "members", &mut y, &mut out);
    y += tokens::SPACE_8;
    if app.devices.group.group.is_none() {
        y += NOT_IN_GROUP + tokens::SPACE_8;
    }
    if app.devices.group.group.is_none() && app.library.local_available {
        y += HEADING;
        for row in app.devices.group.nearby_rows() {
            out.push((
                format!("{NEAR}{}", row.id()),
                Rect::new(
                    left + width - tokens::SPACE_4 - tokens::PAGE_BUTTON_WIDTH,
                    y + tokens::SPACE_2,
                    tokens::PAGE_BUTTON_WIDTH,
                    tokens::BUTTON_HEIGHT,
                ),
                "nearby",
            ));
            y += NEAR_ROW + tokens::SPACE_3;
        }
    }
    out
}

/// One button of a device's page: key, label, icon, look, and whether it can be pressed.
pub(super) type Action = (&'static str, String, Option<&'static str>, Look, bool);

/// The actions row of a device's page, in order.
pub(super) fn info_actions(app: &App, device: &Device) -> Vec<Action> {
    let browse = |look| (BROWSE, tr("Browse games").to_owned(), None, look, true);
    let mut out = Vec::new();
    if device.kind == Kind::Local {
        out.push(browse(Look::Secondary));
        let hosting = tr("Hosting settings").to_owned();
        out.push(("devinfo:hosting", hosting, None, Look::Secondary, true));
        if app.devices.controllers.screen.running() {
            let label = tr("Disconnect").to_owned();
            let icon = Some("unplug");
            out.push(("devinfo:disconnect", label, icon, Look::Secondary, true));
        }
        if app.devices.status["preparation_blocked"] == true {
            let label = tr("Review stopped game start").to_owned();
            out.push((RECOVER, label, None, Look::Secondary, true));
        }
        return out;
    }
    let offline = device.state == State::Offline;
    if let Some(id) = device.wake_profile.as_ref().filter(|_| offline) {
        let waking = app.devices.wake.waking(id);
        let (label, icon) = if waking {
            ("devices.waking", Some("loader-circle"))
        } else {
            ("devices.wake", None)
        };
        let label = crate::i18n::t(app.language, label);
        out.push((WAKE, label, icon, Look::Primary, !waking));
    }
    if device.can_host {
        // A sleeping host is woken first.
        out.push(browse(if offline {
            Look::Secondary
        } else {
            Look::Primary
        }));
    }
    let remove = tr("Remove from group").to_owned();
    out.push((REMOVE_ASK, remove, None, Look::Danger, true));
    out
}

/// A line of text in the page's row size.
pub(super) const TEXT_LINE: f32 = tokens::TYPE_14 * 1.3;

/// What a section's title takes above its first row.
const SECTION: f32 = tokens::SPACE_8 + tokens::SPACE_3;

/// The info page's controls with their boxes.
pub(super) fn info_layout(app: &App, device: &Device) -> Vec<(String, Rect, &'static str)> {
    let width = ui::page::width(app.window_size.width);
    let left = tokens::gutter(app.window_size.width);
    let mut out = vec![(
        BACK.to_owned(),
        Rect::new(left, TOP, tokens::JOB_BUTTON_WIDTH, tokens::SPACE_6),
        "back",
    )];
    let mut y = TOP + tokens::SPACE_6 * 3. + tokens::DEVICE_ICON_INFO;
    if controllers::now::shown(app, device).is_some() {
        if device.kind == Kind::Local {
            let close = ui::button::width(tr("Close game"), true, Look::Danger);
            let inset = tokens::SPACE_4 + tokens::LINE;
            let rect = Rect::new(
                left + width - inset - close,
                y + (controllers::now::HEIGHT - tokens::BUTTON_HEIGHT) / 2.,
                close,
                tokens::BUTTON_HEIGHT,
            );
            out.push((controllers::now::CLOSE.into(), rect, "session"));
        }
        y += controllers::now::HEIGHT + tokens::SPACE_6;
    }
    controllers::place(app, device, left, width, &mut y, &mut out);
    if device.kind == Kind::Local {
        let tiles = devices::host_metric_tiles(&app.devices.metrics).len();
        if tiles > 0 && app.library.local_available {
            let names = devices::hardware_names(&app.devices.metrics).len();
            y += SECTION
                + tiles.div_ceil(info::tiles_in_a_row(tiles)) as f32
                    * (tokens::METRIC_TILE_HEIGHT + tokens::SPACE_3)
                + names as f32 * (tokens::TYPE_12 * 1.3 + tokens::SPACE_1)
                + tokens::SPACE_5;
        }
    } else {
        let rows = devices::member_details(device).len();
        if rows > 0 {
            y +=
                SECTION + tokens::LINE * 2. + rows as f32 * tokens::BUTTON_HEIGHT + tokens::SPACE_6;
        }
    }
    y += tokens::SPACE_2;
    let mut x = left;
    for (key, label, icon, look, _) in info_actions(app, device) {
        let wide = ui::button::width(&label, icon.is_some(), look);
        out.push((
            key.to_owned(),
            Rect::new(x, y, wide, tokens::BUTTON_HEIGHT),
            "actions",
        ));
        x += wide + tokens::SPACE_2;
    }
    y += tokens::BUTTON_HEIGHT + tokens::SPACE_6;
    if info::wake_failure(app, device).is_some() {
        y += ui::empty::ERROR_HEIGHT + tokens::SPACE_6;
    }
    app.devices
        .stream
        .place(app.language, left, width, y, &mut out);
    out
}

pub(super) fn layout(app: &App) -> Vec<(String, Rect, &'static str)> {
    if let Some(layout) = controllers::layout(app) {
        return layout;
    }
    let all = list(app);
    match opened(app, &all) {
        Some(device) => info_layout(app, &device),
        None => list_layout(app, &all),
    }
}

/// The page's focus items. Back on the info page is for the pointer only.
pub fn items(app: &App, items: &mut Vec<Item>, groups: &mut HashMap<String, GroupInfo>) {
    for (order, (name, layout)) in [
        ("group-actions", Layout::Row),
        ("joined", Layout::Row),
        ("pads", Layout::Grid),
        ("members", Layout::Grid),
        ("nearby", Layout::Grid),
        ("session", Layout::Row),
        ("players", Layout::Grid),
        ("session-actions", Layout::Row),
        ("reset", Layout::Row),
        ("rumble", Layout::Row),
        ("light", Layout::Row),
        ("players-lights", Layout::Row),
        ("trigger", Layout::Row),
        ("back", Layout::Row),
        ("actions", Layout::Row),
        ("stream", Layout::Grid),
    ]
    .into_iter()
    .enumerate()
    {
        groups.insert(
            name.into(),
            GroupInfo {
                layout,
                order: order as i32 + 1,
            },
        );
    }
    for (key, rect, group) in layout(app) {
        let item = Item::new(key.clone(), rect).in_group(group);
        items.push(if key == BACK { item.skipped() } else { item });
    }
}
