use super::*;
pub(super) fn top() -> f32 {
    tokens::WINDOW_CHROME_HEIGHT + tokens::SPACE_6
}

const STEP: f32 = tokens::ROW_HEIGHT + tokens::SPACE_2;

/// The page's controls with their boxes, laid out as the view draws them.
pub(super) fn layout(app: &App) -> Vec<(String, Rect, &'static str)> {
    let mut out = Vec::new();
    let page = &app.settings_page;
    let width = app.window_size.width;
    let shown = settings::shown_categories(app.library.local_available);
    let Some(category) = page.category else {
        let body_width = (width - tokens::GRID_SCROLLBAR - 2. * tokens::SPACE_6)
            .min(tokens::SETTINGS_HOME_WIDTH);
        let x = (width - tokens::GRID_SCROLLBAR - body_width) / 2.;
        let search = Rect::new(
            x + body_width - tokens::CONTEXT_PANE_WIDTH,
            top(),
            tokens::CONTEXT_PANE_WIDTH,
            tokens::TOOL_SIZE,
        );
        out.push((SEARCH.to_owned(), search, "settings-search"));
        let y = top() + tokens::TOOL_SIZE + tokens::HOME_SEARCH_GAP + tokens::HOME_CARD_INSET;
        let (height, pitch) = if searching(app) {
            (
                render::RESULT_HEIGHT,
                render::RESULT_HEIGHT + tokens::SPACE_2,
            )
        } else {
            (
                tokens::CATEGORY_HEIGHT,
                tokens::CATEGORY_HEIGHT + tokens::CATEGORY_GAP,
            )
        };
        let keys: Vec<String> = if searching(app) {
            (0..hits(app).len()).map(|i| format!("{HIT}{i}")).collect()
        } else {
            shown.iter().map(|c| format!("{CATEGORY}{c}")).collect()
        };
        for (i, key) in keys.into_iter().enumerate() {
            let rect = Rect::new(
                x + tokens::HOME_CARD_INSET,
                y + i as f32 * pitch,
                body_width - 2. * tokens::HOME_CARD_INSET,
                height,
            );
            out.push((key, rect, "settings-home"));
        }
        return out;
    };
    let (rail_x, rail_w, gap, context_w) = workspace::geometry(width);
    out.push((
        workspace::RAIL_BACK.into(),
        Rect::new(rail_x + 4., top() + 4., rail_w - 8., 46.),
        "settings-rail",
    ));
    let rail: Vec<_> = if category == "Extensions" && page.pages.detail.is_some() {
        workspace::extension_entries(app)
            .map(|(id, _)| format!("{}{id}", workspace::EXTENSION))
            .collect()
    } else {
        shown.iter().map(|c| format!("{CATEGORY}{c}")).collect()
    };
    for (i, key) in rail.into_iter().enumerate() {
        let pitch = tokens::BUTTON_HEIGHT;
        let y = top() + 62. + i as f32 * pitch;
        let rect = Rect::new(rail_x + 4., y, rail_w - 8., pitch);
        out.push((key, rect, "settings-rail"));
    }
    let about = category == "About" && !searching(app);
    let context_x = width - tokens::GRID_SCROLLBAR - rail_x - context_w;
    if !about {
        let rect = Rect::new(context_x, top(), context_w, tokens::TOOL_SIZE);
        out.push((SEARCH.to_owned(), rect, "settings-search"));
    }
    let pane_x = rail_x + rail_w + gap + 6.;
    let pane_w = if about {
        width - tokens::GRID_SCROLLBAR - rail_x - pane_x - 6.
    } else {
        context_x - gap - pane_x - 6.
    };
    let mut y = top() + 4.;
    let place = |out: &mut Vec<_>, key: String, y: f32| {
        out.push((
            key,
            Rect::new(pane_x, y, pane_w, tokens::ROW_HEIGHT),
            "settings-pane",
        ));
    };
    if searching(app) {
        for i in 0..hits(app).len() {
            out.push((
                format!("{HIT}{i}"),
                Rect::new(pane_x, y, pane_w, render::RESULT_HEIGHT),
                "settings-pane",
            ));
            y += render::RESULT_HEIGHT + tokens::SPACE_2;
        }
        return out;
    }
    if about {
        out.extend(about::update_items(app, pane_x, top(), pane_w));
        out.extend(about::layout(
            pane_x,
            app.window_size.height - tokens::FOOTER_HEIGHT - tokens::SPACE_6 - tokens::SPACE_5,
            pane_w,
            app.language,
        ));
        return out;
    }
    if render::subpage_title(page).is_some() || page.subpage.is_some() {
        let height = tokens::SECTION_HEIGHT + 2. * tokens::SPACE_1;
        let rect = Rect::new(pane_x, y, tokens::JOB_BUTTON_WIDTH, height);
        out.push((SUBPAGE_BACK.to_owned(), rect, "settings-pane"));
        y += height + tokens::SPACE_4;
    }
    for section in page.shown(category, &app.settings) {
        if page.subpage.is_none() {
            y += tokens::SECTION_HEIGHT + tokens::SPACE_3;
        }
        for r in &section.rows {
            let noted = page.errors.get(&r.key).is_some_and(|e| !e.is_empty());
            let height = ui::row::height(ui::row::folds(pane_w, || field::needs(app, r)), noted);
            let rect = Rect::new(pane_x, y, pane_w, height);
            out.push((row_key(&r.key), rect, "settings-pane"));
            y += height + tokens::SPACE_2;
        }
        if page.subpage.is_none() && page.has_advanced(category, &section.id, &app.settings) {
            place(&mut out, format!("{ADVANCED}{}", section.id), y);
            y += STEP;
        }
        y += tokens::SPACE_6 - tokens::SPACE_2;
    }
    for (titled, rows) in pages::rows(app, category, pane_w) {
        if titled {
            y += tokens::SECTION_HEIGHT + tokens::SPACE_3;
        }
        for (key, height) in rows {
            // The second control of a row stands beside the first.
            if key.starts_with("settings:page:cancel:")
                || key == "settings:page:ext:skip"
                || ext_sources::row_key(&key) == Some(true)
            {
                y -= height + tokens::SPACE_2;
            }
            if !key.is_empty() {
                let rect = Rect::new(pane_x, y, pane_w, height);
                out.push((key.clone(), rect, "settings-pane"));
            }
            y += height + tokens::SPACE_2;
            if let Some(e) = &page.pages.editor
                && key == pages::key(&e.key)
            {
                // Binding lists and colour controls replace the normal row with a short header.
                if e.kind() == "colour" || (e.kind() == "list" && e.spec["entry"] == "binding") {
                    y -= tokens::ROW_HEIGHT - tokens::SPACE_10;
                }
                for row in e.controls() {
                    let height = match (e.kind(), row.first().map(String::as_str)) {
                        ("colour", Some(k)) if k.starts_with("tick:") => {
                            tokens::SPACE_5 + tokens::SEGMENT_GAP
                        }
                        ("colour", Some(k)) if k.starts_with("option:") => tokens::SPACE_8,
                        ("list", _) => tokens::FIELD_HEIGHT,
                        _ => tokens::SPACE_10,
                    };
                    let width = pane_w / row.len() as f32;
                    for (index, control) in row.iter().enumerate() {
                        out.push((
                            format!("settings:edit:{control}"),
                            Rect::new(pane_x + index as f32 * width, y, width, height),
                            "settings-pane",
                        ));
                    }
                    y += height + tokens::SPACE_2;
                }
            }
        }
        y += tokens::SPACE_6 - tokens::SPACE_2;
    }
    out
}

/// The page's focus items. The Advanced page's Back button is for the pointer only.
pub fn items(app: &App, items: &mut Vec<Item>, groups: &mut HashMap<String, GroupInfo>) {
    for (order, (name, layout)) in [
        ("settings-search", Layout::Row),
        ("settings-home", Layout::List),
        ("settings-rail", Layout::List),
        ("settings-pane", Layout::List),
        ("about-update", Layout::Grid),
        ("about-credits", Layout::Grid),
        ("about-footer", Layout::Grid),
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
    let current = rail_key(app);
    for (key, rect, group) in layout(app) {
        let item = if key == SUBPAGE_BACK || key == workspace::RAIL_BACK {
            ui::button::back_item(key, rect)
        } else {
            let is_current =
                key == about::license_key() || current.as_deref() == Some(key.as_str());
            let item = Item::new(key, rect).in_group(group);
            if is_current { item.current() } else { item }
        };
        items.push(item);
    }
}
