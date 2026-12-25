use super::*;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

const DAY: u64 = 24 * 60 * 60;
const START: u64 = 1_000_000;

struct FakeClock(AtomicU64);
impl Clock for FakeClock {
    fn now(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
    fn sleep(&self, _: Duration) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        Box::pin(std::future::pending())
    }
    fn jitter(&self) -> f64 {
        0.0
    }
}

struct Flag(AtomicBool);
impl Stop for Flag {
    fn stop(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}
static GO: Flag = Flag(AtomicBool::new(false));

fn at(seconds: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(seconds)
}

struct Fixture {
    _dir: tempfile::TempDir,
    clock: Arc<FakeClock>,
    registry: Registry,
    /// What the store has on disk: game, bytes, last write.
    partial: Mutex<Vec<PartialData>>,
    busy: Mutex<BTreeSet<String>>,
    discarded: Mutex<Vec<String>>,
    /// The store's answer to a discard.
    answer: Mutex<Swept>,
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock(AtomicU64::new(START)));
    let registry = Registry::open(dir.path().join("jobs"), Settings::default(), clock.clone());
    Fixture {
        _dir: dir,
        clock,
        registry: registry.unwrap(),
        partial: Mutex::default(),
        busy: Mutex::default(),
        discarded: Mutex::default(),
        answer: Mutex::new(Swept {
            removed: 3,
            bytes: 100,
            ..Swept::default()
        }),
    }
}

impl Fixture {
    fn job(&self, game: &str) -> JobRecord {
        self.registry
            .submit(
                JobKind::Download,
                "steam",
                Some(format!("steam:{game}")),
                None,
                None,
                serde_json::json!({}),
            )
            .unwrap()
    }
    /// A job cancelled with its data kept, and that data on disk, written now.
    async fn kept(&self, game: &str) -> JobRecord {
        let job = self.job(game);
        self.on_disk(game, self.clock.now());
        self.registry.cancel(&job.id, true).await.unwrap()
    }
    fn on_disk(&self, game: &str, written: u64) {
        jobs::lock(&self.partial).push(PartialData {
            game: game.into(),
            bytes: 100,
            written: at(written),
        });
    }
    fn sweep(&self, now: u64, dry: bool, stop: &dyn Stop) -> Swept {
        self.registry.sweep_store(
            "steam",
            &|busy| {
                *jobs::lock(&self.busy) = busy.clone();
                let partial = jobs::lock(&self.partial);
                Ok(partial
                    .iter()
                    .filter(|entry| !busy.contains(&entry.game))
                    .cloned()
                    .collect())
            },
            &|game, _| {
                jobs::lock(&self.discarded).push(game.into());
                let answer = jobs::lock(&self.answer).clone();
                if !answer.stopped {
                    jobs::lock(&self.partial).retain(|entry| entry.game != game);
                }
                Ok(answer)
            },
            at(now),
            dry,
            stop,
        )
    }
    fn discarded(&self) -> Vec<String> {
        jobs::lock(&self.discarded).clone()
    }
    fn holds(&self, id: &str) -> bool {
        holds_data(&self.registry.get(id).unwrap())
    }
}

#[tokio::test]
async fn kept_data_expires_14_days_after_its_job_ended_and_the_record_stays() {
    let f = fixture();
    let job = f.kept("440").await;
    let early = f.sweep(START + 14 * DAY - 1, false, &GO);
    assert_eq!(early, Swept::default());
    assert!(f.discarded().is_empty() && f.holds(&job.id));

    let dry = f.sweep(START + 14 * DAY, true, &GO);
    assert_eq!((dry.removed, dry.bytes), (1, 100));
    assert!(f.discarded().is_empty() && f.holds(&job.id));

    let swept = f.sweep(START + 14 * DAY, false, &GO);
    assert_eq!((swept.removed, swept.bytes, swept.failed), (1, 100, 0));
    assert_eq!(f.discarded(), ["440"]);
    let record = f.registry.get(&job.id).unwrap();
    assert!(record.phase == JobPhase::Cancelled && !holds_data(&record));
    assert_eq!(f.sweep(START + 15 * DAY, false, &GO), Swept::default());
}

#[tokio::test]
async fn data_written_within_14_days_stays_even_when_its_job_is_old() {
    let f = fixture();
    let job = f.kept("440").await;
    jobs::lock(&f.partial)[0].written = at(START + 10 * DAY);
    assert_eq!(f.sweep(START + 20 * DAY, false, &GO), Swept::default());
    assert!(f.discarded().is_empty() && f.holds(&job.id));
}

#[tokio::test]
async fn data_without_a_job_goes_and_a_game_with_an_unfinished_job_is_never_asked_for() {
    let f = fixture();
    f.on_disk("orphan", START);
    f.on_disk("fresh-orphan", START + 10 * DAY);
    f.on_disk("paused", START);
    f.on_disk("queued", START);
    f.on_disk("retried", START);
    // A paused job, a queued one, and a failed attempt with a newer queued job.
    let paused = f.job("paused");
    f.registry.pause(&paused.id).await.unwrap();
    f.job("queued");
    f.kept("retried").await;
    jobs::lock(&f.partial).pop();
    f.job("retried");
    let swept = f.sweep(START + 20 * DAY, false, &GO);
    assert_eq!((swept.removed, swept.bytes), (1, 100));
    assert_eq!(f.discarded(), ["orphan"]);
    let busy = jobs::lock(&f.busy).clone();
    assert_eq!(
        busy.iter().map(String::as_str).collect::<Vec<_>>(),
        ["paused", "queued", "retried"]
    );
}

#[tokio::test]
async fn a_job_queued_after_the_listing_keeps_its_data() {
    let f = fixture();
    f.on_disk("440", START);
    let swept = f.registry.sweep_store(
        "steam",
        &|_| {
            f.job("440");
            Ok(jobs::lock(&f.partial).clone())
        },
        &|_, _| panic!("discarded the data of a queued job"),
        at(START + 20 * DAY),
        false,
        &GO,
    );
    assert_eq!(swept, Swept::default());
}

#[tokio::test]
async fn a_stop_ends_the_pass_and_a_stopped_discard_keeps_the_record_holding_data() {
    let f = fixture();
    let job = f.kept("440").await;
    f.on_disk("orphan", START);
    let stopped = f.sweep(START + 20 * DAY, false, &Flag(AtomicBool::new(true)));
    assert!(stopped.stopped && f.discarded().is_empty());

    jobs::lock(&f.answer).stopped = true;
    let swept = f.sweep(START + 20 * DAY, false, &GO);
    assert!(swept.stopped && swept.bytes == 100);
    // The pass ended at the first stopped discard; the next pass finishes both.
    assert_eq!(f.discarded(), ["440"]);
    assert!(f.holds(&job.id));
    jobs::lock(&f.answer).stopped = false;
    let swept = f.sweep(START + 20 * DAY, false, &GO);
    assert!(!swept.stopped && f.discarded() == ["440", "440", "orphan"]);
    assert!(!f.holds(&job.id));
}

#[tokio::test]
async fn the_cap_keeps_records_that_hold_data_until_the_data_expired() {
    let f = fixture();
    let mut ids = Vec::new();
    for game in 0..FINISHED_LIMIT + 5 {
        let job = f.job(&game.to_string());
        ids.push(f.registry.cancel(&job.id, true).await.unwrap().id);
    }
    // No record that may still own data on disk is dropped.
    assert_eq!(f.registry.list().len(), FINISHED_LIMIT + 5);
    // Their data is gone from disk (the store lists none): once old, they are history.
    f.clock.0.store(START + 14 * DAY, Ordering::SeqCst);
    assert_eq!(f.sweep(START + 14 * DAY, true, &GO), Swept::default());
    assert_eq!(f.registry.list().len(), FINISHED_LIMIT + 5);
    f.sweep(START + 14 * DAY, false, &GO);
    assert_eq!(f.registry.list().len(), FINISHED_LIMIT);
    assert!(f.registry.list().iter().all(|r| !holds_data(r)));
}
