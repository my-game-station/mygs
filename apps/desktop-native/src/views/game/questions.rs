use super::*;

/// What the window over the page or the game's panel shows.
pub(crate) fn window(app: &App) -> Option<Sheet> {
    if let Some(picker) = &app.game.picker {
        return choices::sheet(picker);
    }
    if app.game.setup.phase == Phase::Confirm {
        return Some(setup::sheet(app));
    }
    if app.route.modal == recovery::RUNTIME {
        return Some(recovery::sheet(app));
    }
    if app.route.modal == ASK_TAKE_OVER {
        return take_over(app);
    }
    let panel = app.panel.as_ref()?;
    if let Some(copy) = &panel.copy {
        return Some(copy::sheet(copy));
    }
    maintenance::sheet(panel)
        .or_else(|| fields::sheet(panel))
        .or_else(|| controller::sheet(panel))
        .or_else(|| native_saves::sheet(&panel.native_saves))
        .or_else(|| panel::restoring(current(app)?, panel))
}

fn take_over(app: &App) -> Option<Sheet> {
    let Ask::TakeOver { code, details } = app.game.ask.as_ref()?;
    let game = current(app)?;
    let host = app.library.host_name(&game.host_id);
    let local = game.host_id == "local";
    let asked = launch::take_over_dialog(code, details, &game.title, local, &host)?;
    Some(Sheet {
        title: asked.title,
        body: asked.lines.into_iter().map(Part::Line).collect(),
        answers: asked.choices,
        prefix: "ask:",
        hold: if app.game.busy {
            Hold::Runs
        } else {
            Hold::Free
        },
        ..Default::default()
    })
}

/// What a click beside the game's panel or Variants does: the same as B, unless typed lines would
/// be lost.
pub fn beside(app: &App) -> Option<Message> {
    if let Some(panel) = &app.panel {
        return (!panel.busy && !panel.loses_lines()).then(|| press_msg("panel:close"));
    }
    app.game.variants_open.then(|| press_msg("variant:close"))
}

pub fn overlay(app: &App) -> Option<Element<'_, Message>> {
    let p = tokens::DARK;
    let game = current(app)?;
    let picker = app.game.picker.as_ref();
    let list = picker.and_then(|picker| choices::list(app, picker, p));
    let Some(panel) = app.panel.as_ref().or(app.game.leaving_panel.as_deref()) else {
        if list.is_some() {
            return list;
        }
        if !app.game.variants_open && !app.game.variants_motion.moving {
            return None;
        }
        let view = variants_view(app, game, p);
        return Some(if app.game.variants_open {
            view
        } else {
            ui::motion::layer(view, ui::motion::Effect::Inert)
        });
    };
    let view = slide::layer(app, panel::view(app, game, panel, p));
    let Some((picker, list)) = picker.zip(list) else {
        return Some(view);
    };
    // The list stands at its row.
    let row = Some((picker.key.as_str(), &app.choice_anchor));
    let place = ui::motion::Effect::ChoicePage(row);
    Some(stack![ui::motion::layer(view, place), list].into())
}
