#[path = "../../home_for_tests.rs"]
mod home_for_tests;

use std::{fs, os::unix::fs::PermissionsExt};

fn fixture_script(path: &std::path::Path, contents: impl AsRef<str>) -> std::io::Result<()> {
    // A parallel fork can inherit another test's writable script descriptor
    // before CLOEXEC runs. Publish in a separate writer and wait for its exit,
    // so no parent-owned writable descriptor can make exec fail with ETXTBSY.
    let status = std::process::Command::new("/usr/bin/python3")
        .args([
            "-c",
            "import pathlib,sys; p=pathlib.Path(sys.argv[1]); p.write_text(sys.argv[2]); p.chmod(0o700)",
        ])
        .arg(path)
        .arg(contents.as_ref())
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(std::io::Error::other("fixture writer failed"))
    }
}

#[test]
fn standalone_sessions_are_private_and_never_follow_links() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("session.json");
    fs::write(&path, r#"{"version":2,"credentialRef":"0000000000000000000000000000000000000000000000000000000000000000","steamId":"76561197960265729","accountName":"fixture"}"#).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    assert!(mygs_store_steam::standalone::validate_session(&path).is_ok());
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(mygs_store_steam::standalone::validate_session(&path).is_err());
    let linked = root.path().join("linked.json");
    std::os::unix::fs::symlink(&path, &linked).unwrap();
    assert!(mygs_store_steam::standalone::validate_session(&linked).is_err());
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    fs::write(
        &path,
        r#"{"version":2,"credentialRef":"0000000000000000000000000000000000000000000000000000000000000000","steamId":"invalid","accountName":"fixture"}"#,
    )
    .unwrap();
    let error = mygs_store_steam::standalone::validate_session(&path)
        .unwrap_err()
        .to_string();
    assert!(!error.contains("fixture-private"));
}

#[tokio::test]
async fn standalone_rpc_requires_bound_account_and_sanitizes_child_errors() {
    use mygs_store_steam::standalone::{Runtime, RuntimeConfig};
    let root = tempfile::tempdir().unwrap();
    let executable = root.path().join("runtime");
    fixture_script(&executable, r#"#!/usr/bin/python3
import sys,json
for line in sys.stdin:
    req=json.loads(line)
    if req['operation']=='login':
        print(json.dumps({'id':req['id'],'ok':False,'error':req['payload']['refreshToken']}),flush=True)
    else:
        print(json.dumps({'id':req['id'],'ok':True,'result':{'authenticated':False,'steam_id':None}}),flush=True)
"#).unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).unwrap();
    let config = RuntimeConfig {
        binary: executable,
        root: root.path().join("core"),
        home: root.path().join("home"),
    };
    let mut runtime = Runtime::spawn(&config).await.unwrap();
    let error = runtime
        .login("fixture", "fixture-private", "76561197960265729")
        .await
        .unwrap_err()
        .to_string();
    assert!(!error.contains("fixture-private"));
    runtime.stop().await;
}

#[tokio::test]
async fn standalone_rpc_rejects_another_account_even_when_helper_claims_success() {
    use mygs_store_steam::standalone::{Runtime, RuntimeConfig};
    let root = tempfile::tempdir().unwrap();
    let executable = root.path().join("runtime");
    fixture_script(&executable, r#"#!/usr/bin/python3
import sys,json,pathlib,resource
pathlib.Path(__file__).with_name('core-limit').write_text(str(resource.getrlimit(resource.RLIMIT_CORE)[0]))
for line in sys.stdin:
    req=json.loads(line)
    print(json.dumps({'id':req['id'],'ok':True,'result':{'authenticated':True,'steam_id':'76561197960265730'}}),flush=True)
"#).unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).unwrap();
    let config = RuntimeConfig {
        binary: executable,
        root: root.path().join("core"),
        home: root.path().join("home"),
    };
    let mut runtime = Runtime::spawn(&config).await.unwrap();
    assert!(
        runtime
            .login("fixture", "fixture-private", "76561197960265729")
            .await
            .is_err()
    );
    assert_eq!(
        fs::read_to_string(root.path().join("core-limit")).unwrap(),
        "0"
    );
    runtime.stop().await;
}

fn process_alive(pid: i32) -> bool {
    fs::read_to_string(format!("/proc/{pid}/stat"))
        .ok()
        .and_then(|stat| {
            stat.rsplit_once(") ")
                .map(|(_, fields)| !fields.starts_with("Z ") && !fields.starts_with("X "))
        })
        .unwrap_or(false)
}

#[tokio::test]
async fn standalone_runtime_stop_and_drop_end_owned_helper_groups() {
    use mygs_store_steam::standalone::{Runtime, RuntimeConfig};
    for stop_explicitly in [true, false] {
        let root = tempfile::tempdir().unwrap();
        let executable = root.path().join("runtime");
        fixture_script(&executable, r#"#!/usr/bin/python3
import sys,json,os,subprocess,pathlib
child=subprocess.Popen([sys.executable,'-c','import time; time.sleep(60)'])
for line in sys.stdin:
    req=json.loads(line)
    if req['operation']=='login':
        pathlib.Path(__file__).with_name('pids.json').write_text(json.dumps([os.getpid(),child.pid]))
        result={'authenticated':True,'steam_id':'76561197960265729','runtime_library_path':'/fixture/runtime/lib:/fixture/runtime/lib32'}
    else:
        result={}
    print(json.dumps({'id':req['id'],'ok':True,'result':result}),flush=True)
    if req['operation']=='quit': break
"#).unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).unwrap();
        let config = RuntimeConfig {
            binary: executable,
            root: root.path().join("core"),
            home: root.path().join("home"),
        };
        let mut runtime = Runtime::spawn(&config).await.unwrap();
        runtime
            .login("fixture", "fixture-private", "76561197960265729")
            .await
            .unwrap();
        assert_eq!(
            runtime.environment()["LD_LIBRARY_PATH"],
            "/fixture/runtime/lib:/fixture/runtime/lib32"
        );
        let pids: Vec<i32> =
            serde_json::from_slice(&fs::read(root.path().join("pids.json")).unwrap()).unwrap();
        if stop_explicitly {
            runtime.stop().await;
        }
        drop(runtime);
        let stopped = tokio::time::timeout(std::time::Duration::from_secs(3), async {
            while pids.iter().any(|pid| process_alive(*pid)) {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .is_ok();
        // Even a failed regression check closes every fixture process it started.
        for pid in &pids {
            if process_alive(*pid) {
                unsafe {
                    libc::kill(*pid, libc::SIGKILL);
                }
            }
        }
        assert!(
            stopped,
            "owned helper group survived stop_explicitly={stop_explicitly}"
        );
    }
}

#[tokio::test]
async fn standalone_startup_errors_have_no_request_id_and_use_safe_recovery_messages() {
    use mygs_store_steam::standalone::{Runtime, RuntimeConfig};
    let root = tempfile::tempdir().unwrap();
    let executable = root.path().join("runtime");
    fixture_script(&executable, r#"#!/usr/bin/python3
import json,time
print(json.dumps({'id':None,'ok':False,'error':'steam_instance_running','result':{'detail':'fixture-private'}}),flush=True)
time.sleep(60)
"#).unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).unwrap();
    let config = RuntimeConfig {
        binary: executable,
        root: root.path().join("core"),
        home: root.path().join("home"),
    };
    let mut runtime = Runtime::spawn(&config).await.unwrap();
    let error = runtime
        .login("fixture", "fixture-private", "76561197960265729")
        .await
        .unwrap_err()
        .to_string();
    drop(runtime);
    assert!(
        error.contains("Steam services are already in use"),
        "{error}"
    );
    assert!(error.contains("Choose Steam-client mode"), "{error}");
    assert!(!error.contains("fixture-private"));
}

#[tokio::test]
async fn standalone_login_rejects_untrusted_runtime_library_paths() {
    use mygs_store_steam::standalone::{Runtime, RuntimeConfig};
    let root = tempfile::tempdir().unwrap();
    let executable = root.path().join("runtime");
    fixture_script(&executable,r#"#!/usr/bin/python3
import json,sys,pathlib
libraries=json.loads(pathlib.Path(__file__).with_name('libraries.json').read_text())
for line in sys.stdin:
    req=json.loads(line)
    print(json.dumps({'id':req['id'],'ok':True,'result':{'authenticated':True,'steam_id':'76561197960265729','runtime_library_path':libraries}}),flush=True)
"#).unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).unwrap();
    for libraries in [
        serde_json::Value::Null,
        serde_json::json!(""),
        serde_json::json!("relative"),
        serde_json::json!("/managed/lib:relative"),
        serde_json::json!("/managed/lib::/other"),
    ] {
        fs::write(
            root.path().join("libraries.json"),
            serde_json::to_vec(&libraries).unwrap(),
        )
        .unwrap();
        let config = RuntimeConfig {
            binary: executable.clone(),
            root: root.path().join("core"),
            home: root.path().join("home"),
        };
        let mut runtime = Runtime::spawn(&config).await.unwrap();
        let error = runtime
            .login("fixture", "fixture-private", "76561197960265729")
            .await
            .unwrap_err()
            .to_string();
        assert!(!error.contains("fixture-private"));
    }
}

#[test]
fn standalone_homes_isolate_account_core_files_and_leave_legacy_data_alone() {
    use mygs_store_steam::standalone::RuntimeConfig;
    let root = tempfile::tempdir().unwrap();
    let config = RuntimeConfig {
        binary: root.path().join("helper"),
        root: root.path().join("core"),
        home: root.path().join("home"),
    };
    let a = config.for_account("76561197960265729").unwrap();
    fs::write(a.home.join("progress"), b"account A").unwrap();
    let b = config.for_account("76561197960265730").unwrap();
    assert_ne!(a.home, b.home);
    assert!(!b.home.join("progress").exists());
    assert_eq!(
        config.for_account("76561197960265729").unwrap().home,
        a.home
    );
    assert_eq!(fs::read(a.home.join("progress")).unwrap(), b"account A");
    fs::create_dir_all(config.home.join(".local/share/game")).unwrap();
    fs::write(config.home.join(".local/share/game/save"), b"old progress").unwrap();
    // Games no longer write into the core's home, so old files do not block an account.
    config.for_account("76561197960265731").unwrap();
    assert_eq!(
        fs::read(config.home.join(".local/share/game/save")).unwrap(),
        b"old progress"
    );
}

#[test]
fn standalone_prefix_ownership_binds_account_game_and_canonical_directory() {
    use mygs_store_steam::environment_account::{bind_environment, validate_environment};
    let root = tempfile::tempdir().unwrap();
    let prefix = root.path().join("prefix");
    fs::create_dir(&prefix).unwrap();
    assert!(
        validate_environment(root.path(), "imported", "76561197960265729", "620", &prefix).is_err()
    );
    bind_environment(root.path(), "imported", "76561197960265729", "620", &prefix).unwrap();
    validate_environment(root.path(), "imported", "76561197960265729", "620", &prefix).unwrap();
    assert!(
        validate_environment(root.path(), "imported", "76561197960265730", "620", &prefix).is_err()
    );
    assert!(
        validate_environment(root.path(), "imported", "76561197960265729", "621", &prefix).is_err()
    );
    assert!(
        bind_environment(root.path(), "imported", "76561197960265730", "620", &prefix).is_err()
    );
    let other = root.path().join("other");
    fs::create_dir(&other).unwrap();
    assert!(
        validate_environment(root.path(), "imported", "76561197960265729", "620", &other).is_err()
    );
}

#[tokio::test]
async fn official_attachment_uses_actual_identity_without_login_or_managed_home_changes() {
    use mygs_store_steam::standalone::{
        Runtime, RuntimeConfig,
        cloud::{CloudBackend, CloudPlatform},
    };
    let root = tempfile::tempdir().unwrap();
    let exe = root.path().join("helper");
    let home = root.path().join("owner-home");
    fs::create_dir(&home).unwrap();
    fixture_script(&exe,r#"#!/usr/bin/python3
import json,sys,pathlib
assert '--attach-existing' in sys.argv
for line in sys.stdin:
    req=json.loads(line)
    with pathlib.Path(__file__).with_name('operations').open('a') as f: f.write(req['operation']+'\n')
    if req['operation']=='quit': break
    print(json.dumps({'id':req['id'],'ok':True,'result':{'attached':True,'authenticated':True,'steam_id':'76561197960265730'}}),flush=True)
"#).unwrap();
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o700)).unwrap();
    let config = RuntimeConfig {
        binary: exe,
        root: root.path().join("official-core"),
        home: home.clone(),
    };
    let mut runtime = Runtime::attach(&config).await.unwrap();
    assert!(runtime.is_attached());
    assert_eq!(runtime.account_id(), Some("76561197960265730"));
    let binding = runtime
        .cloud_binding(
            620,
            root.path().join("game"),
            CloudPlatform::LinuxNative,
            None,
        )
        .unwrap();
    assert_eq!(binding.backend, CloudBackend::Hybrid);
    assert_eq!(binding.home, home);
    assert!(
        !runtime
            .environment()
            .contains_key("STEAM_COMPAT_CLIENT_INSTALL_PATH")
    );
    assert!(!runtime.environment().contains_key("XDG_CONFIG_HOME"));
    assert!(
        runtime
            .login("MyGS account", "must-never-be-sent", "76561197960265729")
            .await
            .is_err()
    );
    runtime.stop().await;
    assert_eq!(
        fs::read_to_string(root.path().join("operations")).unwrap(),
        "status\nquit\n"
    );
    assert!(fs::read_dir(&config.home).unwrap().next().is_none());
}

#[tokio::test]
async fn incompatible_official_core_is_an_explicit_cloud_requirement_without_fallback() {
    use mygs_store_steam::standalone::{Runtime, RuntimeConfig};
    let root = tempfile::tempdir().unwrap();
    let exe = root.path().join("helper");
    fixture_script(&exe,"#!/usr/bin/python3\nimport json\nprint(json.dumps({'id':None,'ok':False,'error':'official_client_version_unsupported'}),flush=True)\n").unwrap();
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o700)).unwrap();
    let config = RuntimeConfig {
        binary: exe,
        root: root.path().join("official-core"),
        home: root.path().join("owner-home"),
    };
    let error = Runtime::attach(&config).await.err().unwrap().to_string();
    assert_eq!(
        error,
        "official-cloud-unavailable:official_client_version_unsupported"
    );
    assert!(!config.home.exists());
}

#[tokio::test]
async fn only_rejected_saved_credentials_request_a_fresh_sign_in() {
    use mygs_store_steam::standalone::{Runtime, RuntimeConfig};
    for (code, reconnect) in [
        ("runtime_operation_failed", false),
        ("signin_timeout", false),
        ("signin_unavailable", false),
        ("signin_rate_limited", false),
        ("signin_credentials_rejected", true),
    ] {
        let root = tempfile::tempdir().unwrap();
        let executable = root.path().join("runtime");
        fixture_script(
            &executable,
            format!(
                r#"#!/usr/bin/python3
import sys,json
for line in sys.stdin:
 r=json.loads(line)
 print(json.dumps({{'id':r['id'],'ok':False,'error':{code:?}}}),flush=True)
 if r['operation']=='quit':break
"#
            ),
        )
        .unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let mut runtime = Runtime::spawn(&RuntimeConfig {
            binary: executable,
            root: root.path().join("core"),
            home: root.path().join("home"),
        })
        .await
        .unwrap();
        let error = runtime
            .login("fixture", "fixture-private", "76561198000000000")
            .await
            .unwrap_err()
            .to_string();
        runtime.stop().await;
        assert_eq!(
            error.to_lowercase().contains("sign out in accounts"),
            reconnect,
            "{code}: {error}"
        );
        assert!(!error.contains("fixture-private"));
    }
}

#[tokio::test]
async fn failed_protocol_is_poisoned_instead_of_accepting_a_later_response() {
    use mygs_store_steam::standalone::{Runtime, RuntimeConfig};
    let root = tempfile::tempdir().unwrap();
    let executable = root.path().join("runtime");
    fixture_script(&executable,r#"#!/usr/bin/python3
import sys,json,pathlib
count=0
for line in sys.stdin:
 r=json.loads(line);count+=1
 pathlib.Path(__file__).with_name('count').write_text(str(count))
 print(json.dumps({'id':'wrong' if count==1 else r['id'],'ok':True,'result':{'authenticated':True,'steam_id':'76561198000000000','runtime_library_path':'/fixture/lib'}}),flush=True)
"#).unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    let mut runtime = Runtime::spawn(&RuntimeConfig {
        binary: executable,
        root: root.path().join("core"),
        home: root.path().join("home"),
    })
    .await
    .unwrap();
    assert!(
        runtime
            .login("fixture", "fixture-private", "76561198000000000")
            .await
            .is_err()
    );
    assert!(
        runtime
            .login("fixture", "fixture-private", "76561198000000000")
            .await
            .unwrap_err()
            .to_string()
            .contains("restart")
    );
    assert_eq!(fs::read_to_string(root.path().join("count")).unwrap(), "1");
    runtime.stop().await;
}
#[tokio::test]
async fn dropping_a_busy_core_requests_graceful_stop_before_forcing_it() {
    use mygs_store_steam::standalone::{Runtime, RuntimeConfig};
    let root = tempfile::tempdir().unwrap();
    let executable = root.path().join("runtime");
    fixture_script(&executable,r#"#!/usr/bin/python3
import sys,json,pathlib,signal,time
signal.signal(signal.SIGTERM,lambda *_:(pathlib.Path(__file__).with_name('graceful').write_text('stopped'),sys.exit(0)))
for line in sys.stdin:
 r=json.loads(line)
 if r['operation']=='login':
  pathlib.Path(__file__).with_name('busy').touch()
  time.sleep(30)
"#).unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    let mut runtime = Runtime::spawn(&RuntimeConfig {
        binary: executable,
        root: root.path().join("core"),
        home: root.path().join("home"),
    })
    .await
    .unwrap();
    let mut login = Box::pin(runtime.login("fixture", "fixture-private", "76561198000000000"));
    tokio::select! {
        _=&mut login=>panic!("fixture login should stay pending"),
        result=tokio::time::timeout(std::time::Duration::from_secs(3),async{while !root.path().join("busy").exists(){tokio::time::sleep(std::time::Duration::from_millis(10)).await;}})=>result.unwrap(),
    }
    drop(login);
    drop(runtime);
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while !root.path().join("graceful").exists() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
}
#[tokio::test]
async fn durable_governor_limits_fresh_core_processes_not_just_one_runtime() {
    use mygs_store_steam::standalone::{Runtime, RuntimeConfig};
    let root = tempfile::tempdir().unwrap();
    let executable = root.path().join("runtime");
    fixture_script(&executable,r#"#!/usr/bin/python3
import sys,json,pathlib
for line in sys.stdin:
 r=json.loads(line)
 if r['operation']=='login':
  with open(pathlib.Path(__file__).with_name('auth-count'),'a') as count:count.write('login\n')
 print(json.dumps({'id':r['id'],'ok':True,'result':{'ready':True,'authenticated':True,'steam_id':'76561198000000000','runtime_library_path':'/fixture/lib'}}),flush=True)
 if r['operation']=='quit':break
"#).unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    let config = RuntimeConfig {
        binary: executable,
        root: root.path().join("core"),
        home: root.path().join("home"),
    };
    let mut first = Runtime::spawn(&config).await.unwrap();
    first
        .login_with_budget(
            root.path(),
            "fixture",
            "fixture-private",
            "76561198000000000",
        )
        .await
        .unwrap();
    first.stop().await;
    let mut second = Runtime::spawn(&config).await.unwrap();
    assert!(
        second
            .login_with_budget(
                root.path(),
                "fixture",
                "fixture-private",
                "76561198000000000"
            )
            .await
            .unwrap_err()
            .to_string()
            .contains("cooling down")
    );
    second.stop().await;
    assert_eq!(
        fs::read_to_string(root.path().join("auth-count")).unwrap(),
        "login\n"
    );
}

#[tokio::test]
async fn numeric_waits_are_accepted_only_for_allowlisted_native_rate_errors() {
    use mygs_store_steam::standalone::{Runtime, RuntimeConfig};
    for (code, wait) in [
        ("signin_rate_limited", serde_json::json!(37)),
        ("signin_rate_limited", serde_json::json!(3601)),
        ("signin_rate_limited", serde_json::json!(-1)),
        ("signin_rate_limited", serde_json::json!(1.5)),
        ("signin_rate_limited", serde_json::json!("PRIVATE_CANARY")),
        ("signin_timeout", serde_json::json!(37)),
        ("signin_in_progress", serde_json::json!(37)),
    ] {
        let root = tempfile::tempdir().unwrap();
        let executable = root.path().join("runtime");
        fixture_script(&executable,format!(r#"#!/usr/bin/python3
import sys,json
for line in sys.stdin:
 r=json.loads(line)
 print(json.dumps({{'id':r['id'],'ok':False,'error':{code:?},'retry_after':json.loads({wait:?})}}),flush=True)
"#,wait=wait.to_string())).unwrap();
        let mut runtime = Runtime::spawn(&RuntimeConfig {
            binary: executable,
            root: root.path().join("core"),
            home: root.path().join("home"),
        })
        .await
        .unwrap();
        let error = runtime
            .login("fixture", "PRIVATE_TOKEN_CANARY", "76561198000000000")
            .await
            .unwrap_err()
            .to_string();
        runtime.stop().await;
        assert_eq!(
            error.contains("Retry in 37 seconds"),
            code == "signin_rate_limited" && wait == 37,
            "{error}"
        );
        assert!(!error.contains("PRIVATE_"));
    }
}
