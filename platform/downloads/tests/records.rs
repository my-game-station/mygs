use mygs_downloads::{
    ErrorCategory, ExtensionJob, JobAdmission, JobCategory, JobError, JobKind, JobNotify, JobPhase,
    JobRecord, JobStage, Outcome, Progress,
};
use serde_json::json;

fn record(phase: JobPhase) -> JobRecord {
    JobRecord {
        id: "job-1".into(),
        kind: JobKind::ToolInstall,
        store: "store-a".into(),
        game_id: Some("440".into()),
        title: Some("Team Fortress 2".into()),
        cover: None,
        created: 1,
        updated: 2,
        order: 3,
        phase,
        status: "Queued".into(),
        progress: Progress {
            done: Some(10),
            total: Some(100),
            fraction: Some(0.1),
            bytes_per_second: None,
            eta_seconds: Some(9),
            step: None,
        },
        last_error: Some(ErrorCategory::Temporary),
        last_error_code: None,
        last_error_input: None,
        history: vec![(1, "Queued".into())],
        payload: json!({"depots": [1, 2]}),
        stage: None,
        extension: None,
        step: None,
    }
}

#[test]
fn records_round_trip_in_snake_case() {
    for phase in [
        JobPhase::Queued,
        JobPhase::PausedWhilePlaying,
        JobPhase::WaitingRetry {
            at: 30,
            reason: "Network error, retrying in 20 s".into(),
        },
        JobPhase::NeedsOwner {
            category: ErrorCategory::Account,
            fix: "Reconnect the store in Accounts".into(),
        },
    ] {
        let original = record(phase);
        let value = serde_json::to_value(&original).unwrap();
        assert_eq!(value["kind"], "tool_install");
        assert_eq!(value["last_error"], "temporary");
        let back: JobRecord = serde_json::from_value(value).unwrap();
        assert_eq!(back, original);
    }
    let value = serde_json::to_value(record(JobPhase::NeedsOwner {
        category: ErrorCategory::Storage,
        fix: "Free space or choose another location".into(),
    }))
    .unwrap();
    assert_eq!(
        value["phase"],
        json!({"state": "needs_owner", "category": "storage", "fix": "Free space or choose another location"})
    );
    assert_eq!(
        serde_json::to_value(JobPhase::PausedByUser).unwrap(),
        json!({"state": "paused_by_user"})
    );
}

#[test]
fn job_error_cause_is_never_serialized() {
    let error = JobError {
        retry_after: None,
        category: ErrorCategory::Temporary,
        code: None,
        message: "Network error".into(),
        cause: "token=secret connection reset".into(),
        input: None,
    };
    let text = serde_json::to_string(&error).unwrap();
    assert!(!text.contains("secret"), "{text}");
    assert_eq!(error.to_string(), "Network error");
    let back: JobError = serde_json::from_str(&text).unwrap();
    assert_eq!(back.category, ErrorCategory::Temporary);
    assert!(back.code.is_none());
    assert!(serde_json::to_value(&back).unwrap().get("code").is_none());
    assert!(back.cause.is_empty());
    let typed = JobError::from(mygs_store_contract::StoreError::new(
        ErrorCategory::Conflict,
        mygs_store_contract::codes::UPDATE_REQUIRED,
        "Update required",
    ));
    let wire = serde_json::to_value(&typed).unwrap();
    assert_eq!(wire["code"], "update-required");
    assert_eq!(
        serde_json::from_value::<JobError>(wire).unwrap().code,
        typed.code
    );
    let outcome = Outcome::Completed(json!({"installed": true}));
    let back: Outcome = serde_json::from_value(serde_json::to_value(&outcome).unwrap()).unwrap();
    assert_eq!(back, outcome);
}

#[test]
fn extension_categories_and_old_journals_round_trip() {
    // The pre-F journal shape for a queued install-release request.
    let journal = json!({
        "id": "2dd0e678-4872-42dd-a0fb-894ebfd2c79d", "kind": "extension-install",
        "store": "extensions", "game_id": null, "title": "Test 1.1.0", "cover": null,
        "created": 1, "updated": 1, "order": 1, "phase": {"state": "queued"},
        "status": "Queued", "progress": {"done": null, "total": null, "fraction": null,
            "bytes_per_second": null, "eta_seconds": null},
        "last_error": null, "history": [[1, "Queued"]],
        "payload": {"url": "https://github.com/o/r", "set_channel": false,
            "extension": {"id": "testemu", "name": "Test", "version": "1.1.0",
                "tag": "v1.1.0", "channel": "stable"}}
    });
    let mut record: JobRecord = serde_json::from_value(journal.clone()).unwrap();
    assert_eq!(record.kind, JobKind::ExtensionInstall);
    assert_eq!(record.category(), JobCategory::Downloads);
    assert_eq!(serde_json::to_value(&record).unwrap(), journal);

    record.kind = JobKind::CloudUpload;
    assert_eq!(record.category(), JobCategory::Background);
    record.kind = JobKind::Extension;
    record.game_id = Some("adapter-game".into());
    let mut extension: ExtensionJob = serde_json::from_value(json!({
        "item": "build", "label": "Build", "steps": ["Checking"], "admission": {},
        "notify": {"completed": true, "failed": true}, "changes_software": false,
        "resumable": false, "cleanup": false
    }))
    .unwrap();
    for (counts, game, category, word) in [
        (false, None, JobCategory::Background, "background"),
        (false, Some("adapter-game"), JobCategory::Game, "game"),
        (
            true,
            Some("adapter-game"),
            JobCategory::Downloads,
            "downloads",
        ),
    ] {
        record.game_id = game.map(str::to_owned);
        extension.admission.counts_against_downloads = counts;
        record.extension = Some(extension.clone());
        assert_eq!(record.category(), category);
        let value = serde_json::to_value(&record).unwrap();
        assert_eq!(value["kind"], "extension");
        assert_eq!(serde_json::to_value(category).unwrap(), word);
        assert_eq!(serde_json::from_value::<JobRecord>(value).unwrap(), record);
    }
}

#[test]
fn extension_job_and_stage_read_the_sheet_view() {
    let extension = json!({"item": "build", "label": "Build game files",
        "steps": ["Checking the dump", "Relinking", "Writing"],
        "admission": {"blocks_launch": true, "pauses_while_playing": false,
                      "runs_while_playing": false, "counts_against_downloads": false},
        "notify": {"completed": true, "failed": true},
        "changes_software": true, "resumable": false, "cleanup": true,
        "game": "9f3c0d1e2a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f9a0b1c2d3e4f"});
    let job: ExtensionJob = serde_json::from_value(extension.clone()).unwrap();
    assert_eq!(serde_json::to_value(&job).unwrap(), extension);
    let mut without_game = extension.clone();
    without_game.as_object_mut().unwrap().remove("game");
    let bare: ExtensionJob = serde_json::from_value(without_game.clone()).unwrap();
    assert_eq!(
        (bare.game.as_ref(), serde_json::to_value(&bare).unwrap()),
        (None, without_game)
    );

    let stage = json!({"index": 1, "count": 3, "word": "Relinking", "unit": "files", "message": "libSceAudio.prx"});
    let s: JobStage = serde_json::from_value(stage.clone()).unwrap();
    assert_eq!(serde_json::to_value(&s).unwrap(), stage);
    let plain = JobStage {
        index: 0,
        count: 3,
        word: "Checking the dump".into(),
        unit: None,
        message: None,
    };
    assert_eq!(
        serde_json::to_value(&plain).unwrap(),
        json!({"index": 0, "count": 3, "word": "Checking the dump"})
    );

    let mut r = record(JobPhase::Running);
    r.kind = JobKind::Extension;
    r.stage = Some(s);
    r.extension = Some(job);
    let back: JobRecord = serde_json::from_value(serde_json::to_value(&r).unwrap()).unwrap();
    assert_eq!(back, r);
    assert_eq!(
        serde_json::to_value(JobAdmission::default()).unwrap(),
        json!({"blocks_launch": false,
        "pauses_while_playing": false, "runs_while_playing": false, "counts_against_downloads": false})
    );
    assert_eq!(
        JobNotify::default(),
        JobNotify {
            completed: true,
            failed: true
        }
    );
}
