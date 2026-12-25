use super::*;
mod motion;
mod shots;
use crate::state::game_panel::{Panel, PanelThen};
use crate::state::titles::Game;
fn session(generation: u32) -> Session {
    Session {
        game: "a".repeat(64),
        generation: json!(generation),
    }
}
fn ready(page: Value, values: Value) -> Live {
    let mut state = Live::default();
    drop(state.update(Msg::Status(Ok(Some(session(1))))));
    drop(state.update(Msg::Loaded(state.epoch, Ok(Content { page, values }))));
    state
}
#[test]
fn a_section_is_one_group_under_its_title() {
    let page = json!({"sections":[{"title":"Playback","surface":"overlay","items":[
        {"id":"a","kind":"switch","restart":"live","value":true},
        {"id":"note","kind":"info","text":"Hi"},
        {"id":"run","kind":"button"},
        {"id":"b","kind":"switch","restart":"live","value":true},
        {"id":"c","kind":"switch","restart":"next_launch","visible_if":{"key":"a","equals":true}}
    ]}]});
    let groups = rows::page_groups(Language::En, &page);
    assert_eq!(
        groups
            .iter()
            .map(|g| (&*g.title, g.rows.len()))
            .collect::<Vec<_>>(),
        [("Playback", 5)]
    );
    assert_eq!(groups[0].rows[2].reason, "After restart");
    assert_eq!(groups[0].rows[4].reason, "After restart");
}
#[test]
fn virtual_controller_uses_game_scope_and_reset() {
    for (values, expected, changed) in [
        (json!({}), "Automatic", false),
        (
            json!({"input.virtual_pad":{"value":"auto","automatic":"switch_pro"}}),
            "Automatic (Switch Pro)",
            false,
        ),
        (
            json!({"input.virtual_pad":{"value":"dualsense","source":"game"}}),
            "DualSense",
            true,
        ),
    ] {
        let mut state = ready(json!({"sections":[]}), values);
        let i = state.rows().position(|r| r.id == rows::PAD).unwrap() + 1;
        state.select(i);
        let pad = state.current().unwrap();
        assert_eq!(pad.label, "Virtual controller");
        assert_eq!(pad.display(), expected);
        assert_eq!(pad.changed(), changed);
        assert!(!pad.options.iter().any(|o| o.1 == "Plain"));
        assert_eq!(
            pad.write("g", Value::Null).args,
            json!({"gameId":"g","key":rows::PAD,"value":null,"scope":"game"})
        );
        let boxes = crate::input::layout_boxes(
            iced::widget::container(state.view())
                .width(window::SIZE.width)
                .height(window::SIZE.height)
                .into(),
        );
        assert_eq!(boxes[0].size(), window::SIZE);
    }
}
#[test]
fn panel_live_hook_adopts_only_acknowledged_values_on_partial_refusal() {
    let game = Game {
        id: session(1).game,
        host_id: "local".into(),
        source: "local".into(),
        online: true,
        title: "Fixture".into(),
        raw: json!({"running":true}),
    };
    let (mut p, _) = Panel::open(&game, &Value::Null);
    let key = "display.fps";
    p.definitions.insert(
        key.into(),
        json!({"scope":"game_on_device","kind":"choice"}),
    );
    p.values
        .insert(key.into(), json!({"value":60,"source":"device"}));
    p.values.insert(
        "display.resolution".into(),
        json!({"value":"1920x1080","source":"device"}),
    );
    let status =
        json!({"local_game_running":true,"running_game_id":game.id,"local_game_generation":1});
    assert!(crate::state::game_panel::live::panel_locked(&game, key));
    let mut call = p.set(key, json!(30)).unwrap();
    for (operation, reply) in [
        ("status", status.clone()),
        (
            "page.get",
            json!({"page":{"standard":{(key):{"level":"honoured","applier":"source","live":"live"}}}}),
        ),
        ("status", status.clone()),
        (
            "session.settings.apply",
            json!({"ok":false,"error":{"code":"live-refused","layer":"game"},"applied":{(key):24},"values":{},"refused":{"display.resolution":"Busy"}}),
        ),
    ] {
        assert_eq!(call.1, operation);
        if operation == "session.settings.apply" {
            assert_eq!(call.2, json!({"hostId":"local","values":{(key):30}}))
        }
        call = p.reply(call.0, Ok(reply), &Value::Null).pop().unwrap();
    }
    assert!(matches!(call.0, PanelThen::Live(_)));
    assert_eq!(p.values[key]["value"], 60);
    p.reply(call.0, Ok(status), &Value::Null);
    assert_eq!(p.values[key], json!({"value":24,"source":"game_on_device"}));
    assert_eq!(
        p.values["display.resolution"],
        json!({"value":"1920x1080","source":"device"})
    );
    assert_eq!(p.error.as_deref(), Some("Game refused the setting"));
}
#[test]
fn reload_and_dismiss_invalidate_replies_even_for_the_same_game() {
    let mut s = ready(json!({"sections":[]}), json!({}));
    let old = s.epoch;
    drop(s.update(Msg::Status(Ok(Some(session(1))))));
    assert_eq!(s.epoch, old);
    drop(s.update(Msg::Status(Ok(Some(session(2))))));
    drop(s.update(Msg::Loaded(
        old,
        Ok(Content {
            page: json!({}),
            values: json!({}),
        }),
    )));
    assert!(s.groups.is_empty());
    assert_eq!(s.session, Some(session(2)));
    drop(s.update(Msg::Status(Ok(None))));
    assert!(s.session.is_none());
    assert_eq!(
        Session::parse(&json!({"local_game_running":true,"running_game_id":""})),
        None
    );
}
#[test]
fn settings_that_cannot_be_read_say_so_and_can_be_tried_again() {
    use crate::test_support::texts;
    let mut s = Live::default();
    drop(s.update(Msg::Status(Ok(Some(session(1))))));
    assert_eq!(texts(s.view()), ["Resume", ""], "placeholders");
    for (failure, line) in [
        (Failure::InvalidPage, "Could not read the game's settings"),
        (
            Failure::Bridge(Op::Resolve),
            "Could not read your saved settings",
        ),
    ] {
        drop(s.update(Msg::Loaded(s.epoch, Err(failure))));
        assert_eq!(texts(s.view()), ["Resume", line, "Retry", ""]);
        // The same game goes on: nothing but Retry reads its settings once more.
        drop(s.update(Msg::Status(Ok(Some(session(1))))));
        for _ in 0..2 {
            drop(s.update(Msg::Nav("down")));
        }
        let old = s.epoch;
        drop(s.update(Msg::Nav("confirm")));
        assert_eq!((s.epoch, s.error), (old + 1, ""));
        drop(s.update(Msg::Nav("confirm")));
        assert!(s.session.is_some(), "a second press does not close it");
    }
    let content = Content {
        page: json!({"standard":{"display.fps":{"level":"honoured","live":"live","applier":"source"}}}),
        values: json!({"display.fps":{"value":60}}),
    };
    drop(s.update(Msg::Loaded(s.epoch, Ok(content))));
    assert!(s.current().is_some());
    // A press meant for Retry reaches no row; one that comes later does.
    for (action, later) in [("confirm", false), ("right", false), ("confirm", true)] {
        if later {
            s.came = s.came.map(|at| at - Duration::from_secs(1));
        }
        drop(s.update(Msg::Nav(action)));
        assert!(s.pending.is_none());
        assert_eq!(s.menu.is_some(), later, "{action}");
    }
    // Without the host there is no game to read, and the overlay asks by itself.
    drop(s.update(Msg::Status(Err(Failure::Bridge(Op::Status)))));
    assert_eq!(texts(s.view()), ["Resume", "Could not reach the host", ""]);
}
#[test]
fn no_name_tag_or_value_of_a_row_is_cut() {
    let mut s = ready(
        json!({"standard":{"display.resolution":{"level":"honoured","live":"live","applier":"source"}}}),
        json!({"streaming.microphone":{"value":true,"source":"game_on_device"}}),
    );
    drop(s.update(Msg::Screen(Some("1920x1080".into()))));
    let words = crate::test_support::texts(s.view());
    for word in ["1920 × 1080 (current screen)", "Changed", "Default"] {
        assert!(words.iter().any(|w| w == word), "{word}: {words:?}");
    }
    // The room of a value between its arrows, and of a name beside Reset, over its tag.
    let fits = |words: &str, room: f32, high: f32| {
        let size = |w: &str, room| ui::measure(w, tokens::face(650), tokens::TYPE_14, 1.3, room);
        let whole = words
            .split(' ')
            .all(|w| size(w, f32::INFINITY).width <= room);
        whole && size(words, room).height <= high
    };
    for row in s.rows() {
        let value = row.display();
        assert!(fits(&value, 104., tokens::ROW_HEIGHT), "{value}");
        let high = tokens::ROW_HEIGHT - tokens::TYPE_16;
        assert!(fits(&row.label, 97., high), "{}", row.label);
    }
}
#[test]
fn a_very_long_name_or_value_stays_in_its_own_row() {
    use crate::test_support::Stage;
    let long = "A very long word or two from an emulator ".repeat(12);
    let draw = |label: &str, value: &str, kind: &str| {
        let item = json!({"id":"long","kind":kind,"label":label,"restart":"live","text":value,
            "value":value,"options":[{"value":value,"label":value}]});
        let next =
            json!({"id":"next","kind":"switch","label":"Next","restart":"live","value":true});
        let page =
            json!({"sections":[{"title":"Emulator","surface":"overlay","items":[item, next]}]});
        let mut s = ready(page, json!({}));
        s.groups.drain(..s.groups.len() - 1);
        s.accessibility.activate(true);
        let mut stage = Stage::new(s.size);
        let next = stage.find(s.view(), "row:2").unwrap();
        let shot = stage.shot(s.view(), 0., None).0;
        let top = next.y as u32;
        let below = image::imageops::crop_imm(&shot, 0, top, s.size.width as u32, 60).to_image();
        (next, below)
    };
    for kind in ["info", "choice"] {
        let short = draw("Name", "Value", kind);
        for (label, value) in [(&*long, "Value"), ("Name", &*long), (&*long, &*long)] {
            let drawn = draw(label, value, kind);
            assert_eq!(drawn.0, short.0, "{kind}: the next row moved");
            assert!(
                drawn.1 == short.1,
                "{kind}: something lies over the next row"
            );
        }
    }
}
#[test]
fn a_press_on_a_row_never_reaches_the_one_that_has_taken_its_place() {
    use crate::test_support::Stage;
    let page = |ids: &[&str]| {
        let item =
            |id: &&str| json!({"id":id,"kind":"switch","label":id,"restart":"live","value":true});
        let items: Vec<_> = ids.iter().map(item).collect();
        let page = json!({"sections":[{"title":"Emulator","surface":"overlay","items":items}]});
        let mut s = ready(page, json!({}));
        s.groups.drain(..s.groups.len() - 1);
        s.accessibility.activate(true);
        s
    };
    let old = page(&["a", "b"]);
    for (ids, counts) in [(["a", "b"], true), (["a", "c"], false), (["b", "a"], false)] {
        let mut stage = Stage::new(old.size);
        let at = stage.find(old.view(), "row:2").unwrap().center();
        stage.mouse(old.view(), true, at);
        let sent = stage.mouse(page(&ids).view(), false, at);
        let pressed = sent.iter().any(|m| matches!(m, Msg::Press(_)));
        assert_eq!(pressed, counts, "{ids:?}: {sent:?}");
    }
}
#[test]
fn an_arabic_value_of_one_line_stays_between_its_arrows() {
    use crate::test_support::Stage;
    // The end of the first row, from its left arrow on.
    let draw = |language| {
        let mut s = ready(json!({}), json!({}));
        s.language = language;
        s.rebuild();
        s.accessibility.activate(true);
        let mut stage = Stage::new(s.size);
        let row = stage.find(s.view(), "row:1").unwrap();
        let shot = stage.shot(s.view(), 0., None).0;
        let control = 4. * tokens::SPACE_10;
        // The row ends at the left in Arabic.
        let left = match language {
            Language::En => row.x + row.width - tokens::SPACE_4 - tokens::LINE - control,
            Language::Ar => row.x + tokens::SPACE_4 + tokens::LINE,
        };
        let part = move |from: f32, wide: f32| {
            let (x, y) = ((left + from) as u32, row.y as u32 + 2);
            let high = tokens::ROW_HEIGHT as u32 - 4;
            image::imageops::crop_imm(&shot, x, y, wide as u32, high).to_image()
        };
        let arrow = tokens::ARROW_WIDTH;
        let ends = [part(0., arrow), part(control - arrow, arrow)];
        (ends, part(arrow, control - 2. * arrow))
    };
    let (english, arabic) = (draw(Language::En), draw(Language::Ar));
    assert!(english.0 == arabic.0, "something lies over an arrow");
    let ink = |shot: &image::RgbaImage| {
        let ground = shot.get_pixel(0, 0);
        let ink = shot
            .enumerate_pixels()
            .filter(|(.., pixel)| *pixel != ground);
        let ink: Vec<_> = ink.map(|(x, ..)| x).collect();
        (*ink.iter().min().unwrap(), *ink.iter().max().unwrap())
    };
    let ((first, last), wide) = (ink(&arabic.1), arabic.1.width());
    assert!(
        first.abs_diff(wide - 1 - last) < 4,
        "{first} to {last} of {wide}"
    );
}
#[test]
fn only_the_changed_row_says_applying_and_the_rest_stay_as_they_are() {
    use crate::test_support::texts;
    let mut s = ready(
        json!({"standard":{"display.fps":{"level":"honoured","live":"live","applier":"source"}}}),
        json!({"display.fps":{"value":60}}),
    );
    let boxes = |s: &Live| crate::input::layout_boxes(s.view()).len();
    drop(s.update(Msg::Nav("down")));
    let (rows, parts) = (texts(s.view()), boxes(&s));
    drop(s.update(Msg::Nav("right")));
    assert!(s.pending.is_some());
    let busy = texts(s.view());
    let more = busy.iter().filter(|w| !rows.contains(w));
    assert_eq!(more.collect::<Vec<_>>(), ["Applying"]);
    assert!(boxes(&s) > parts, "no row lost its arrows");
    // Nothing else is taken meanwhile, and the word goes with the reply.
    let sent = s.pending.clone().unwrap().args;
    let reset = s.rows().count();
    drop(s.update(Msg::Reset(reset)));
    drop(s.update(Msg::Nav("right")));
    assert_eq!(s.pending.as_ref().unwrap().args, sent);
    let reply = json!({"ok": true, "applied": {"display.fps": 90}});
    drop(s.update(Msg::Done(s.epoch, Ok(Response::Applied(reply)))));
    assert!(!texts(s.view()).iter().any(|w| w.starts_with("Applying")));
}
/// In Arabic the arrow at the left is the next value, and Left is what it does.
#[test]
fn left_and_right_do_what_the_overlay_draws_there() {
    let options = [1, 2, 3].map(|n| json!({"value": n, "label": format!("Option {n}")}));
    let page = json!({"sections":[{"title":"Emulator","surface":"overlay","items":[
        {"id":"pick","kind":"choice","label":"Pick","restart":"live","value":2,"options":options},
        {"id":"on","kind":"switch","label":"On","restart":"live","value":false},
        {"id":"off","kind":"switch","label":"Off","restart":"live","value":true},
        {"id":"dim","kind":"slider","label":"Dim","restart":"live","value":10,"min":0,"max":100,"step":5}
    ]}]});
    for (language, left, side) in [(Language::En, -1, "right"), (Language::Ar, 1, "left")] {
        let on = |id: &str| {
            let mut s = ready(page.clone(), json!({}));
            s.language = language;
            s.rebuild();
            s.groups.drain(..s.groups.len() - 1);
            let row = s.rows().position(|r| r.id == id).unwrap() + 1;
            s.select(row);
            (s, row)
        };
        let sent = |id: &str, msg: Msg| {
            let mut s = on(id).0;
            drop(s.update(msg));
            s.pending.map(|write| write.args["values"][id].clone())
        };
        let (mut s, row) = on("pick");
        s.accessibility.activate(true);
        let mut stage = crate::test_support::Stage::new(s.size);
        let place = stage.find(s.view(), &format!("row:{row}")).unwrap();
        let mut arrows = vec![];
        let mut x = place.x;
        while x < place.x + place.width {
            let at = iced::Point::new(x, place.center_y());
            stage.mouse(s.view(), true, at);
            let hit = stage.mouse(s.view(), false, at);
            arrows.extend(hit.iter().filter_map(|m| match m {
                Msg::Adjust(_, by) => Some(*by),
                _ => None,
            }));
            x += tokens::ARROW_WIDTH / 2.;
        }
        assert_eq!(arrows.first(), Some(&left), "{language:?}");
        assert_eq!(arrows.last(), Some(&-left), "{language:?}");
        // The open slider, pressed near its left end.
        let (mut s, row) = on("dim");
        s.accessibility.activate(true);
        drop(s.update(Msg::Press(row)));
        let mut stage = crate::test_support::Stage::new(s.size);
        let place = stage.find(s.view(), &format!("row:{row}")).unwrap();
        let near = place.x + tokens::SPACE_5 + tokens::SPACE_2;
        let lines = place.height + tokens::SPACE_12;
        let asked = (0..lines as i32 / 4).find_map(|n| {
            let at = iced::Point::new(near, place.y + n as f32 * tokens::SPACE_1);
            let sent = stage.mouse(s.view(), true, at);
            sent.into_iter().find_map(|m| match m {
                Msg::Slide(to) => Some(to),
                _ => None,
            })
        });
        let high = asked.expect("the row has opened as a slider") > 50.;
        assert_eq!(high, language == Language::Ar);
        for (action, by) in [("left", left), ("right", -left)] {
            let drawn = sent("pick", Msg::Adjust(on("pick").1, by));
            assert_eq!(drawn, Some(json!(2 + by)));
            assert_eq!(sent("pick", Msg::Nav(action)), drawn, "{action}");
            assert_eq!(sent("pick", Msg::Pad(action)), drawn, "{action}");
            // The knob stands at `side` when the switch is on.
            let turns = action == side;
            assert_eq!(sent("on", Msg::Nav(action)), turns.then_some(json!(true)));
            assert_eq!(
                sent("off", Msg::Nav(action)),
                (!turns).then_some(json!(false))
            );
            // A slider has more where a choice has the next one.
            let mut s = on("dim").0;
            drop(s.update(Msg::Nav(action)));
            let to = 10 + 5 * by;
            assert_eq!(s.staged.unwrap().1.as_f64(), Some(f64::from(to)));
        }
    }
}
#[test]
fn an_arabic_overlay_has_none_of_its_own_words_in_english() {
    let mut s = Live {
        language: Language::Ar,
        ..Live::default()
    };
    drop(s.update(Msg::Status(Ok(Some(session(1))))));
    drop(s.update(Msg::Loaded(s.epoch, Err(Failure::InvalidPage))));
    let mut words = crate::test_support::texts(s.view());
    drop(s.update(Msg::Press(1)));
    let content = Content {
        page: json!({"standard":{"display.resolution":{"level":"honoured","live":"live","applier":"source"}}}),
        values: json!({"streaming.microphone":{"value":true,"source":"game_on_device"}}),
    };
    drop(s.update(Msg::Loaded(s.epoch, Ok(content))));
    drop(s.update(Msg::Screen(Some("1920x1080".into()))));
    s.select(2);
    words.extend(crate::test_support::texts(s.view()));
    // Without the mark that turns a line round.
    let words: Vec<_> = words.iter().map(|w| w.replace('\u{200f}', "")).collect();
    for key in [
        "common.resume",
        "common.retry",
        "overlay.noGameSettings",
        "overlay.changed",
        "overlay.afterRestart",
        "overlay.autoBitrate",
        "overlay.sound",
        "context.default",
    ] {
        assert!(words.contains(&t(Language::Ar, key)), "{key}: {words:?}");
    }
    let latin = |w: &&String| w.split(' ').any(|w| w.len() > 5 && w.is_ascii());
    assert_eq!(words.iter().find(latin), None, "{words:?}");
}
#[test]
fn page_values_are_acknowledged_and_visibility_follows_them() {
    let mut s = ready(
        json!({"sections":[{"surface":"overlay","items":[
            {"kind":"switch","id":"a","value":true,"restart":"live"},
            {"kind":"switch","id":"b","value":false,"visible_if":{"key":"a","equals":true}}
        ]}]}),
        json!({}),
    );
    let i = s.rows().position(|r| r.id == "a").unwrap() + 1;
    drop(s.update(Msg::Press(i)));
    assert_eq!(
        s.pending.as_ref().unwrap().args,
        json!({"hostId":"local","values":{"a":false}})
    );
    drop(s.update(Msg::Press(i + 1)));
    assert_eq!(s.current().unwrap().reason, "After restart");
    drop(s.update(Msg::Done(
        s.epoch,
        Ok(Response::Applied(
            json!({"ok":false,"values":{"a":false},"error":{"code":"storage"}}),
        )),
    )));
    assert_eq!(s.error, "live.appliedNotSaved");
    assert!(!s.rows().any(|r| r.id == "b"));
}
#[test]
fn live_support_limits_and_receiver_sizes() {
    let mut s = ready(
        json!({"standard":{
           "display.resolution":{"level":"honoured","live":"live","applier":"source"},
           "display.fps":{"level":"honoured","live":"reconnect","applier":"source","values":[30,60]},
           "display.hdr":{"level":"honoured","live":"live","applier":"mygs"}
        }}),
        json!({"display.fps":{"value":90}}),
    );
    drop(s.update(Msg::Screen(Some("1920x1080".into()))));
    let rows = &s.groups[0].rows;
    assert_eq!(rows[0].display(), "1920 × 1080 (current screen)");
    assert_eq!(rows[1].reason, "On reconnect");
    assert_eq!(rows[1].value, 60);
    assert_eq!(rows[2].reason, "After restart");
    assert_eq!(
        live::resolution(
            Language::En,
            &json!({"running":true,"resolution":{"game":[3840,2160],"stream":[1920,1080]}})
        ),
        "Game: 3840 × 2160 · Stream: 1920 × 1080"
    );
    assert_eq!(
        live::resolution(
            Language::En,
            &json!({"running":true,"resolution":{"stream":[800,600]}})
        ),
        "Stream: 800 × 600"
    );
}

#[test]
fn a_size_in_an_arabic_sentence_keeps_its_order() {
    let mut s = Live {
        language: Language::Ar,
        ..Live::default()
    };
    drop(s.update(Msg::Status(Ok(Some(session(1))))));
    let content = Content {
        page: json!({"standard":{
            "display.resolution":{"level":"honoured","live":"live","applier":"source"},
            "perf.upscaling":{"level":"honoured","default":true},
            "perf.upscaler":{"level":"honoured","choices":[{"value":"abc","label":"Custom"}]},
            "perf.render_scale":{"level":"honoured","choices":[{"value":75,"label":"Quality"}],"render_sizes":["1440x820"]}
        }}),
        values: json!({}),
    };
    drop(s.update(Msg::Loaded(s.epoch, Ok(content))));
    drop(s.update(Msg::Screen(Some("1920x1080".into()))));
    let shown: Vec<_> = s.rows().map(Row::display).collect();
    for size in ["1920 × 1080", "1440x820"] {
        let size = format!("\u{2066}{size}\u{2069}");
        assert!(shown.iter().any(|v| v.contains(&size)), "{size}: {shown:?}");
    }
    let sizes = json!({"running":true,"resolution":{"game":[3840,2160],"stream":[1920,1080]}});
    let line = live::resolution(Language::Ar, &sizes);
    assert_eq!(line.matches('\u{2066}').count(), 2, "{line}");
    assert!(line.contains("\u{2066}3840 × 2160\u{2069}"));
}

#[test]
fn slider_batches_moves_and_bitrate_auto_uses_the_registry_key() {
    let mut s = ready(
        json!({"sections":[]}),
        json!({"streaming.bitrate":{"value":20,"source":"game_on_device"}}),
    );
    let rate = s.rows().position(|r| r.id == "streaming.bitrate").unwrap() + 1;
    let auto = s.rows().find(|r| r.id == "auto-bitrate").unwrap();
    assert_eq!(auto.write("a", json!(true)).args["value"], 0);
    assert_eq!(auto.write("a", json!(false)).args["value"], 20);
    assert_eq!(auto.write("a", Value::Null).args["value"], Value::Null);
    drop(s.update(Msg::Press(rate)));
    assert_eq!(s.slider, Some(rate));
    for _ in 0..2 {
        drop(s.update(Msg::Nav("right")))
    }
    drop(s.update(Msg::Flush(s.epoch, 1)));
    assert!(s.pending.is_none());
    drop(s.update(Msg::Nav("confirm")));
    assert_eq!(s.pending.as_ref().unwrap().args["value"], 45);
    assert_eq!(s.current().unwrap().value, 20);
}
#[test]
fn closing_sends_the_staged_value_and_leaves_when_it_is_saved() {
    for close in [Msg::Dismiss, Msg::Nav("back")] {
        let mut s = ready(
            json!({"sections":[]}),
            json!({"streaming.bitrate":{"value":20,"source":"game_on_device"}}),
        );
        let rate = s.rows().position(|r| r.id == "streaming.bitrate").unwrap() + 1;
        drop(s.update(Msg::Adjust(rate, 1)));
        drop(s.update(close.clone()));
        let sent = s.pending.clone().expect("the staged value is sent");
        assert_ne!(sent.args["value"], 20);
        // A second press does not give the change up.
        drop(s.update(close));
        assert_eq!(s.pending.as_ref().unwrap().args, sent.args);
        drop(s.update(Msg::Done(s.epoch, Ok(Response::Saved(json!({}))))));
        assert!(s.session.is_none(), "it left");
    }
    let mut s = ready(json!({"sections":[]}), json!({}));
    drop(s.update(Msg::Dismiss));
    assert!(s.session.is_none(), "nothing to send: at once");
}
/// A page with a slider and a folder, the slider focused.
fn slider_and_path() -> Live {
    let mut s = ready(
        json!({"sections":[{"title":"Emulator","surface":"overlay","items":[
            {"id":"dim","kind":"slider","label":"Dim","restart":"live","value":10,"min":0,"max":100,"step":5},
            {"id":"glow","kind":"slider","label":"Glow","restart":"live","value":10,"min":0,"max":100,"step":5},
            {"id":"dir","kind":"path","label":"Folder","restart":"live","value":"/a"}
        ]}]}),
        json!({}),
    );
    let dim = s.rows().position(|r| r.id == "dim").unwrap() + 1;
    s.select(dim);
    s
}
#[test]
fn a_slider_moved_while_a_change_is_on_its_way_sends_its_last_value_after_it() {
    let sent = |s: &Live| s.pending.as_ref().map(|w| w.args["values"].clone());
    let done = |s: &mut Live, value: i32| {
        let reply = json!({"ok": true, "values": {"dim": value}});
        drop(s.update(Msg::Done(s.epoch, Ok(Response::Applied(reply)))));
    };
    for closes in [false, true] {
        let mut s = slider_and_path();
        drop(s.update(Msg::Nav("right")));
        drop(s.update(Msg::Flush(s.epoch, s.revision)));
        assert_eq!(sent(&s), Some(json!({"dim": 15})));
        for _ in 0..2 {
            drop(s.update(Msg::Nav("right")));
        }
        // Its own pause is over before the reply comes, and another slider has to wait.
        drop(s.update(Msg::Flush(s.epoch, s.revision)));
        drop(s.update(Msg::Nav("down")));
        drop(s.update(Msg::Nav("right")));
        if closes {
            drop(s.update(Msg::Dismiss));
        }
        assert_eq!(sent(&s), Some(json!({"dim": 15})));
        done(&mut s, 15);
        let last = sent(&s).expect("the last value goes next");
        assert_eq!(last["glow"], Value::Null);
        assert!(last["dim"].as_f64() > Some(15.), "{last}");
        done(&mut s, last["dim"].as_f64().unwrap() as i32);
        assert_eq!(s.session.is_none(), closes);
        assert!(sent(&s).is_none());
    }
}
#[test]
fn the_row_of_an_open_file_window_says_so_and_closing_keeps_the_waiting_slider() {
    let mut s = slider_and_path();
    let dir = s.rows().position(|r| r.id == "dir").unwrap() + 1;
    let said = |s: &Live| crate::test_support::texts(s.view()).contains(&"Choosing".to_owned());
    assert!(!said(&s));
    drop(s.update(Msg::Press(dir)));
    assert!(said(&s));
    drop(s.update(Msg::Done(s.epoch, Ok(Response::Picked(Value::Null)))));
    assert!(!said(&s) && s.pending.is_none());
    drop(s.update(Msg::Press(dir)));
    drop(s.update(Msg::Adjust(dir - 1, 1)));
    drop(s.update(Msg::Dismiss));
    let write = s.pending.clone().expect("the slider's value is sent");
    assert_eq!(write.op, Op::Apply);
    assert!(write.args["values"]["glow"].as_f64() > Some(10.));
}
#[test]
fn a_change_that_fails_while_closing_keeps_the_overlay_and_a_silent_host_does_not() {
    let staged = || {
        let mut s = ready(
            json!({"sections":[]}),
            json!({"streaming.bitrate":{"value":20,"source":"game_on_device"}}),
        );
        let rate = s.rows().position(|r| r.id == "streaming.bitrate").unwrap() + 1;
        drop(s.update(Msg::Adjust(rate, 1)));
        drop(s.update(Msg::Dismiss));
        s
    };
    let mut s = staged();
    drop(s.update(Msg::Done(s.epoch, Err(Failure::SaveRefused))));
    assert_eq!(s.error, "live.notSaved");
    drop(s.update(Msg::Exit));
    assert!(s.session.is_some(), "the limit of the first press is over");
    drop(s.update(Msg::Dismiss));
    assert!(s.session.is_none());
    let mut s = staged();
    drop(s.update(Msg::Status(Err(Failure::Bridge(Op::Status)))));
    assert!(s.pending.is_some(), "a poll does not drop the change");
    drop(s.update(Msg::Exit));
    assert!(s.session.is_none());
}
// Its pipe is closed in a child test harness: the overlay then ends its own process.
#[test]
fn the_overlay_saves_when_the_tray_closes_it_and_never_stays() {
    use iced::futures::{StreamExt, executor::block_on};
    use std::process::{Command, Stdio};
    const MODE: &str = "MYGS_TEST_OVERLAY_PIPE";
    let Ok(mode) = std::env::var(MODE) else {
        for (mode, saves) in [("saves", true), ("nothing", false), ("hangs", false)] {
            let start = std::time::Instant::now();
            let child = Command::new(std::env::current_exe().unwrap())
                .args(["the_overlay_saves_when_the_tray", "--nocapture"])
                .env(MODE, mode)
                .stdin(Stdio::null())
                .output()
                .unwrap();
            let said = String::from_utf8_lossy(&child.stdout);
            assert!(child.status.success(), "{mode}: {said}");
            assert_eq!(said.contains("sent the change"), saves, "{mode}: {said}");
            assert!(!said.contains("test result"), "it ended itself: {said}");
            assert!(start.elapsed() < Duration::from_secs(10), "{mode}");
        }
        return;
    };
    let mut s = ready(
        json!({"sections":[]}),
        json!({"streaming.bitrate":{"value":20,"source":"game_on_device"}}),
    );
    if mode == "saves" {
        let rate = s.rows().position(|r| r.id == "streaming.bitrate").unwrap() + 1;
        drop(s.update(Msg::Adjust(rate, 1)));
    }
    let mut closed = Box::pin(owner());
    let message = block_on(closed.next()).unwrap();
    if mode != "hangs" {
        drop(s.update(message));
        assert!(s.pending.is_some());
        println!("sent the change");
        drop(s.update(Msg::Done(s.epoch, Err(Failure::SaveRefused))));
    }
    std::thread::sleep(Duration::from_secs(20));
}
#[test]
fn page_entries_write_the_whole_enabled_list_and_keep_source_order() {
    let s = ready(
        json!({"sections":[{"surface":"overlay","items":[
            {"kind":"toggle_list","value":["b"],"id":"mods","restart":"live","entries":[{"id":"a","label":"A"},{"id":"b","label":"B"}]},
            {"kind":"rows","id":"summary","rows":[{"label":"Source","value":"Local"}]}
        ]}]}),
        json!({}),
    );
    let first = s.rows().find(|r| r.id == "mods.a").unwrap();
    assert_eq!(
        first.write("a", json!(true)).args["values"],
        json!({"mods":["a","b"]})
    );
    assert_eq!(s.rows().last().unwrap().display(), "Local");
}
#[test]
fn errors_release_the_pending_row_and_status_failure_discards_old_state() {
    let mut s = ready(json!({"sections":[]}), json!({}));
    let mic = s
        .rows()
        .position(|r| r.id == "streaming.microphone")
        .unwrap()
        + 1;
    drop(s.update(Msg::Press(mic)));
    drop(s.update(Msg::Done(s.epoch, Err(Failure::SaveRefused))));
    assert!(s.pending.is_none());
    assert_eq!(s.error, "live.notSaved");
    drop(s.update(Msg::Status(Err(Failure::Bridge(Op::Status)))));
    assert_eq!(s.error, "overlay.noHost");
    assert!(s.groups.is_empty());
    assert_eq!(s.focus, 0);
}

#[test]
fn announced_upscaling_defaults_label_the_render_size_without_allowing_a_live_write() {
    let s = ready(
        json!({"standard":{
            "display.resolution":{"level":"honoured","live":"live","applier":"source"},
            "perf.upscaling":{"level":"honoured","default":true},
            "perf.upscaler":{"level":"honoured","choices":[{"value":"abc","label":"Custom"}]},
            "perf.render_scale":{"level":"honoured","choices":[{"value":75,"label":"Quality"}],"render_sizes":["1400x800","1440x820"]}
        }}),
        json!({"display.resolution":{"value":"1920x1080"}}),
    );
    let row = s.rows().find(|r| r.id == "perf.render_scale").unwrap();
    assert_eq!(row.display(), "Quality · 75% (1440x820)");
    assert_eq!(row.reason, "After restart");
}
#[test]
fn controller_choice_transition_uses_the_shared_curve_and_stops_at_the_list_edges() {
    let mut s = ready(
        json!({"standard":{"display.fps":{"level":"honoured","live":"live","applier":"source"}}}),
        json!({}),
    );
    for key in ["down", "confirm"] {
        drop(s.update(Msg::Nav(key)))
    }
    let start = s.menu_start.unwrap();
    drop(s.update(Msg::Tick(start + tokens::MOTION_MICRO / 2)));
    assert_eq!(s.transition.value, ui::motion::ease(0.5));
    for _ in 0..2 {
        drop(s.update(Msg::Nav("up")))
    }
    assert_eq!(s.menu, Some(0));
    drop(s.update(Msg::Nav("back")));
    assert!(s.menu.is_none() && s.session.is_some(), "the list first");
    drop(s.update(Msg::Nav("back")));
    assert!(s.session.is_none());
}

/// One row of the page that takes `kind`, focused.
fn typed(kind: &str, value: Value) -> Live {
    let mut s = ready(
        json!({"sections":[{"surface":"overlay","items":[
            {"id":"a","label":"Value","kind":kind,"restart":"live","value":value,"max":9}
        ]}]}),
        json!({}),
    );
    let i = s.rows().position(|r| r.id == "a").unwrap() + 1;
    s.select(i);
    s
}

#[test]
fn a_pad_types_in_the_overlay_and_b_leaves_one_layer_at_a_time() {
    use crate::osk::Key;
    let pad = |s: &mut Live, action| drop(s.update(Msg::Pad(action)));
    for (kind, value, lines) in [("text", json!("Den"), false), ("list", json!(["-a"]), true)] {
        let mut s = typed(kind, value);
        pad(&mut s, "confirm");
        assert_eq!(
            s.typing.as_ref().map(|osk| osk.lines),
            Some(lines),
            "{kind}"
        );
        let before = s.field().unwrap().0;
        // The lit key is 1; a press types it.
        pad(&mut s, "confirm");
        drop(s.update(Msg::Key(if lines { Key::Line } else { Key::Space })));
        let after = before + if lines { "1\n" } else { "1 " };
        assert_eq!(s.field().unwrap().0, after, "{kind}");
        pad(&mut s, "back");
        assert!(s.typing.is_none());
        assert_eq!(s.field().unwrap().0, after, "{kind}: B keeps it");
        pad(&mut s, "up");
        assert!(s.typing.is_some(), "{kind}: Up from Done types on");
        pad(&mut s, "back");
        pad(&mut s, "back");
        assert!(s.draft.is_none() && s.session.is_some() && s.pending.is_none());
        pad(&mut s, "back");
        assert!(s.session.is_none(), "{kind}: then the overlay");
    }
}

#[test]
fn a_value_that_cannot_be_saved_keeps_the_keyboard_and_a_key_opens_none() {
    use crate::osk::Key;
    let mut s = typed("number", json!(4));
    drop(s.update(Msg::Pad("confirm")));
    drop(s.update(Msg::Key(Key::Char('4'))));
    drop(s.update(Msg::Key(Key::Done)));
    assert_eq!(s.error, "Outside range");
    assert!(s.typing.is_some() && s.pending.is_none());
    drop(s.update(Msg::Key(Key::Delete)));
    drop(s.update(Msg::Key(Key::Delete)));
    drop(s.update(Msg::Key(Key::Char('5'))));
    drop(s.update(Msg::Key(Key::Done)));
    assert!(s.typing.is_none() && s.draft.is_none());
    assert_eq!(s.pending.unwrap().args["values"], json!({"a": 5}));

    let mut s = typed("text", json!("Den"));
    drop(s.update(Msg::Nav("confirm")));
    assert!(
        s.draft.is_some() && s.typing.is_none(),
        "a keyboard types itself"
    );
}

#[test]
fn keyboard_skips_modified_arrows_and_repeat_escape_and_tabs_to_reset() {
    use keyboard::{
        Key, Modifiers,
        key::{Code, Named, Physical},
    };
    let press = |name, modifiers, repeat| {
        key(
            Event::Keyboard(keyboard::Event::KeyPressed {
                key: Key::Named(name),
                modified_key: Key::Named(name),
                physical_key: Physical::Code(Code::ArrowDown),
                modifiers,
                repeat,
                location: keyboard::Location::Standard,
                text: None,
            }),
            event::Status::Ignored,
            iced::window::Id::unique(),
        )
    };
    assert!(press(Named::ArrowDown, Modifiers::CTRL, false).is_none());
    assert!(press(Named::Escape, Modifiers::empty(), true).is_none());
    assert!(matches!(
        press(Named::Escape, Modifiers::empty(), false),
        Some(Msg::Nav("back"))
    ));
    let mut s = ready(
        json!({"sections":[]}),
        json!({"streaming.video_codec":{"value":"hevc","source":"game_on_device"}}),
    );
    for k in [Named::ArrowDown, Named::Tab, Named::Enter] {
        drop(s.update(press(k, Modifiers::empty(), false).unwrap()));
    }
    let write = s.pending.unwrap();
    assert_eq!(write.op, Op::Set);
    assert_eq!(write.args["key"], "streaming.video_codec");
    assert_eq!(write.args["value"], Value::Null);
}
#[test]
fn reorder_only_sends_enabled_entries_from_the_grabbed_list() {
    for drag in [true, false] {
        let mut s = ready(
            json!({"sections":[{"surface":"overlay","items":[
                {"kind":"toggle_list","value":["a","c"],"id":"mods","orderable":true,"restart":"live","entries":[{"id":"a","label":"A"},{"id":"b","label":"B"},{"id":"c","label":"C"}]}
            ]}]}),
            json!({}),
        );
        let i = s.rows().position(|r| r.id == "mods.c").unwrap() + 1;
        let actions = if drag {
            vec![Msg::Drag(i), Msg::Hover(i - 2), Msg::Release]
        } else {
            vec![
                Msg::Hold(i),
                Msg::Nav("up"),
                Msg::Nav("up"),
                Msg::Nav("confirm"),
            ]
        };
        for action in actions {
            drop(s.update(action))
        }
        assert_eq!(s.pending.unwrap().args["values"], json!({"mods":["c","a"]}));
    }
}

#[test]
fn accesskit_overlay_exposes_resume_options_adjustment_and_status() {
    use accesskit::{Action, Live as Politeness, Role, Toggled};
    let mut state = ready(
        json!({"sections":[{"title":"Playback","surface":"overlay","items":[
            {"id":"fixture.switch","label":"Fixture switch","kind":"switch","restart":"live","value":true},
            {"id":"fixture.choice","label":"Fixture choice","kind":"choice","restart":"live","value":"a","options":[["a","Alpha"],["b","Beta"]]}
        ]}]}),
        json!({}),
    );
    state.accessibility.activate(true);
    let read = |state: &Live| {
        crate::accessibility::tests::collect_view(state.view(), state.size).snapshot(
            "MyGS Live Overlay",
            "fixture",
            Some(&state.focus_key()),
            None,
            "",
            1.,
        )
    };
    let top = read(&state);
    assert!(top.tree.nodes.iter().any(|(id, n)| *id == top.tree.focus
        && n.label() == Some("Resume")
        && n.supports_action(Action::Click)));
    let index = state.rows().position(|r| r.id == "fixture.switch").unwrap() + 1;
    state.select(index);
    let focused = read(&state);
    assert!(
        focused
            .tree
            .nodes
            .iter()
            .any(|(id, n)| *id == focused.tree.focus
                && n.role() == Role::Switch
                && n.toggled() == Some(Toggled::True))
    );
    let index = state.rows().position(|r| r.id == "fixture.choice").unwrap() + 1;
    state.select(index);
    state
        .groups
        .iter_mut()
        .flat_map(|g| &mut g.rows)
        .find(|r| r.id == "fixture.choice")
        .unwrap()
        .options = vec![(json!("a"), "Alpha".into()), (json!("b"), "Beta".into())];
    state.menu_at(0);
    state.error = "Overlay fixture error";
    let menu = read(&state);
    assert!(
        menu.tree
            .nodes
            .iter()
            .any(|(_, n)| n.role() == Role::ListBox && n.label() == Some("Fixture choice"))
    );
    assert!(menu.tree.nodes.iter().any(|(id, n)| *id == menu.tree.focus
        && n.role() == Role::ListBoxOption
        && n.label() == Some("Alpha")
        && n.is_selected() == Some(true)));
    assert!(
        menu.tree
            .nodes
            .iter()
            .any(|(_, n)| n.live() == Some(Politeness::Assertive)
                && n.label() == Some("Overlay fixture error"))
    );
    assert!(
        !menu
            .tree
            .nodes
            .iter()
            .any(|(_, n)| n.label() == Some("Resume"))
    );
}
