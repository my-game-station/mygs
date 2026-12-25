//! Pictures of the overlay's list and text boxes. Run with `MYGS_SNAPSHOTS=<dir>`.
use super::*;
use crate::test_support::Stage;

fn page() -> Live {
    let options: Vec<_> = (1..13)
        .map(|i| json!({"value": i, "label": format!("Option {i}")}))
        .collect();
    let item = |id: &str, label: &str, kind: &str, value: Value| json!({"id": id, "label": label, "kind": kind, "restart": "live", "value": value});
    let mut choice = item("choice", "Renderer", "choice", json!(10));
    choice["options"] = json!(options);
    ready(
        json!({"sections":[{"surface":"overlay","title":"Emulator","items":[
            choice,
            item("text", "Server name", "text", json!("Den")),
            item("list", "Launch arguments", "list", json!(["-windowed", "-w 1920"])),
        ]}]}),
        json!({}),
    )
}

#[test]
#[ignore = "writes PNGs to MYGS_SNAPSHOTS"]
fn overlay_control_snapshots() {
    let dir = std::env::var("MYGS_SNAPSHOTS").expect("set MYGS_SNAPSHOTS");
    std::fs::create_dir_all(&dir).unwrap();
    let steps: [(&str, &[&str]); 3] = [
        ("choice", &["confirm", "up", "down", "down", "down"]),
        ("text", &["confirm", "back"]),
        ("list", &["confirm", "back"]),
    ];
    for (id, steps) in steps {
        let mut s = page();
        let row = s.rows().position(|r| r.id == id).unwrap() + 1;
        s.select(row);
        let mut stage = Stage::new(s.size);
        for (i, step) in [""].iter().chain(steps).enumerate() {
            if !step.is_empty() {
                drop(s.update(Msg::Pad(step)));
            }
            if let Some(start) = s.menu_start {
                drop(s.update(Msg::Tick(start + tokens::MOTION_MICRO)));
            }
            let _ = stage.shot(s.view(), 0., None);
            let shot = stage.shot(s.view(), 2000., None);
            shot.0.save(format!("{dir}/overlay-{id}-{i}.png")).unwrap();
        }
    }
}
