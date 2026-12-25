//! A running title's current screen and seats, from its own host.
use super::*;
use crate::i18n::{later, tr, tr_with};
use iced::widget::column;

pub(super) fn read(game: &Game) -> Request {
    Request {
        then: Then::Roster(game.key()),
        op: "feature",
        payload: json!({"hostId":game.host_id,"method":"GET","path":"/mygs/v1/controller-session"}),
    }
}
fn slots(roster: &Value) -> u64 {
    roster["slots"]
        .as_u64()
        .filter(|s| *s > 0)
        .unwrap_or(4)
        .min(16)
}
fn seat(roster: &Value, n: u64) -> Option<&Value> {
    roster["players"]
        .as_array()?
        .iter()
        .find(|player| player["player"] == n)
}
pub(super) fn keys(game: &Game, r: &Value) -> Vec<String> {
    let mut keys = vec![];
    for n in 1..=slots(r) {
        if seat(r, n).is_some() {
            if n > 1 {
                keys.push(format!("game:seat:{n}:left"))
            }
            if n < slots(r) {
                keys.push(format!("game:seat:{n}:right"))
            }
        } else if game.host_id != "local" || r["local"] != true {
            keys.push(format!("game:seat:{n}:join"))
        }
    }
    keys
}
pub(super) fn press(app: &mut App, game: &Game, key: &str) -> Task<Message> {
    let Some(r) = app.game.roster.get(&game.key()) else {
        return Task::none();
    };
    if app.game.seating || !keys(game, r).iter().any(|k| k == key) {
        return Task::none();
    }
    let Some((n, action)) = key.trim_start_matches("game:seat:").split_once(':') else {
        return Task::none();
    };
    let Ok(n) = n.parse::<u64>() else {
        return Task::none();
    };
    let (op, payload) = if action == "join" && game.host_id == "local" {
        // Opens the time to press a button on a controller here; the roster shows who joined.
        ("controllers.join_host", json!({"sessionId":r["instance"]}))
    } else if action == "join" {
        (
            "controllers.join",
            json!({"hostId":game.host_id,"instance":r["instance"]}),
        )
    } else {
        let first = if action == "left" { n - 1 } else { n };
        (
            "controllers.swap",
            json!({"hostId":game.host_id,"sessionId":r["instance"],"players":[first,first+1],"roster":r["roster"].as_u64().unwrap_or_default()}),
        )
    };
    #[cfg(test)]
    GAME_CALLS.with_borrow_mut(|calls| calls.push((op, payload.clone())));
    app.game.seating = true;
    let next = read(game);
    Task::perform(
        async move {
            let reply = bridge::call(op, payload).await?;
            if reply["ok"] == false {
                return Err(reply);
            }
            if op == "controllers.join" {
                for _ in 0..100 {
                    let status = bridge::call("controllers.status", json!({})).await?;
                    if status["state"] == "joined" {
                        return Ok(status);
                    }
                    if status["state"] != "joining" {
                        return Err(status);
                    }
                    tokio::time::sleep(Duration::from_millis(250)).await
                }
                return Err(json!({"code":"join-timeout"}));
            }
            Ok(reply)
        },
        move |reply| Message::Game(Msg::Seated(next.clone(), reply.is_ok())),
    )
}

pub(super) fn view<'a>(app: &App, game: &Game, r: &Value, p: Palette) -> Element<'a, Message> {
    let screen = match r["screen"].as_str() {
        Some(_) if r["screen_yours"] == true => tr("On this device").into(),
        Some(device) => tr_with("On {device}", &[("device", &device)]),
        None => tr("Nobody is watching").into(),
    };
    let host = r["host"]
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| app.library.host_name(&game.host_id));
    let mut body = column![
        row![
            text(tr("Now playing"))
                .size(tokens::TYPE_20)
                .font(tokens::face(800))
                .color(p.fg),
            ui::icon("monitor-smartphone", tokens::TYPE_16, p.ok),
            text(format!("{screen} · {host}"))
                .size(tokens::TYPE_14)
                .color(p.ok)
        ]
        .spacing(tokens::SPACE_2)
        .align_y(iced::Alignment::Center)
    ]
    .spacing(tokens::SPACE_3);
    let valid = keys(game, r);
    for chunk in (1..=slots(r)).collect::<Vec<_>>().chunks(4) {
        let mut seats = row![].spacing(tokens::SPACE_3);
        for &n in chunk {
            let player = seat(r, n);
            let taken = player.is_some();
            let key = format!("game:seat:{n}:join");
            let active = lit(app, &key);
            let enabled = |key: &str| !app.game.seating && valid.iter().any(|k| k == key);
            let arrow = |side: &str, icon: &str| {
                let key = format!("game:seat:{n}:{side}");
                let focused = lit(app, &key);
                let ink = if enabled(&key) {
                    p.fg
                } else {
                    p.muted.scale_alpha(0.35)
                };
                hot(
                    crate::accessibility::button(
                        container(ui::icon(icon, tokens::TYPE_16, ink))
                            .center_x(tokens::SPACE_8)
                            .center_y(tokens::SPACE_6),
                    )
                    .name(|| {
                        let words = if side == "left" {
                            later("Previous controller for player {n}")
                        } else {
                            later("Next controller for player {n}")
                        };
                        tr_with(words, &[("n", &n)])
                    })
                    .padding(0)
                    .on_press_maybe(enabled(&key).then(|| press_msg(&key)))
                    .style(move |_, status| iced::widget::button::Style {
                        background: Some(
                            if focused
                                || matches!(
                                    status,
                                    iced::widget::button::Status::Hovered
                                        | iced::widget::button::Status::Pressed
                                )
                            {
                                tokens::mix(p.accent, p.raised, tokens::FOCUS_TINT.a)
                            } else {
                                p.raised
                            }
                            .into(),
                        ),
                        border: Border {
                            radius: tokens::RADIUS_CONTROL.into(),
                            ..Default::default()
                        },
                        ..Default::default()
                    })
                    .into(),
                    &key,
                )
            };
            let (name, device) = if let Some(player) = player {
                let name = match player["family"].as_str() {
                    Some("xbox") => tr("Xbox controller"),
                    Some("xbox_360") => tr("Xbox 360 controller"),
                    Some("dualsense") => "DualSense",
                    Some("dualsense_edge") => "DualSense Edge",
                    Some("dualshock4") => "DualShock 4",
                    Some("switch_pro") => "Switch Pro",
                    _ => tr("Controller"),
                };
                (
                    name,
                    if player["yours"] == true {
                        tr("This device")
                    } else {
                        player["device"].as_str().unwrap_or(tr("Unknown"))
                    },
                )
            } else {
                (
                    tr("Join"),
                    if game.host_id == "local" {
                        tr("Press a button on a controller")
                    } else {
                        tr("Add controllers here")
                    },
                )
            };
            let ink = if taken || enabled(&key) {
                p.fg
            } else {
                p.muted.scale_alpha(0.55)
            };
            let mut content = column![
                container(ui::icon(
                    "gamepad-2",
                    if taken {
                        tokens::SPACE_12 + tokens::SPACE_8
                    } else {
                        tokens::SPACE_8
                    },
                    ink.scale_alpha(0.55)
                ))
                .center_y(tokens::SHOT_HEIGHT),
                text(name)
                    .font(tokens::FONT_BOLD)
                    .size(tokens::TYPE_16)
                    .color(ink),
                text(device.to_owned())
                    .size(tokens::TYPE_12)
                    .color(ink.scale_alpha(0.68))
            ]
            .spacing(tokens::LINE * 2.)
            .align_x(iced::Alignment::Center);
            if taken {
                content = content.push(Space::new().height(tokens::SPACE_2)).push(
                    row![arrow("left", "arrow-left"), arrow("right", "arrow-right")]
                        .spacing(tokens::SPACE_2),
                )
            }
            let card = stack![
                container(content)
                    .padding(tokens::TYPE_14)
                    .center_x(Length::Fill)
                    .height(tokens::TILE_WIDTH),
                container(
                    text(format!("P{n}"))
                        .font(tokens::face(800))
                        .size(tokens::TYPE_16)
                        .color(if taken { p.ok } else { ink })
                )
                .padding([tokens::SPACE_2, tokens::SPACE_3])
            ];
            let border = Border {
                radius: tokens::RADIUS_CARD.into(),
                // Taken has its own colour, with the number and the name.
                width: if taken { tokens::LINE } else { 0. },
                color: p.ok.scale_alpha(0.5),
            };
            let seat: Element<'a, Message> = if taken {
                container(card)
                    .width(Length::Fill)
                    .style(move |_| container::Style {
                        background: Some(p.surface.into()),
                        border,
                        ..Default::default()
                    })
                    .into()
            } else {
                hot(
                    crate::accessibility::button(card)
                        .name(|| tr_with("Join as player {n}", &[("n", &n)]))
                        .width(Length::Fill)
                        .padding(0)
                        .on_press_maybe(enabled(&key).then(|| press_msg(&key)))
                        .style(move |_, status| {
                            let lit = active
                                || matches!(
                                    status,
                                    iced::widget::button::Status::Hovered
                                        | iced::widget::button::Status::Pressed
                                );
                            iced::widget::button::Style {
                                background: Some(
                                    if lit {
                                        tokens::mix(p.accent, p.surface, tokens::FOCUS_TINT.a)
                                    } else {
                                        p.surface
                                    }
                                    .into(),
                                ),
                                border,
                                ..Default::default()
                            }
                        })
                        .into(),
                    &key,
                )
            };
            seats = seats.push(seat);
        }
        for _ in chunk.len()..4 {
            seats = seats.push(Space::new().width(Length::Fill));
        }
        body = body.push(seats)
    }
    body.into()
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn roster_defaults_and_edges() {
        let r = json!({"players":[{"player":1}]});
        let g = Game {
            id: "g".into(),
            host_id: "p".into(),
            source: "s".into(),
            online: true,
            title: "Title".into(),
            raw: json!({}),
        };
        assert_eq!(
            keys(&g, &r),
            [
                "game:seat:1:right",
                "game:seat:2:join",
                "game:seat:3:join",
                "game:seat:4:join"
            ]
        );
        assert_eq!(slots(&json!({"slots":100})), 16);
        assert_eq!(
            read(&g).payload,
            json!({"method":"GET","path":"/mygs/v1/controller-session","hostId":"p"})
        )
    }
}
