//! One-off requests to a member host on their own connection (`group::connect`): its status
//! (`Native.check`), its stream settings for this device and the connection test
//! (`Native.deviceStream`), and finding it from its hints (`Native.locate`).
use crate::group::{connect, failure, refused};
use anyhow::Result;
use jni::{
    JNIEnv,
    objects::{JByteArray, JClass, JString},
    sys::{jlong, jstring},
};
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::time::Duration;

fn unreachable() -> anyhow::Error {
    refused("unreachable")
}

/// Whether the member host answers and still counts this device: `{ok:true}` with what it
/// reports of itself, `removed` or `not-member` when it refuses, `unreachable` when the
/// address did not answer. Its Tailscale names and Wake addresses go to the reach hints.
pub(crate) async fn check(address: SocketAddr, certificate: &[u8]) -> Result<Value> {
    let (_endpoint, connection) =
        tokio::time::timeout(Duration::from_secs(8), connect(address, certificate))
            .await
            .map_err(|_| unreachable())??;
    let reply = tokio::time::timeout(
        Duration::from_secs(8),
        mss_transport::request::<_, Value>(
            &connection,
            &json!({"version":1,"action":{"type":"status"}}),
        ),
    )
    .await
    .map_err(|_| unreachable());
    connection.close(0u32.into(), b"checked");
    let reply = reply??;
    if reply["ok"] != true {
        return Err(refused("error"));
    }
    crate::group::record_reported(
        &mss_transport::group::device_id_of(certificate),
        mss_transport::reach_hints::reported(&reply),
    );
    let mut public = json!({"ok":true});
    if let Some(value) = reply.get("quiet_while_streaming") {
        public["quiet_while_streaming"] = value.clone();
    }
    Ok(public)
}

async fn device_stream(address: SocketAddr, certificate: &[u8], action: Value) -> Result<Value> {
    use mss_transport::connection_test;
    let op = action["type"].as_str().unwrap_or_default();
    anyhow::ensure!(
        matches!(
            op,
            "device_stream_get" | "device_stream_set" | "connection_test"
        ),
        "invalid device stream operation"
    );
    let (_endpoint, peer) =
        tokio::time::timeout(Duration::from_secs(3), connect(address, certificate)).await??;
    let request = |action| json!({"version":1,"action":action});
    let status: Value = tokio::time::timeout(
        Duration::from_secs(3),
        mss_transport::request(&peer, &request(json!({"type":"status"}))),
    )
    .await??;
    let test = connection_test::supported(&status, connection_test::CAPABILITY);
    let settings = connection_test::supported(&status, connection_test::SETTINGS_CAPABILITY);
    let result = if op == "connection_test" && test {
        match connection_test::run(&peer, &Value::Null).await {
            Ok(report) => json!({"ok":true,"report":report}),
            Err(error) => {
                json!({"ok":false,"reason":error.downcast_ref::<connection_test::Refusal>()
                .copied().unwrap_or(connection_test::Refusal::ConnectionTestUnavailable).code()})
            }
        }
    } else if op != "connection_test" && settings {
        let mut result: Value = tokio::time::timeout(
            Duration::from_secs(3),
            mss_transport::request(&peer, &request(action)),
        )
        .await??;
        result["connection_test"] = json!(test);
        result
    } else {
        json!({"ok":false,"connection_test":test,"reason":"unsupported"})
    };
    peer.close(0u32.into(), b"done");
    Ok(result)
}

/// On the runtime that outlives the call: one that ends with it takes the connection's close along
/// unsent, and the host then keeps that connection until its idle limit.
fn block_on<T>(env: &JNIEnv, work: impl std::future::Future<Output = Result<T>>) -> Result<T> {
    crate::feature_pool::remember_vm(env);
    run(work)
}
fn run<T>(work: impl std::future::Future<Output = Result<T>>) -> Result<T> {
    crate::feature_pool::runtime()?.block_on(work)
}

pub(crate) fn parse_address(address: &str) -> Result<SocketAddr> {
    if address.len() > 256 {
        return Err(refused("invalid"));
    }
    address.parse().map_err(|_| refused("invalid"))
}

fn reply(env: &mut JNIEnv, result: Result<Value>) -> jstring {
    let text = result.unwrap_or_else(|error| failure(&error)).to_string();
    env.new_string(text)
        .map(|s| s.into_raw())
        .unwrap_or(std::ptr::null_mut())
}
fn text(env: &mut JNIEnv, value: &JString) -> Result<String> {
    Ok(env.get_string(value)?.into())
}
fn certificate(env: &mut JNIEnv, value: JByteArray) -> Result<Vec<u8>> {
    anyhow::ensure!(
        env.get_array_length(&value)? <= 32768,
        "invalid host certificate"
    );
    Ok(env.convert_byte_array(value)?)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_app_mygs_receiver_Native_deviceStream(
    mut env: JNIEnv,
    _class: JClass,
    address: JString,
    cert: JByteArray,
    action_json: JString,
) -> jstring {
    let result = (|| {
        let address = parse_address(&text(&mut env, &address)?)?;
        let certificate = certificate(&mut env, cert)?;
        let action = text(&mut env, &action_json)?;
        anyhow::ensure!(
            action.len() <= mss_transport::MAX_CONTROL,
            "invalid device stream operation"
        );
        block_on(
            &env,
            device_stream(address, &certificate, serde_json::from_str(&action)?),
        )
    })();
    reply(&mut env, result)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_app_mygs_receiver_Native_check(
    mut env: JNIEnv,
    _class: JClass,
    address: JString,
    cert: JByteArray,
) -> jstring {
    let result = (|| {
        let address = parse_address(&text(&mut env, &address)?)?;
        let certificate = certificate(&mut env, cert)?;
        block_on(&env, check(address, &certificate))
    })();
    reply(&mut env, result)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_app_mygs_receiver_Native_locate(
    mut env: JNIEnv,
    _class: JClass,
    saved: JString,
    hints: JString,
    cert: JByteArray,
    timeout_ms: jlong,
) -> jstring {
    let result = (|| {
        anyhow::ensure!(
            (100..=10000).contains(&timeout_ms),
            "locate timeout must be 100..10000 ms"
        );
        let certificate = certificate(&mut env, cert)?;
        let (identity, reach_key) = crate::group::identity()?;
        let hints = crate::locate::hints(
            &text(&mut env, &saved)?,
            &text(&mut env, &hints)?,
            Some(SocketAddr::from((
                mygs_discovery::find::MDNS_GROUP,
                mygs_discovery::find::MDNS_PORT,
            ))),
            reach_key,
        )?;
        block_on(&env, async {
            Ok(crate::locate::locate(
                &hints,
                &certificate,
                &identity,
                Duration::from_millis(timeout_ms as u64),
            )
            .await)
        })
    })();
    reply(&mut env, result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mss_transport::{ServerIdentity, bind_server, quinn};

    #[test]
    fn the_host_hears_the_close_of_a_finished_call() -> Result<()> {
        let host = tokio::runtime::Runtime::new()?;
        let identity = ServerIdentity::generate()?;
        let server = {
            let _entered = host.enter();
            bind_server("127.0.0.1:0".parse()?, &identity)?
        };
        let hints = crate::locate::hints(&server.local_addr()?.to_string(), "{}", None, None)?;
        let ended = host.spawn(async move {
            let connection = server.accept().await.unwrap().await.unwrap();
            connection.closed().await
        });
        let me = ServerIdentity::generate()?;
        let certificate = identity.certificate_der();
        let wait = Duration::from_secs(5);
        let reply = run(async { Ok(crate::locate::locate(&hints, certificate, &me, wait).await) })?;
        assert_eq!(reply["ok"], true);
        let ended = host.block_on(ended)?;
        assert!(
            matches!(ended, quinn::ConnectionError::ApplicationClosed(_)),
            "{ended}"
        );
        Ok(())
    }
}
