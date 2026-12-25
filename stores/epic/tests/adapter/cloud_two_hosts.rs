//! Two hosts of one account that upload at about the same time. Both list Epic's saves
//! before either uploads; then uploads and checks come in every order, with either host's save
//! as the newer one. Like the real one, the fake Legendary downloads the save uploaded last and
//! gives its files the time in its version's name.
use super::cloud_proof::{TURNS, asks};
use super::*;
use sha1::{Digest, Sha1};
use std::{path::Path, time::Duration};

const BEFORE: u64 = 1_796_100_000;

impl Cloud {
    /// Another host whose Epic is the one of `first`.
    async fn beside(first: &Cloud) -> Self {
        let other = Self::new().await;
        let cloud = first.state().join("cloud");
        fs::create_dir_all(&cloud).unwrap();
        fs::write(other.state().join("cloud-at"), cloud.to_str().unwrap()).unwrap();
        other
    }
    fn save_at(&self, content: &str, seconds: u64) {
        self.save("slot.sav", content);
        self.set_time("slot.sav", seconds);
    }
    fn slot(&self) -> String {
        fs::read_to_string(self.folder.path.join("slot.sav")).unwrap()
    }
    fn pause(&self, name: &str) {
        fs::write(self.state().join(format!("pause-{name}")), "").unwrap();
    }
    /// Lets Legendary go on from `name`, where it waits.
    fn go_on(&self, name: &str) {
        fs::remove_file(self.state().join(format!("pause-{name}"))).unwrap();
    }
    async fn reached(&self, name: &str) {
        let at = self.state().join(format!("at-{name}"));
        let reached = async {
            while !at.exists() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        let limit = Duration::from_secs(30);
        tokio::time::timeout(limit, reached).await.expect(name);
        fs::remove_file(at).unwrap();
    }
    /// A proven record names a version whose files are the record's, never another one's.
    fn assert_honest(&self, epic: &Path, case: &str) {
        if !self.dir.path().join("cloud-records/epic").exists() {
            return;
        }
        let record = self.record();
        if record["proven"] != true {
            return;
        }
        let version = record["remoteVersion"].as_str().unwrap();
        let held = fs::read(epic.join(version).join("slot.sav")).unwrap();
        let held = format!("{:x}", Sha1::digest(&held));
        assert_eq!(record["files"][0]["sha1"], held, "{case}: {version}");
    }
}

/// Both hosts start from the same proven save, play on, and upload.
async fn race(order: [&str; 4], a_is_newer: bool) {
    let case = format!("{order:?}, newer: {}", if a_is_newer { "a" } else { "b" });
    let a = Cloud::new().await;
    a.save_at("before", BEFORE);
    assert!(a.play(None).await.unwrap());
    let b = Cloud::beside(&a).await;
    assert!(b.play(None).await.unwrap());
    let epic = a.state().join("cloud");
    let (of_a, of_b) = if a_is_newer {
        (9000, 6000)
    } else {
        (6000, 9000)
    };
    a.save_at("progress of a", BEFORE + of_a);
    b.save_at("progress of b", BEFORE + of_b);
    for host in [&a, &b] {
        host.pause("upload");
        host.pause("check");
    }
    let steps = async {
        // Both know the same list by now.
        a.reached("upload").await;
        b.reached("upload").await;
        for step in order {
            let (host, step) = step.split_once(' ').unwrap();
            let host = if host == "a" { &a } else { &b };
            match step {
                "uploads" => {
                    host.go_on("upload");
                    host.reached("check").await;
                }
                _ => {
                    host.go_on("check");
                    // Its check is over once it lists and reads no more.
                    let mut calls = 0;
                    loop {
                        tokio::time::sleep(Duration::from_millis(400)).await;
                        let now = fs::read_to_string(host.state().join("calls.jsonl"));
                        let now = now.unwrap().lines().count();
                        if now == calls {
                            break;
                        }
                        calls = now;
                    }
                }
            }
        }
    };
    let (_, _, ()) = tokio::join!(a.exit(), b.exit(), steps);
    for host in [&a, &b] {
        host.assert_honest(&epic, &case);
    }

    // Both try again. Whoever cannot go on is asked; nobody's progress is replaced unasked, and
    // an unanswered question changes nothing.
    let mut asked = 0;
    for _ in 0..2 {
        for host in [&b, &a] {
            asked += usize::from(asks(host.play(None).await));
            host.assert_honest(&epic, &case);
        }
    }
    assert!(
        asked > 0,
        "{case}: two different saves and nobody was asked"
    );
    let all: Vec<String> = fs::read_dir(&epic)
        .unwrap()
        .map(|v| fs::read_to_string(v.unwrap().path().join("slot.sav")).unwrap())
        .collect();
    for content in ["progress of a", "progress of b"] {
        assert!(all.iter().any(|held| held == content), "{case}: {content}");
    }
    let kept = |host: &Cloud, own: &str| {
        let backups = host.backups.lock().unwrap();
        host.slot() == own || backups.iter().any(|b| b == &pair("slot.sav", own))
    };
    assert!(
        kept(&a, "progress of a") && kept(&b, "progress of b"),
        "{case}"
    );

    // The one who is asked can take the other's save, and then both hosts have it.
    let (asked, other) = if asks(b.play(None).await) {
        (&b, &a)
    } else {
        (&a, &b)
    };
    let mine = asked.slot();
    asked.play(Some("cloud-use-remote")).await.unwrap();
    let chosen = asked.slot();
    assert_ne!(chosen, mine, "{case}: the other device's save");
    asked.assert_honest(&epic, &case);
    let _ = other.play(None).await;
    assert_eq!(other.slot(), chosen, "{case}");
    other.assert_honest(&epic, &case);
}

const ORDERS: [[&str; 4]; 6] = [
    ["a uploads", "a checks", "b uploads", "b checks"],
    ["a uploads", "b uploads", "a checks", "b checks"],
    ["a uploads", "b uploads", "b checks", "a checks"],
    ["b uploads", "a uploads", "a checks", "b checks"],
    ["b uploads", "a uploads", "b checks", "a checks"],
    ["b uploads", "b checks", "a uploads", "a checks"],
];

macro_rules! races {
    ($($name:ident: $order:expr, $a_is_newer:expr;)*) => {$(
        #[tokio::test(flavor = "multi_thread")]
        async fn $name() {
            let _turn = TURNS.acquire().await;
            race(ORDERS[$order], $a_is_newer).await;
        }
    )*};
}
races! {
    a_whole_then_b_a_newer: 0, true;
    a_whole_then_b_b_newer: 0, false;
    a_b_then_checks_a_b_a_newer: 1, true;
    a_b_then_checks_a_b_b_newer: 1, false;
    a_b_then_checks_b_a_a_newer: 2, true;
    a_b_then_checks_b_a_b_newer: 2, false;
    b_a_then_checks_a_b_a_newer: 3, true;
    b_a_then_checks_a_b_b_newer: 3, false;
    b_a_then_checks_b_a_a_newer: 4, true;
    b_a_then_checks_b_a_b_newer: 4, false;
    b_whole_then_a_a_newer: 5, true;
    b_whole_then_a_b_newer: 5, false;
}

/// The order the review found: b's upload lands last under the older name, and b tries again.
#[tokio::test(flavor = "multi_thread")]
async fn a_version_is_never_recorded_with_the_files_of_another() {
    let _turn = TURNS.acquire().await;
    let a = Cloud::new().await;
    a.save_at("before", BEFORE);
    a.play(None).await.unwrap();
    let b = Cloud::beside(&a).await;
    b.play(None).await.unwrap();
    a.save_at("progress of a", BEFORE + 9000);
    b.save_at("progress of b", BEFORE + 6000);
    b.pause("upload");
    let meanwhile = async {
        b.reached("upload").await;
        a.exit().await.unwrap();
        b.go_on("upload");
    };
    let (first, ()) = tokio::join!(b.exit(), meanwhile);
    assert!(first.is_err(), "not proven");
    assert_eq!(a.record()["proven"], true);
    let epic = a.state().join("cloud");
    assert!(asks(b.play(None).await), "the player chooses");
    b.assert_honest(&epic, "b tries again");
    assert_eq!(b.slot(), "progress of b");
    b.play(Some("cloud-use-remote")).await.unwrap();
    assert_eq!(b.slot(), "progress of a");
}

/// Both list, a uploads and proves it, then b's upload lands under a newer name.
async fn b_covers_a() -> (Cloud, Cloud) {
    let a = Cloud::new().await;
    a.save_at("before", BEFORE);
    a.play(None).await.unwrap();
    let b = Cloud::beside(&a).await;
    b.play(None).await.unwrap();
    a.save_at("progress of a", BEFORE + 6000);
    b.save_at("progress of b", BEFORE + 9000);
    b.pause("upload");
    let meanwhile = async {
        b.reached("upload").await;
        a.exit().await.unwrap();
        b.go_on("upload");
    };
    let (first, ()) = tokio::join!(b.exit(), meanwhile);
    assert!(first.is_err(), "b covered a save it never saw: not proven");
    assert_eq!(b.service.pending_uploads().unwrap(), ["fixture"]);
    (a, b)
}

/// Known limit: a cannot tell b's save from one played on from its own. It downloads it
/// with its own save kept as a backup, and b is the one who asks.
#[tokio::test(flavor = "multi_thread")]
async fn a_covered_save_is_kept_here_and_asked_about_where_it_was_covered() {
    let _turn = TURNS.acquire().await;
    let (a, b) = b_covers_a().await;
    let epic = a.state().join("cloud");
    a.play(None).await.unwrap();
    assert_eq!(a.slot(), "progress of b");
    let kept = a.backups.lock().unwrap().clone();
    assert_eq!(kept, [pair("slot.sav", "progress of a")]);
    a.assert_honest(&epic, "a");
    // b still asks, about the save it covered: its size and its time.
    let error = b.play(None).await.unwrap_err().to_string();
    let issue: Value =
        serde_json::from_str(error.strip_prefix("cloud-action-required:").unwrap()).unwrap();
    assert_eq!(issue["choice"], "cloud_conflict");
    assert_eq!(issue["remote"]["saved"], BEFORE + 6000);
    assert_eq!(issue["remote"]["bytes"], "progress of a".len());

    // a plays on and uploads: b now asks about that one.
    a.save_at("a goes on", BEFORE + 12_000);
    a.exit().await.unwrap();
    assert!(asks(b.play(None).await));
    assert_eq!(b.slot(), "progress of b");
    b.play(Some("cloud-use-remote")).await.unwrap();
    assert_eq!(b.slot(), "a goes on");
    b.assert_honest(&epic, "b");
}

/// "Use cloud" with the covered save makes it the newest again, but never over a save that
/// appeared meanwhile.
#[tokio::test(flavor = "multi_thread")]
async fn taking_a_covered_save_asks_again_when_another_save_appears() {
    let _turn = TURNS.acquire().await;
    let (a, b) = b_covers_a().await;
    let epic = a.state().join("cloud");
    let rival = b.state().join("cloud-rival-reading-all");
    fs::create_dir(&rival).unwrap();
    fs::write(rival.join("slot.sav"), "a third one").unwrap();
    // The question itself reads the covered save, so the third one appears after it.
    let answered = b.play(Some("cloud-use-remote")).await;
    assert!(answered.is_err());
    assert_eq!(b.slot(), "progress of b", "nothing is taken or uploaded");
    assert!(asks(b.play(None).await));
    b.play(Some("cloud-use-remote")).await.unwrap();
    assert_eq!(b.slot(), "a third one");
    b.assert_honest(&epic, "b");
}

/// A version is judged by its own part of what Legendary says, and by its files' time.
#[tokio::test(flavor = "multi_thread")]
async fn a_named_version_that_cannot_be_read_whole_is_a_failed_sync() {
    let _turn = TURNS.acquire().await;
    let (_a, b) = b_covers_a().await;
    fs::write(b.state().join("cloud-all-broken"), "").unwrap();
    let error = b.play(None).await.unwrap_err().to_string();
    assert!(error.contains("\"code\":\"sync_failed\""), "{error}");
    assert_eq!(b.slot(), "progress of b");
    let left = b.dir.path().join("epic/cloud-backup/fixture");
    assert_eq!(fs::read_dir(left).unwrap().count(), 0);
    fs::remove_file(b.state().join("cloud-all-broken")).unwrap();
    assert!(asks(b.play(None).await));
}

/// Two uploads at once over a save dated 2030, so neither can be named by its save's time.
/// Answers whether Epic holds both afterwards.
async fn both_named_after_a_future_save(case: usize) -> bool {
    let a = Cloud::new().await;
    let b = Cloud::beside(&a).await;
    let epic = a.state().join("cloud");
    let future = epic.join("2030.01.01-00.00.00.manifest");
    fs::create_dir(&future).unwrap();
    fs::write(future.join("slot.sav"), "from the future").unwrap();
    let order = epic.with_file_name("cloud-order");
    fs::write(order, "2030.01.01-00.00.00.manifest\n").unwrap();
    for (host, name) in [(&a, "a"), (&b, "b")] {
        assert!(host.play(None).await.unwrap());
        assert_eq!(host.slot(), "from the future");
        host.save_at(&format!("progress of {name}"), 1_893_456_060);
        host.pause("upload");
    }
    let steps = async {
        a.reached("upload").await;
        b.reached("upload").await;
        a.go_on("upload");
        // The first is proven before the second arrives.
        while a.pending() || a.record()["proven"] != true {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        b.go_on("upload");
    };
    let limit = Duration::from_secs(60);
    let (first, _, ()) =
        tokio::time::timeout(limit, async { tokio::join!(a.exit(), b.exit(), steps) })
            .await
            .unwrap_or_else(|_| panic!("{case}: the first upload is never proven"));
    first.unwrap();
    let held: Vec<String> = fs::read_dir(&epic)
        .unwrap()
        .map(|v| fs::read_to_string(v.unwrap().path().join("slot.sav")).unwrap())
        .collect();
    let both = ["progress of a", "progress of b"];
    if !both.iter().all(|one| held.iter().any(|h| h == one)) {
        return false;
    }
    a.assert_honest(&epic, "a");
    b.assert_honest(&epic, "b");
    true
}

/// A proven save may be the only copy left after an uninstall: no other host may replace it.
#[tokio::test(flavor = "multi_thread")]
async fn a_save_from_the_future_never_gives_two_hosts_one_name() {
    let _turn = TURNS.acquire().await;
    // One name in 900 is the same by chance; twice in a row is not.
    let kept = both_named_after_a_future_save(1).await || both_named_after_a_future_save(2).await;
    assert!(kept, "the second upload replaced the first");
}
