use mygs_extension::frame::{self, MAX_MESSAGE};
use serde_json::json;

#[tokio::test]
async fn round_trip_async_and_blocking() {
    let (mut a, mut b) = tokio::io::duplex(1 << 21);
    frame::write(&mut a, &json!({"id": 1, "method": "hello"}))
        .await
        .unwrap();
    assert_eq!(frame::read(&mut b).await.unwrap()["method"], "hello");

    let mut buf = Vec::new();
    frame::write_blocking(&mut buf, &json!({"x": [1, 2]})).unwrap();
    assert_eq!(&buf[..4], &(buf.len() as u32 - 4).to_be_bytes());
    assert_eq!(
        frame::read_blocking(&mut buf.as_slice()).unwrap()["x"][1],
        2
    );
}

#[tokio::test]
async fn rejects_oversized_and_truncated() {
    let big = json!("a".repeat(MAX_MESSAGE));
    let (mut a, _b) = tokio::io::duplex(64);
    assert!(frame::write(&mut a, &big).await.is_err());

    let mut header = ((MAX_MESSAGE + 1) as u32).to_be_bytes().to_vec();
    header.extend_from_slice(b"{}");
    assert!(frame::read_blocking(&mut header.as_slice()).is_err());

    let truncated = [0u8, 0, 0, 10, b'{'];
    assert!(frame::read_blocking(&mut &truncated[..]).is_err());
}
