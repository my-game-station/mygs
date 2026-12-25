use crate::{Event, input::Input};
use serde::{Deserialize, Serialize};
use std::io::{self, Write};

#[derive(Deserialize)]
struct Request {
    version: u32,
    #[serde(rename = "type")]
    kind: String,
    #[serde(flatten)]
    input: Input,
}
pub fn decode(line: &str) -> Option<Input> {
    let r: Request = serde_json::from_str(line).ok()?;
    (r.version == 2
        && r.kind == "input"
        && crate::input::ACTIONS.contains(&r.input.action.as_str())
        && !(r.input.state.kind == crate::input::Kind::AnalogButton && r.input.state.x < 0))
        .then_some(r.input)
}
#[derive(Serialize)]
struct Response {
    version: u32,
    #[serde(flatten)]
    event: Event,
}
pub fn write_event(writer: &mut impl Write, event: Event) -> io::Result<()> {
    serde_json::to_writer(&mut *writer, &Response { version: 2, event })?;
    writer.write_all(b"\n")?;
    writer.flush()
}
