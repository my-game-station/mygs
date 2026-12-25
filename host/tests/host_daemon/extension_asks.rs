//! An extension's questions through the running host: before Play and after a build, answered
//! by the owner or a paired device.
use super::asks::{Group, answer, asks, call, group, owner_asks};
use super::game_builds::{library_game, set_dump, v3_fixture};
use super::*;

const LAUNCH: &str = "/mygs/v1/asks/launch";

/// The test extension in `mode`. Its job for the question runs beside play, as `job` says.
async fn asking(mode: &str, job: Value, prefs: Option<&str>) -> (Host, Group) {
    let f = jobs_fixture();
    put(&f.data, "mode", mode.as_bytes());
    let mut config = json!({"admission": {"runs_while_playing": true}});
    let fields = config.as_object_mut().unwrap();
    fields.extend(job.as_object().unwrap().clone());
    job_config(&f, config);
    let group = group(&f.base.join("profile"));
    let prefs = prefs.map(str::to_owned);
    (sockets_up(start_on(f, false, prefs, None)).await, group)
}

/// What `client` is asked before Play of game `a`.
async fn launch(host: &Host, client: &Value) -> Value {
    let body = json!({"game": ext_id("a")});
    let (status, reply) = call(host, client, "POST", LAUNCH, body).await;
    assert_eq!(status, 200, "{reply}");
    reply["ask"].clone()
}

/// The Play itself: the plan of game `a` for `client`.
async fn plays(host: &Host, client: &Value) {
    let body = json!({"game": ext_id("a")});
    let path = "/mygs/internal/resolve-launch";
    let (status, plan) = call(host, client, "POST", path, body).await;
    assert_eq!(status, 200, "{plan}");
}

async fn owner_launch(host: &Host) -> Value {
    let reply = host
        .op(json!({"type": "ask.launch", "game": ext_id("a")}))
        .await;
    assert_eq!(reply["ok"], true, "{reply}");
    reply["ask"].clone()
}

async fn owner_answer(host: &Host, ask: &Value, choice: &str) -> Value {
    host.op(
        json!({"type": "ask.answer", "id": ask["id"], "revision": ask["revision"],
        "choice": choice}),
    )
    .await
}

async fn extension_jobs(host: &Host) -> Vec<Value> {
    let jobs = host.op(json!({"type": "jobs.list"})).await;
    let jobs = jobs["jobs"].as_array().unwrap();
    jobs.iter()
        .filter(|job| job["store"] == "testemu")
        .cloned()
        .collect()
}

/// The adapter's calls so far, as (moment, choice).
fn asked_adapter(host: &Host) -> Vec<Value> {
    fs::read_to_string(host.f.data.join("ask-calls.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_devices_yes_starts_the_job_and_nothing_asks_meanwhile() {
    let (mut host, group) = asking("asks", json!({"worker": "wait", "cleanup": true}), None).await;
    let listed = library_game(&host, &ext_id("a")).await;
    assert_eq!(listed["asks"], true, "{listed}");
    let ask = launch(&host, &group.tv).await;
    assert_eq!(ask["question"]["title"], "Download extra files?");
    assert_eq!(
        (&ask["mine"], &ask["present"], &ask["hold"]),
        (&json!(true), &json!("window"), &json!(false))
    );
    let call = &asked_adapter(&host)[0];
    assert_eq!(
        (&call["moment"], &call["game"]),
        (&json!("before_launch"), &json!("a"))
    );
    // The button has no `remote`: the accepted question stands in for it.
    let (status, done) = answer(&host, &group.tv, &ask, "yes").await;
    assert_eq!((status, &done["done"]), (200, &json!("job")), "{done}");
    let jobs = extension_jobs(&host).await;
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0]["id"], done["job"]);
    assert_eq!(jobs[0]["extension"]["admission"]["blocks_launch"], false);
    // While it downloads, Play asks nothing, and the adapter is not even called.
    let calls = asked_adapter(&host).len();
    assert_eq!(launch(&host, &group.tv).await, Value::Null);
    assert_eq!(owner_launch(&host).await, Value::Null);
    assert_eq!(asked_adapter(&host).len(), calls);
    // And the job does not hold Play back, from a device or here.
    plays(&host, &group.tv).await;
    let start = json!({"type": "start-local-game", "game": ext_id("a")});
    let started = host.op(start).await;
    assert_ne!(started["error"]["code"], "host-busy", "{started}");

    // The device cancels what it started; the plan that cleans up is allowed too.
    let path = format!("/mygs/v1/jobs/{}/cancel", done["job"].as_str().unwrap());
    let cancelled = super::asks::call(&host, &group.tv, "POST", &path, json!({})).await;
    assert_eq!(cancelled.0, 200, "{cancelled:?}");
    assert_eq!(job_plans(&host.f).last().unwrap()["cleanup"], true);
    let again = launch(&host, &group.tv).await;
    // A cancelled download may be asked about again.
    assert!(again["id"].is_string());
    assert_ne!(again["id"], ask["id"]);
    host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn no_twice_is_remembered_and_b_asks_again() {
    let (mut host, group) = asking("asks", json!({}), None).await;
    let ask = owner_launch(&host).await;
    // B leaves it open; the next Play shows the same one.
    assert_eq!(owner_launch(&host).await["id"], ask["id"]);
    let next = owner_answer(&host, &ask, "no").await;
    let sure = &next["next"];
    assert_eq!(sure["question"]["title"], "Are you sure?", "{next}");
    assert_eq!(sure["id"], ask["id"]);
    // B on this one too: the next Play starts over, with one open question all along.
    let first = owner_launch(&host).await;
    assert_eq!(first["question"]["id"], "extra-files");
    assert_eq!(owner_asks(&host).await.len(), 1);
    let next = owner_answer(&host, &first, "no").await;
    let sure = &next["next"];
    assert_eq!(owner_asks(&host).await.len(), 1);
    // Another device may give the last word.
    assert_eq!(asks(&host, &group.tv).await[0]["mine"], false);
    let (status, done) = answer(&host, &group.tv, sure, "dont").await;
    assert_eq!((status, &done["done"]), (200, &json!("answered")), "{done}");
    assert_eq!(owner_launch(&host).await, Value::Null);
    assert!(extension_jobs(&host).await.is_empty());

    // The reason goes while a question waits: the next Play closes it.
    fs::remove_file(host.f.data.join("asks-no")).unwrap();
    owner_launch(&host).await;
    assert_eq!(owner_asks(&host).await.len(), 1);
    put(&host.f.data, "asks-no", b"");
    assert_eq!(owner_launch(&host).await, Value::Null);
    assert!(owner_asks(&host).await.is_empty());
    host.shutdown().await.unwrap();
}

/// An adapter that hangs in the question, or dies of it, costs neither the wait nor the Play.
#[tokio::test(flavor = "multi_thread")]
async fn a_broken_adapter_does_not_hold_play() {
    for mode in ["asks-silent", "asks-crash"] {
        let (mut host, group) = asking(mode, json!({}), None).await;
        let started = Instant::now();
        assert_eq!(launch(&host, &group.tv).await, Value::Null);
        let took = started.elapsed();
        // The host's limit is 5 s; the stuck adapter sleeps for 60.
        assert!(took < Duration::from_secs(15), "{mode}: {took:?}");
        plays(&host, &group.tv).await;
        host.shutdown().await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_adapter_that_does_not_ask_is_never_called() {
    let (mut host, group) = asking("jobs", json!({}), None).await;
    assert_eq!(launch(&host, &group.tv).await, Value::Null);
    assert!(asked_adapter(&host).is_empty());
    let listed = library_game(&host, &ext_id("a")).await;
    assert!(listed.get("asks").is_none());
    let (status, refused) = call(&host, &group.tv, "POST", LAUNCH, json!({"game": "x"})).await;
    assert_eq!(
        (status, &refused["error"]["code"]),
        (400, &json!("invalid-request"))
    );
    host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn follow_ups_stop_at_four() {
    let (mut host, _) = asking("asks", json!({}), None).await;
    let question = json!({"question": {"id": "more", "title": "More?", "choices": [
        {"id": "no", "label": "No", "default": true}, {"id": "ok", "label": "Ok"}]}});
    let text = question.to_string();
    put(&host.f.data, "ask-answer.json", text.as_bytes());
    let mut ask = owner_launch(&host).await;
    let mut follow_ups = 0;
    loop {
        let reply = owner_answer(&host, &ask, "no").await;
        assert_eq!(reply["done"], "answered", "{reply}");
        if reply.get("next").is_none() {
            break;
        }
        follow_ups += 1;
        assert!(follow_ups <= 4, "{reply}");
        ask = reply["next"].clone();
    }
    assert_eq!(follow_ups, 4);
    assert!(owner_asks(&host).await.is_empty());
    host.shutdown().await.unwrap();
}

/// What an answer may not do: the question stays open and no job starts.
#[tokio::test(flavor = "multi_thread")]
async fn an_answer_cannot_start_what_it_may_not() {
    // A job from a choice that does not say it starts one.
    let (mut host, _) = asking("asks", json!({}), None).await;
    let job = json!({"job": "cheats.build"}).to_string();
    put(&host.f.data, "ask-answer.json", job.as_bytes());
    let ask = owner_launch(&host).await;
    let refused = owner_answer(&host, &ask, "no").await;
    assert_eq!(refused["error"]["code"], "action-failed", "{refused}");
    assert_eq!(owner_asks(&host).await[0]["id"], ask["id"]);
    assert!(extension_jobs(&host).await.is_empty());
    host.shutdown().await.unwrap();

    // A job that would keep the game from starting: it blocks it, it changes software, or it
    // waits for the host to be free of games.
    for job in [
        json!({"admission": {"blocks_launch": true, "runs_while_playing": true}}),
        json!({"changes_software": true}),
        json!({"admission": {}}),
    ] {
        let (mut host, group) = asking("asks", job.clone(), None).await;
        let ask = launch(&host, &group.tv).await;
        let (status, refused) = answer(&host, &group.tv, &ask, "yes").await;
        let code = &refused["error"]["code"];
        assert_eq!((status, code), (409, &json!("action-failed")), "{job}");
        assert_eq!(asks(&host, &group.tv).await[0]["id"], ask["id"]);
        assert!(extension_jobs(&host).await.is_empty());
        host.shutdown().await.unwrap();
    }

    // Something of the host's own, which is no button of the page.
    let (f, _) = v3_fixture();
    put(&f.data, "mode", b"asks");
    let job = json!({"job": "clean"}).to_string();
    put(&f.data, "ask-answer.json", job.as_bytes());
    let mut host = sockets_up(start_on(f, false, None, None)).await;
    let ask = owner_launch(&host).await;
    let refused = owner_answer(&host, &ask, "yes").await;
    assert_eq!(refused["error"]["code"], "action-failed", "{refused}");
    assert!(extension_jobs(&host).await.is_empty());
    host.shutdown().await.unwrap();

    // The owner turned installing from other devices off.
    let off = "[host]\nremote_install=false\n";
    let (mut host, group) = asking("asks", json!({}), Some(off)).await;
    let ask = launch(&host, &group.tv).await;
    assert_eq!(ask["question"]["choices"][1]["locked"], true);
    let (status, refused) = answer(&host, &group.tv, &ask, "yes").await;
    let code = &refused["error"]["code"];
    assert_eq!((status, code), (403, &json!("remote-install-off")));
    host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn the_pages_button_and_a_removed_extension_close_the_question() {
    let (mut host, _) = asking("asks", json!({"worker": "wait"}), None).await;
    owner_launch(&host).await;
    assert_eq!(owner_asks(&host).await.len(), 1);
    let press = json!({"type": "page.job", "game": ext_id("a"), "item": "cheats.build"});
    let started = host.op(press).await;
    assert_eq!(started["ok"], true, "{started}");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !owner_asks(&host).await.is_empty() {
        assert!(Instant::now() < deadline, "still asked");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    host.shutdown().await.unwrap();

    let (mut host, _) = asking("asks", json!({}), None).await;
    owner_launch(&host).await;
    let set = |on: bool| json!({"type": "extensions.set_enabled", "id": "testemu", "enabled": on});
    assert_eq!(host.op(set(false)).await["ok"], true);
    assert!(owner_asks(&host).await.is_empty(), "off");
    assert_eq!(host.op(set(true)).await["ok"], true);
    owner_launch(&host).await;
    assert_eq!(owner_asks(&host).await.len(), 1);
    let removed = host
        .op(json!({"type": "extensions.remove", "id": "testemu"}))
        .await;
    assert_eq!(removed["ok"], true, "{removed}");
    assert!(owner_asks(&host).await.is_empty());
    host.shutdown().await.unwrap();
}

/// The host stopped after the job was stored and before the question was ended.
#[tokio::test(flavor = "multi_thread")]
async fn a_question_that_started_a_job_is_not_asked_after_a_restart() {
    let (mut host, _) = asking("asks", json!({"worker": "wait"}), None).await;
    let ask = owner_launch(&host).await;
    let file = mygs_library::layout::data(&host.f.inputs.data_home).join("asks/asks.json");
    let open = fs::read(&file).unwrap();
    let done = owner_answer(&host, &ask, "yes").await;
    assert_eq!(done["done"], "job", "{done}");
    host.shutdown().await.unwrap();
    fs::write(&file, open).unwrap();
    let mut host = restarted(host).await;
    assert!(owner_asks(&host).await.is_empty());
    host.shutdown().await.unwrap();
}

/// After a build the question waits as a toast: nobody asked for it.
#[tokio::test(flavor = "multi_thread")]
async fn a_finished_build_asks_in_the_background() {
    let (f, _) = v3_fixture();
    put(&f.data, "mode", b"asks");
    job_config(&f, json!({"worker": "build"}));
    let dump = f.base.join("dump");
    let mut host = sockets_up(start_on(f, false, None, None)).await;
    assert_eq!(set_dump(&host, &dump).await["ok"], true);
    let deadline = Instant::now() + Duration::from_secs(20);
    let build = json!({"type": "game.build", "game": ext_id("a"), "action": "build"});
    while host.op(build.clone()).await["ok"] != true {
        assert!(Instant::now() < deadline, "never built");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let ask = loop {
        if let Some(ask) = owner_asks(&host).await.pop() {
            break ask;
        }
        assert!(Instant::now() < deadline, "never asked");
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert_eq!(ask["present"], "toast", "{ask}");
    assert_eq!(asked_adapter(&host)[0]["moment"], "after_install");
    // Play needs the answer now: the same question, as a window.
    let shown = owner_launch(&host).await;
    assert_eq!(
        (&shown["id"], &shown["present"]),
        (&ask["id"], &json!("window"))
    );
    host.shutdown().await.unwrap();
}
