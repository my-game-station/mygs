//! PadArt.svelte. The model paths are exported from padModels.ts. Only the
//! checked model data and numeric sensor values enter SVG markup.
use super::*;
use crate::i18n::tr;
use iced::widget::{column, stack, svg};
use std::fmt::Write;
use std::sync::LazyLock;
static MODELS: LazyLock<Value> =
    LazyLock::new(|| serde_json::from_str(include_str!("models.json")).unwrap());
pub(super) fn model(pad: &Value) -> &'static Value {
    let key = pad["family"].as_str().unwrap_or_default();
    MODELS.get(key).unwrap_or(&MODELS["generic"])
}
pub(super) fn css(c: iced::Color) -> String {
    let [r, g, b, _] = c.into_rgba8();
    format!("#{r:02x}{g:02x}{b:02x}")
}
fn num(v: &Value) -> f64 {
    v.as_f64().unwrap_or_default()
}
fn xy(v: &Value) -> (f64, f64) {
    (num(&v[0]), num(&v[1]))
}
fn axis(r: &Value, i: usize) -> f64 {
    num(&r["axes"][i]).clamp(-1., 1.)
}
fn value(r: &Value, i: usize) -> f64 {
    num(&r["buttons"][i]).clamp(0., 1.)
}
const MIRROR: &str = "translate(240 0) scale(-1 1)";
fn drawing(
    m: &Value,
    r: &Value,
    p: Palette,
    light: Option<&str>,
    tested: Option<&[bool]>,
) -> String {
    let callouts = tested.is_some();
    let view = if callouts {
        "-66 0 372 170"
    } else {
        "0 0 240 170"
    };
    let mut s = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="{view}" fill="none" stroke-linejoin="round">"#
    );
    let fg = css(p.fg);
    let bg = css(p.bg);
    let accent = css(p.accent);
    let ok = css(p.ok);
    let ink = format!(r#"stroke="{fg}" stroke-opacity=".62""#);
    let faint = format!(r#"stroke="{fg}" stroke-opacity=".34""#);
    let tones = [ok.clone(), css(p.danger), css(p.info), css(p.warn)];
    let key = |i: usize| {
        if !matches!(i, 6 | 7) && value(r, i) > 0.5 {
            return format!(r#"fill="{accent}" fill-opacity=".45" stroke="{accent}""#);
        }
        let stroke = if m["title"] == "Xbox 360" && i < 4 {
            format!("stroke=\"{}\"", tones[i])
        } else if tested.and_then(|v| v.get(i)) == Some(&true) {
            format!("stroke=\"{ok}\"")
        } else {
            ink.clone()
        };
        format!(r#"fill="{bg}" fill-opacity=".3" {stroke}"#)
    };
    for (side, flip) in ["", MIRROR].iter().enumerate() {
        let trigger = m["shoulder"]["trigger"].as_str().unwrap();
        let bumper = m["shoulder"]["bumper"].as_str().unwrap();
        let _ = write!(
            s,
            r#"<g transform="{flip}" stroke-width="1.2"><path d="{trigger}" {}/><path d="{trigger}" fill="{accent}" opacity="{}"/><path d="{bumper}" {}/></g>"#,
            key(6 + side),
            value(r, 6 + side),
            key(4 + side)
        );
    }
    for (k, alpha, w) in [
        ("body", if m["shell"] == "light" { 0.04 } else { 0.07 }, 1.6),
        ("plate", 0.05, 1.1),
    ] {
        if let Some(path) = m[k].as_str() {
            let _ = write!(
                s,
                r#"<path d="{path}" fill="{fg}" fill-opacity="{alpha}" {ink} stroke-width="{w}"/>"#
            );
        }
    }
    for seam in m["seams"].as_array().into_iter().flatten() {
        for flip in ["", MIRROR] {
            let _ = write!(
                s,
                r#"<path d="{}" transform="{flip}" {faint}/>"#,
                seam.as_str().unwrap()
            );
        }
    }
    if m["paddles"] == true {
        let (x, y) = xy(&m["ls"]);
        for (i, flip) in ["", MIRROR].iter().enumerate() {
            let stroke = if value(r, i + 21) > 0.5 {
                format!("stroke=\"{accent}\"")
            } else {
                ink.clone()
            };
            let _ = write!(
                s,
                r#"<g transform="{flip}"><path d="M61 120L55 137" {stroke} stroke-width="3" stroke-linecap="round"/><rect x="{}" y="{}" width="10" height="3.5" rx="1.75" {} stroke-width="1.2"/></g>"#,
                x - 5.,
                y + num(&m["well"]) + 2.,
                key(19 + i)
            );
        }
    }
    for bowl in m["bowls"].as_array().into_iter().flatten() {
        let (x, y) = xy(bowl);
        let _ = write!(s, r#"<circle cx="{x}" cy="{y}" r="{}" {faint}/>"#, bowl[2]);
    }
    if let Some(rad) = m["pods"].as_f64() {
        for k in ["dpad", "face"] {
            let (x, y) = xy(&m[k]);
            let _ = write!(s, r#"<circle cx="{x}" cy="{y}" r="{rad}" {faint}/>"#);
        }
    }
    let light = match light {
        Some("off") => css(p.line),
        Some(c)
            if c.len() == 7
                && c.starts_with('#')
                && c[1..].bytes().all(|v| v.is_ascii_hexdigit()) =>
        {
            c.into()
        }
        _ => css(p.info),
    };
    if let Some(path) = m["touchpadPath"].as_str() {
        let _ = write!(s, r#"<path d="{path}" {} stroke-width="1.2"/>"#, key(17));
        for strip in m["strips"].as_array().into_iter().flatten() {
            let _ = write!(
                s,
                r#"<path d="{}" stroke="{light}" stroke-width="1.2" opacity=".85" stroke-linecap="round"/>"#,
                strip.as_str().unwrap()
            );
        }
        for t in r["touches"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|t| t.is_object())
            .take(2)
        {
            let _ = write!(
                s,
                r#"<circle cx="{}" cy="{}" r="3.5" fill="{accent}" stroke="{fg}" stroke-width=".8"/>"#,
                84. + 72. * num(&t["x"]),
                19. + 34. * num(&t["y"])
            );
        }
    }
    if let Some(bar) = m["lightbar"].as_array() {
        let _ = write!(
            s,
            r#"<path d="M{} {}H{}" stroke="{light}" stroke-width="2" opacity=".85" stroke-linecap="round"/>"#,
            bar[0], bar[1], bar[2]
        );
    }
    if m["speaker"].is_array() {
        let (x, y) = xy(&m["speaker"]);
        for i in 0..9 {
            let _ = write!(
                s,
                r#"<circle cx="{}" cy="{}" r=".8" fill="{fg}" fill-opacity=".34"/>"#,
                x - 6. + 1.5 * i as f64,
                y + if i % 2 == 0 { -1.6 } else { 1.4 }
            );
        }
    }
    let (dx, dy) = xy(&m["dpad"]);
    let _ = write!(
        s,
        r#"<g transform="translate({dx} {dy})" stroke-width="1.2">"#
    );
    if m["dpadStyle"] == "split" {
        let scale = m["dpadScale"].as_f64().unwrap_or(1.);
        for (dir, i) in [12, 15, 13, 14].into_iter().enumerate() {
            let _ = write!(
                s,
                r#"<g transform="scale({scale}) rotate({})"><path d="M-6.6 -16.4Q-6.6 -18.8 -4.2 -18.8L4.2 -18.8Q6.6 -18.8 6.6 -16.4L6.6 -9.6L0 -3L-6.6 -9.6Z" {}/><path fill="{fg}" fill-opacity=".62" d="M0 -15.6L2.2 -12.6L-2.2 -12.6Z"/></g>"#,
                dir * 90,
                key(i)
            );
        }
    } else {
        let mut scale = 0.9;
        if m["dpadStyle"] == "disc" {
            let rad = m["dpadR"].as_f64().unwrap_or(17.);
            scale = (rad / 17.).min(1.);
            let _ = write!(s, r#"<circle r="{rad}" {faint} stroke-width="1"/>"#);
        }
        let _ = write!(s, "<g transform=\"scale({scale})\">");
        for (i, x, y, w, h) in [
            (12, -4.5, -15., 9, 11),
            (13, -4.5, 4., 9, 11),
            (14, -15., -4.5, 11, 9),
            (15, 4., -4.5, 11, 9),
        ] {
            let _ = write!(
                s,
                r#"<rect x="{x}" y="{y}" width="{w}" height="{h}" rx="2" {}/>"#,
                key(i)
            );
        }
        let _ = write!(
            s,
            r#"<rect x="-4.5" y="-4.5" width="9" height="9" fill="{bg}" fill-opacity=".3"/></g>"#
        );
    }
    s.push_str("</g>");
    let (x, y) = xy(&m["face"]);
    let gap = num(&m["faceGap"]);
    let rad = num(&m["faceR"]);
    for (i, (u, v)) in [(0., gap), (gap, 0.), (-gap, 0.), (0., -gap)]
        .into_iter()
        .enumerate()
    {
        let _ = write!(
            s,
            r#"<g transform="translate({} {})"><circle r="{rad}" {} stroke-width="{}"/>"#,
            x + u,
            y + v,
            key(i),
            if m["title"] == "Xbox 360" { 1.6 } else { 1.2 }
        );
        if m["touchpad"] == true {
            let shape = [
                "M-.42 -.42L.42 .42M.42 -.42L-.42 .42",
                "M0 -.5A.5 .5 0 1 1 0 .5A.5 .5 0 1 1 0 -.5",
                "M-.44 -.44H.44V.44H-.44Z",
                "M0 -.56L.56 .4H-.56Z",
            ][i];
            let color = [&tones[2], &tones[1], &accent, &ok][i];
            let _ = write!(
                s,
                r#"<path transform="scale({rad})" stroke="{color}" stroke-width="{}" stroke-linecap="round" d="{shape}"/>"#,
                1.1 / rad
            );
        } else if m["title"] != "Controller" {
            let glyph = glyphs::path(m["labels"][i].as_str().unwrap_or_default());
            let nintendo = m["title"] == "Switch Pro";
            let color = if nintendo { &fg } else { &tones[i] };
            let _ = write!(
                s,
                r#"<path d="{glyph}" fill="{color}" fill-opacity="{}" transform="translate(0 .4) scale({})"/>"#,
                if nintendo { 0.62 } else { 1. },
                rad * 1.3 / 1000.
            );
        }
        s.push_str("</g>");
    }
    let well = num(&m["well"]);
    let cap = num(&m["cap"]);
    let travel = well - cap + 2.;
    for (i, k) in ["ls", "rs"].iter().enumerate() {
        let (x, y) = xy(&m[k]);
        let _ = write!(
            s,
            r#"<circle cx="{x}" cy="{y}" r="{well}" {faint}/><g transform="translate({} {})"><circle r="{cap}" {} stroke-width="1.2"/><circle r="{}" {faint}/></g>"#,
            x + axis(r, i * 2) * travel,
            y + axis(r, i * 2 + 1) * travel,
            key(i + 10),
            cap * 0.62
        );
    }
    for (i, k) in ["select", "start"].iter().enumerate() {
        let (x, y) = xy(&m[k]);
        let _ = write!(
            s,
            r#"<g transform="translate({x} {y})" stroke-width="1.2">"#
        );
        if m["menu"] == "pill" {
            let _ = write!(
                s,
                r#"<rect x="-2.5" y="-4.5" width="5" height="9" rx="2.5" {}/>"#,
                key(8 + i)
            );
            if m["adaptive"] == true {
                let tick = if i == 0 {
                    "M-2.6 -6.6L-3.6 -8.2M0 -7V-8.8M2.6 -6.6L3.6 -8.2"
                } else {
                    "M-2 -6.4H2M-2 -7.6H2M-2 -8.8H2"
                };
                let _ = write!(
                    s,
                    r#"<path d="{tick}" {faint} stroke-width=".7" stroke-linecap="round"/>"#
                );
            }
        } else {
            let sign = m["menu"] == "sign";
            let _ = write!(
                s,
                r#"<circle r="{}" {}/>"#,
                if sign { 4.2 } else { 3.8 },
                key(8 + i)
            );
            if sign {
                let _ = write!(
                    s,
                    r#"<path d="{}" fill="{fg}" fill-opacity=".62" transform="translate(0 .4) scale(.008)"/>"#,
                    glyphs::path(if i == 1 { "+" } else { "−" })
                );
            }
        }
        s.push_str("</g>");
    }
    if m["share"].is_array() {
        let (x, y) = xy(&m["share"]);
        let (w, h, rx) = if m["shareStyle"] == "square" {
            (7., 7., 1.5)
        } else {
            (9., 5.6, 2.8)
        };
        let _ = write!(
            s,
            r#"<rect x="{}" y="{}" width="{w}" height="{h}" rx="{rx}" {} stroke-width="1.2"/>"#,
            x - w / 2.,
            y - h / 2.,
            key(23)
        );
    }
    if m["mute"] == true {
        let _ = write!(
            s,
            r#"<rect x="115" y="86" width="10" height="3" rx="1.5" stroke-dasharray="1.6 1.2" stroke-width=".9" {}/>"#,
            key(18)
        );
    }
    let (x, y) = xy(&m["home"]);
    let rad = num(&m["homeR"]);
    let _ = write!(
        s,
        r#"<g transform="translate({x} {y})" stroke-width="1.2">"#
    );
    if m["homeStyle"] == "guide" {
        let _ = write!(s, r#"<circle r="{}" {}/>"#, rad + 2.5, key(23));
    }
    let _ = write!(s, r#"<circle r="{rad}" {}/>"#, key(16));
    if m["homeStyle"] == "guide" || m["homeStyle"] == "xbox" {
        let q = rad / 2.;
        let _ = write!(
            s,
            r#"<path d="M-{q} -{q}L{q} {q}M{q} -{q}L-{q} {q}" {ink} stroke-width="1.4" stroke-linecap="round"/>"#
        );
    }
    s.push_str("</g>");
    if callouts {
        let (left, a) = xy(&m["ls"]);
        let (right, b) = xy(&m["rs"]);
        let t = left.min(dx);
        for (x, y, tx, ty) in [
            (-10, 26, t, 15.),
            (250, 26, 240. - t, 15.),
            (-10, 132, left, a),
            (250, 132, right, b),
        ] {
            let _ = write!(
                s,
                r#"<circle cx="{tx}" cy="{ty}" r="1.2" fill="{fg}" fill-opacity=".62"/><path d="M{x} {y}L{tx} {ty}" {faint} stroke-width=".8" stroke-dasharray="2 2"/>"#
            );
        }
    }
    s.push_str("</svg>");
    s
}
pub(super) fn draw<'a>(
    m: &Value,
    r: &Value,
    size: f32,
    light: Option<&str>,
    tested: Option<&[bool]>,
    p: Palette,
) -> Element<'a, Message> {
    let scale = size / if tested.is_some() { 372. } else { 240. };
    let h = (170. * scale).round();
    let image = svg(svg::Handle::from_memory(
        drawing(m, r, p, light, tested).into_bytes(),
    ))
    .width(size)
    .height(h);
    if tested.is_none() {
        return image.opacity(p.fg.a).into();
    }
    let mut art = stack![image];
    for side in 0..2 {
        for (y, label, reading) in [
            (
                22.,
                m["labels"][6 + side].as_str().unwrap_or_default(),
                format!("{}%", (100. * value(r, 6 + side)).round()),
            ),
            (
                128.,
                [tr("Left stick"), tr("Right stick")][side],
                format!("{:.2}, {:.2}", axis(r, 2 * side), axis(r, 2 * side + 1)),
            ),
        ] {
            let left = side == 0;
            let x = if left {
                iced::Alignment::Start
            } else {
                iced::Alignment::End
            };
            let words = column![
                text(label.to_owned())
                    .size(scale * 9.)
                    .font(tokens::face(600))
                    .color(p.muted),
                text(reading).size(scale * 11.).font(tokens::FONT_BOLD)
            ]
            .align_x(x);
            art = art.push(
                container(words)
                    .width(size)
                    .align_x(x)
                    .padding(iced::Padding {
                        top: (y - 9.) * scale,
                        left: 4. * scale,
                        right: 4. * scale,
                        bottom: 0.,
                    }),
            );
        }
    }
    art.into()
}
#[test]
fn all_families_have_checklists() {
    assert_eq!(MODELS.as_object().unwrap().len(), 10);
    for m in MODELS.as_object().unwrap().values() {
        let svg = drawing(m, &Value::Null, tokens::DARK, None, None);
        assert!(svg.contains("0 0 240 170"));
        if m["touchpad"] != true && m["title"] != "Controller" {
            for name in &m["labels"].as_array().unwrap()[..4] {
                let path = glyphs::path(name.as_str().unwrap());
                assert!(!path.is_empty() && svg.contains(path));
            }
        }
        let live = drawing(
            m,
            &json!({"buttons":[1,0,0,0,0,0,0.7],"axes":[-1,1]}),
            tokens::DARK,
            None,
            Some(&[true; 23]),
        );
        assert!(
            live.contains("-66 0 372 170")
                && live.contains("opacity=\"0.7\"")
                && live.contains(&css(tokens::DARK.ok))
        );
        let triggers = drawing(
            m,
            &json!({"buttons":[0,0,0,0,0,0,0.75,1]}),
            tokens::DARK,
            None,
            None,
        );
        assert!(
            triggers.contains("opacity=\"0.75\"") && !triggers.contains("fill-opacity=\".45\"")
        );
        assert!(matches!(
            m["labels"].as_array().unwrap().len(),
            17 | 18 | 19 | 23
        ));
    }
}
