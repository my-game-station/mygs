//! Where the group code writes its diagnostic lines. The host routes them to
//! `mygs_library::log` (`set`); without a sink nothing is written. Device ids pass through
//! `account`, never raw.
use std::sync::OnceLock;

pub struct Sink {
    /// One line under the `group` component.
    pub line: fn(&str),
    /// A device id as the log shows it (a short hash).
    pub account: fn(&str) -> String,
}

static SINK: OnceLock<Sink> = OnceLock::new();

/// Route the group's lines; the first call wins.
pub fn set(sink: Sink) {
    let _ = SINK.set(sink);
}

pub(crate) fn line(message: &str) {
    if let Some(sink) = SINK.get() {
        (sink.line)(message);
    }
}

pub(crate) fn account(id: &str) -> String {
    SINK.get()
        .map_or_else(|| "device".to_owned(), |sink| (sink.account)(id))
}
