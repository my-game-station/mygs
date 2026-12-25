//! The store contract owns `ErrorCategory`; job records keep reading and writing it unchanged.
use mygs_downloads::{ErrorCategory, JobError, JobKind, JobPhase, JobRecord, Outcome, Progress};
use mygs_store_contract::{JobAction, JobOutcome, JobProgress, StoreError};
use serde_json::json;

/// A job record as the host wrote it before the move.
const PERSISTED: &str = r#"{"id":"job-7","kind":"download","store":"test","game_id":"alpha","title":"Alpha","cover":null,"created":1,"updated":2,"order":3,"phase":{"state":"needs_owner","category":"storage","fix":"Free space or choose another location"},"status":"Needs you","progress":{"done":10,"total":100,"fraction":0.1,"bytes_per_second":null,"eta_seconds":9},"last_error":"account","history":[[1,"Queued"]],"payload":{"game":"alpha"}}"#;

#[test]
fn error_category_is_the_contract_type() {
    let category: mygs_store_contract::ErrorCategory = ErrorCategory::Integrity;
    assert_eq!(category, mygs_store_contract::ErrorCategory::Integrity);
}

#[test]
fn persisted_records_round_trip_unchanged() {
    let record: JobRecord = serde_json::from_str(PERSISTED).unwrap();
    assert_eq!(record.last_error, Some(ErrorCategory::Account));
    assert_eq!(
        record.phase,
        JobPhase::NeedsOwner {
            category: ErrorCategory::Storage,
            fix: "Free space or choose another location".into()
        }
    );
    let written: serde_json::Value = serde_json::to_value(&record).unwrap();
    let original: serde_json::Value = serde_json::from_str(PERSISTED).unwrap();
    assert_eq!(written, original);
}

#[test]
fn contract_shapes_convert_to_job_shapes() {
    for action in JobAction::ALL {
        let kind = JobKind::from(action);
        assert_eq!(
            serde_json::to_value(kind).unwrap(),
            serde_json::to_value(action).unwrap()
        );
        assert_eq!(JobAction::try_from(kind), Ok(action));
    }
    for kind in [JobKind::ToolInstall, JobKind::CloudUpload] {
        assert!(JobAction::try_from(kind).is_err());
    }
    let error = StoreError::new(
        mygs_store_contract::ErrorCategory::Temporary,
        "net.reset",
        "Network error",
    )
    .with_detail("connection reset");
    let job: JobError = error.into();
    assert_eq!(job.category, ErrorCategory::Temporary);
    assert_eq!(job.message, "Network error");
    assert_eq!(job.cause, "net.reset: connection reset");
    let cooldown: JobError = StoreError::new(
        ErrorCategory::Temporary,
        mygs_store_contract::codes::RATE_LIMITED,
        "The store is busy",
    )
    .with_retry_after(90)
    .into();
    assert_eq!(cooldown.retry_after, Some(90));
    let progress = JobProgress {
        done: Some(1),
        total: Some(2),
        fraction: Some(0.5),
        bytes_per_second: Some(3),
        eta_seconds: Some(4),
        step: Some("Preparing".into()),
    };
    let back = JobProgress::from(Progress::from(progress.clone()));
    assert_eq!(back, progress);
    assert_eq!(
        Outcome::from(JobOutcome::Completed(json!({"a": 1}))),
        Outcome::Completed(json!({"a": 1}))
    );
    assert_eq!(Outcome::from(JobOutcome::Stopped), Outcome::Stopped);
}

#[test]
fn job_input_is_built_from_the_record() {
    let mut record: JobRecord = serde_json::from_str(PERSISTED).unwrap();
    let input = mygs_downloads::store_job_input(&record).unwrap();
    assert_eq!(input.id, "job-7");
    assert_eq!(input.game, "alpha");
    assert_eq!(input.action, JobAction::Download);
    assert_eq!(input.progress.done, Some(10));
    assert!(!input.cancelled);
    record.phase = JobPhase::Cancelled;
    record.payload = json!({"game": "alpha", "keep_data": true});
    let input = mygs_downloads::store_job_input(&record).unwrap();
    assert!(input.cancelled && input.keep_data);
    record.kind = JobKind::ToolInstall;
    assert!(mygs_downloads::store_job_input(&record).is_none());
    record.kind = JobKind::Download;
    record.game_id = None;
    assert!(mygs_downloads::store_job_input(&record).is_none());
}
