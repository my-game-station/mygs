//! Catalogue revision and art cursor are independent so a failed catalogue read
//! can be retried without requesting the same art again.
use super::*;

#[derive(Debug, Default)]
pub(super) struct Feed {
    seq: Option<u64>,
    catalogue: Option<u64>,
    wanted: Option<u64>,
    busy: bool,
    reading: Option<u64>,
    failed: u32,
    wait: u32,
}

impl Feed {
    fn accept(&mut self, reply: &Value) -> bool {
        let (Some(seq), Some(catalogue)) = (reply["seq"].as_u64(), reply["library"].as_u64())
        else {
            return false;
        };
        let initial = self.seq.replace(seq).is_none();
        if initial {
            self.catalogue = Some(catalogue);
        } else if self.catalogue != Some(catalogue) || reply["complete"] == false {
            self.wanted = Some(catalogue);
        }
        !initial
    }

    fn next_read(&mut self, refreshing: bool) -> Option<u64> {
        if self.wait != 0 {
            self.wait -= 1;
            return None;
        }
        if self.reading.is_some() || refreshing {
            return None;
        }
        self.reading = self.wanted;
        self.reading
    }

    fn complete(&mut self, revision: u64, success: bool) {
        self.reading = None;
        if success {
            self.catalogue = Some(revision);
            if self.wanted == Some(revision) {
                self.wanted = None;
            }
            self.failed = 0;
        } else {
            self.failed = (self.failed + 1).min(5);
            self.wait = ((1 << (self.failed - 1)) - 1).min(11);
        }
    }
}

pub(super) fn poll(app: &mut App) -> Task<Message> {
    let feed = &mut app.covers.changes;
    if feed.busy || !app.library.local_available {
        return Task::none();
    }
    feed.busy = true;
    let args = feed
        .seq
        .map_or_else(|| json!({}), |seq| json!({"after":seq}));
    Task::perform(bridge::call("library.changes", args), |r| {
        Message::Library(Msg::Changes(r))
    })
}

pub(super) fn receive(app: &mut App, result: Result<Value, Value>) -> Task<Message> {
    let feed = &mut app.covers.changes;
    feed.busy = false;
    let mut tasks = Vec::new();
    if let Ok(data) = result {
        if feed.accept(&data) {
            for row in data["art"].as_array().into_iter().flatten() {
                let (Some(id), Some(kinds)) = (row["id"].as_str(), row["kinds"].as_array()) else {
                    continue;
                };
                let key = format!("local:{id}");
                if kinds.iter().any(|kind| kind == "cover" || kind == "icon") {
                    app.covers.renew.insert(key.clone());
                }
                tasks.push(ambient::renew(app, &key, kinds));
                tasks.push(logo::renew(app, &key, kinds));
            }
        }
        if let Some(revision) = app
            .covers
            .changes
            .next_read(app.refreshing || app.library.loading)
        {
            tasks.push(Task::perform(
                bridge::call("library", json!({"hostId":"local"})),
                move |r| Message::Library(Msg::ChangedLibrary(revision, r)),
            ));
        }
    }
    tasks.push(pump_covers(app));
    Task::batch(tasks)
}

pub(super) fn read(app: &mut App, revision: u64, result: Result<Value, Value>) -> Task<Message> {
    let feed = &mut app.covers.changes;
    if feed.reading != Some(revision) {
        return Task::none();
    }
    let success = result
        .as_ref()
        .is_ok_and(|reply| reply["games"].is_array() && reply["online"] != false);
    feed.complete(revision, success && !app.refreshing);
    if success && !app.refreshing {
        return update(app, Msg::Read("local".into(), result));
    }
    Task::none()
}

#[test]
fn failed_catalogue_reads_retain_the_revision_while_the_art_cursor_advances() {
    let mut feed = Feed::default();
    assert!(!feed.accept(&json!({"seq":5,"library":2})));
    assert_eq!(feed.next_read(false), None);
    assert!(feed.accept(&json!({"seq":7,"library":3})));
    assert_eq!(feed.next_read(true), None);
    assert_eq!(feed.next_read(false), Some(3));
    feed.complete(3, false);
    assert!(feed.accept(&json!({"seq":8,"library":3})));
    assert_eq!(feed.seq, Some(8));
    assert_eq!(feed.next_read(false), Some(3));
    feed.complete(3, true);
    assert_eq!(feed.next_read(false), None);
    assert!(feed.accept(&json!({"seq":9,"library":3,"complete":false})));
    assert_eq!(feed.next_read(false), Some(3));
}
