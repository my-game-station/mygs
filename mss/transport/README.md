# mss-transport

Independent MIT MyGS transport. Quinn QUIC/TLS 1.3 with `mygs/1` ALPN and reliable,
bounded JSON control streams; unreliable bounded media fragmentation.

```rust,ignore
let identity = ServerIdentity::load_or_create("local/identity")?;
let endpoint = bind_server("0.0.0.0:48189".parse()?, &identity)?; // hosting.port
// On the client, obtain and verify the host certificate out of band during pairing.
let (client_endpoint, connection) = connect(host_addr, trusted_der).await?;
let response: Response = request(&connection, &request_value).await?;
```

`ServerIdentity::certificate_der()` gives public DER bytes; `fingerprint()` returns
SHA-256 lowercase hexadecimal. Private identity material lives in an atomically
created owner-only `identity.json`. Server name is `mygs.local`; the supplied cert
is the sole client trust anchor. No trust-all verifier and no 0-RTT application data.
Client identity/authorization and revocation are host application policy and must
be checked before launch, input, or media. Transport encryption is not pairing.

Server loop: `endpoint.accept().await`, await connecting, then `connection.accept_bi()`.
Use `read_json(&mut recv)` and `write_json(&mut send, &response)`, then `send.finish()`.
JSON is prefixed by a big-endian u32 length, max 64KiB; operations time out after 30s.

Media: `fragment(kind, frame_id, bytes, mtu)` yields `Vec<bytes::Bytes>` for
`connection.send_datagram()`. MTU includes the 24-byte MyGS header; use
`connection.max_datagram_size()` (typically around 1200), not a fixed path assumption.
Receiver: `Reassembler::default().push(&packet, Instant::now())` yields
`Option<MediaFrame { kind, frame_id, payload }>`; expire periodically when idle.
Kinds are Video, Audio, Input, Feedback. Per-connection instances bound frames to
4MiB, pending frames to 8, reserved payload to 8MiB, 4096 fragments/frame, age to 250ms.
Older incomplete frames are evicted under pressure; missing packets never block newer
frames. Codec timestamps/keyframes and sequence/replay policy belong to higher layers.

## Modules added since

The sections below describe the QUIC basics. Today video goes over plain UDP by default with
QUIC as fallback; the rest of the crate:

| Module | What |
| --- | --- |
| `media_udp` | Token- and sequence-prefixed media on its own UDP socket (`hosting.media_port`, 48190); QUIC negotiates the token |
| `media_crypto` | `media-aead-v1`: AES-256-GCM or ChaCha20-Poly1305 for UDP media, keyed from the TLS exporter; the host seals only off a LAN route unless the receiver lists `media-aead-on` |
| `fec`, `fec_rs` | XOR parity (fixed 4+1, Adaptive 2+1 to 8+1) and Reed-Solomon video parity (`fec-rs-v1`) |
| `pacer` | Send pacing at eight times the video rate within half a frame |
| `burst_period` | Flags loss bursts that recur at a fixed period, such as a Wi-Fi scan |
| `delivery`, `drop_report`, `stream_stats` | Receiver ordering (`gap_verdict`, early loss), delivery reports and the stats overlay figures |
| `h264_recovery`, `hevc_recovery`, `av1_recovery` | Reference-loss gates per codec |
| `reach` | `reach::find`: finds a group member by its certificate from every hint |
| `feature` | The paired-device API routes and their permission table (`FeatureRequest::validate`) |
| `group`, `reach_hints` | The one trusted group: signed entries, the join check, sync, the leave outbox (shared with the Android app); where each member was last seen |
| `connection_test` | The UDP connection test of the device sheet |

`bytes` and `quinn` are reexported. Tests exercise encrypted loopback, certificate
rejection, atomic identity persistence, message limits, and media bounds/expiry.

## Stream epochs and optional FEC

`epoch_for_session(session_id)` validates a 64-hex-character generation and derives
its nonzero first 64 bits. Reverse media uses `fragment_epoch(kind,epoch,frame_id,
payload,mtu)`: MGS2 header 32 bytes, extending MGS1 by inserting epoch:u64BE at12..20
and shifting frame_id to20..28,total to28..32. Reassembly keys include epoch.
Receivers must filter the fresh stream epoch before FEC/reordering/decoder/feedback,
and clear pending media on every successful attach. `fragment()` retains MGS1/epoch0
for existing input tests; input still carries its full generation in its envelope.

Optional dependency-free XOR FEC uses 4 originals plus 1 parity (25% payload overhead).
`FecEncoder::default().push(frame)` emits the unchanged original immediately, plus
parity after four contiguous aligned IDs of the same kind/epoch. No partial-group
flush is required because originals never wait. Only Video/Audio are protected;
source chunks larger than 1128 bytes pass through without parity.

`FecDecoder::default().push(frame,Instant)` emits originals immediately and recovers
one missing original when three originals and parity are available. Two losses do
not fabricate data. Call expire(now) while idle. Decoder locks to one epoch; reset
it at attach. Per-kind replay windows reject duplicates and old IDs, groups expire
at 200 ms, <=256 groups and <=8 MiB stored payload; actual shard/group limits are tighter.
`pending_groups()`, `buffered_bytes()`, and `recovered_frames()` expose diagnostics.

Parity is MediaKind5, with outer frame_id=(start_id*8)+originalkind so audio/video
parity IDs cannot collide. Payload 32-byte header: AFEC magic4, version1:u8,
originalkind:u8,count4:u8,reserved0:u8,start_id:u64BE,lengths[4]:u32BE, followed by XOR
bytes padded to maximum source length. Count/kind/ID/length/epoch consistency is
validated before recovery. Parity is protected by the existing authenticated QUIC
connection. This does not add retransmission or reliable HOL blocking.

940-byte video TS chunks (5*188) and 960-byte PCM chunks leave enough room for parity
plus epoch framing on conservative QUIC datagrams. FEC is Adaptive by default
(`streaming.fec`).

## Optional capture timestamps and whole access units

`MediaFrame.pts_ns` is optional attachment running-time. `fragment_timed(kind,
epoch,id,pts_ns,payload,mtu)` emits MGS3: the MGS2 layout plus source PTS u64BE at
32..40 (40-byte header). MGS1/2 still decode as None. Values above signed 64-bit nanoseconds and
inconsistent PTS across fragments are rejected. The transport preserves timestamps;
it does not establish their producer provenance or synthesize them from arrival.

Timed FEC uses AFEC version 2: the original 32-byte header plus four u64BE timestamps
(64 bytes total), recovering the missing shard's PTS and payload. Version 1 remains
untimed. `FecEncoder.flush()` emits parity for a 1..4-shard tail; unused length and
PTS fields are zero. No original waits for parity. Decoder validates count, metadata
and bounds; each group starts on a four-ID boundary.

`AccessUnitEncoder.encode(epoch,pts_ns,&annex_b_au)` wraps complete video AUs into
<=940-byte shards: AAU1 magic4, AU id u64BE, shard index/count u16BE each, total AU
length u32BE (20-byte header). Each AU advances outer shard IDs to the next multiple
of 4; unused IDs are not phantom data. Apply FEC to shards, flush at each AU boundary,
and then fragment each emitted frame with its own PTS.

On receipt, check epoch before time use, run FEC, then
`AccessUnitReassembler.push(frame,now)` and order completed AU IDs. The result has
Video kind, frame_id=AU ID, full AnnexB payload, and the original common PTS.
Reassembly is bounded to 4 MiB/AU, eight pending units, 8 MiB including reserved slot
metadata, and 250 ms. Expired/completed AUs reject late replay; conflicting metadata
or payload duplicates fail. Call expire(now) during idle periods.

## Ordered native HID feedback (optional Linux native lease)

Native output report02 updates have partial-validity bits. They must preserve
source order; replacing a trigger update with a newer LED update can leave the
trigger state stale. `open_native_hid(&connection, epoch, cancel)` opens a separate
reliable unidirectional QUIC stream with priority100, returning a
`NativeHidSender` and worker `JoinHandle<Result<()>>`. The connection must already
be authenticated and application-authorized for the current native owner.
`try_send(&[u8])` validates report02 and length2..64 without interpreting Sony bits.
When its32-report queue is full, `try_send` drops the report and returns `Ok(false)`;
the host re-sends its whole remembered output state every 50 ms, which corrects it.
`close()`, cancellation, sender drop, peer STOP_SENDING,
connection failure or a stalled write also end the worker. Observe worker errors;
no retry with an old report or old epoch is implicit.

Wire: `AGHF` magic4, version1:u16BE, reserved0:u16BE, epoch:u64BE, then repeated
sequence:u64BE (starting0, strictly consecutive), length:u8, opaque report bytes.
`NativeHidReader::new(recv, expected_epoch)` checks the newest Stream response epoch;
`next()` yields `NativeHidReport {sequence,report}` or EOF. EOF/error/cancellation
must stop the lease. Idle periods have no frame timeout. Once a header/report's
first byte arrives, its complete remainder has2seconds; length validation precedes
allocation (at most64bytes). Discard the reader if `next` is cancelled part-way
through a frame; do not reuse an interrupted parser. Create at most one reader/
sender for an active epoch and discard superseded generations.

This path shares QUIC congestion control with media but no media datagram queue.
It guarantees ordered delivery while connected, rather than real-time USB/audio
fidelity. Mobile clients do not advertise this optional native HID capability.
Tests exercise pinned encrypted loopback, real UDP packet loss/reordering,
byte-split frames, distinct partial-update ordering, epoch/replay/size rejection,
queue overload, peer stop and partial-frame deadlines without physical hardware.
