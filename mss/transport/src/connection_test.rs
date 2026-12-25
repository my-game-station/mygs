//! Paired control frames and UDP packet accounting for Test connection.

use crate::{UdpMediaClient, UdpMediaServer, read_json, write_json};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::net::{IpAddr, SocketAddr};
use std::time::{Duration, Instant};

pub const CAPABILITY: &str = "connection-test-v1";
pub const SETTINGS_CAPABILITY: &str = "device-stream-settings-v1";
const RATES: [u32; 6] = [10, 20, 40, 60, 80, 100];
const PACKET_BYTES: usize = 1200;
const PAYLOAD_BYTES: usize = PACKET_BYTES - crate::UDP_TOKEN_LEN;
const PACKET_BITS: u32 = PACKET_BYTES as u32 * 8;
const ARRIVAL_GRACE: Duration = Duration::from_millis(120);
pub const LIMIT: Duration = Duration::from_secs(16);
const FRAME_LIMIT: Duration = Duration::from_secs(3);

pub fn supported(status: &Value, capability: &str) -> bool {
    status["ok"] == true && crate::wire::lists(status, capability)
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Refusal {
    StreamLive,
    ConnectionTestBusy,
    ConnectionTestUnavailable,
}

impl Refusal {
    pub fn code(self) -> &'static str {
        match self {
            Self::StreamLive => "stream-live",
            Self::ConnectionTestBusy => "connection-test-busy",
            Self::ConnectionTestUnavailable => "connection-test-unavailable",
        }
    }
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.code())
    }
}

impl std::error::Error for Refusal {}

#[derive(Debug, Serialize, Deserialize)]
struct Offer {
    ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    port: Option<u16>,
    // Do not round the random 64-bit token through a JavaScript number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reason: Option<Refusal>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Event {
    Step { rate_mbps: u32 },
    Done,
}

#[derive(Debug, Serialize, Deserialize)]
struct Feedback {
    received: u32,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Step {
    pub rate_mbps: u32,
    pub sent: u32,
    pub received: u32,
    pub loss_percent: f64,
    pub jitter_ms: f64,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Report {
    pub steps: Vec<Step>,
    pub highest_clean_mbps: u32,
    pub jitter_ms: f64,
    pub suggestion: Suggestion,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Suggestion {
    pub settings: Value,
}

fn suggestion(clean: u32) -> Suggestion {
    let usable = f64::from(clean) * 0.7;
    let (resolution, typical, codec) = if usable >= 40.0 {
        ("3840x2160", 60, "hevc")
    } else if usable >= 25.0 {
        ("2560x1440", 35, "h264")
    } else if usable >= 15.0 {
        ("1920x1080", 20, "h264")
    } else {
        ("1280x720", u32::MAX, "h264")
    };
    Suggestion {
        settings: json!({
            "display.resolution": resolution,
            "display.fps": 60,
            "streaming.video_codec": codec,
            "streaming.bitrate": (usable.floor() as u32).min(typical),
        }),
    }
}

#[derive(Default)]
struct Loss(u8);

impl Loss {
    fn stop(&mut self, sent: u32, received: u32) -> bool {
        self.0 += u8::from((sent.saturating_sub(received)) * 100 > 5 * sent);
        self.0 >= 2
    }
}

fn packets(rate_mbps: u32) -> u32 {
    rate_mbps * 1_000_000 / PACKET_BITS
}

fn packet_offset(index: u32, rate_mbps: u32) -> Duration {
    Duration::from_nanos(u64::from(index) * u64::from(PACKET_BITS) * 1000 / u64::from(rate_mbps))
}

pub async fn refuse(send: &mut quinn::SendStream, reason: Refusal) -> Result<()> {
    write_json(
        send,
        &Offer {
            ok: false,
            port: None,
            token: None,
            reason: Some(reason),
        },
    )
    .await?;
    send.finish()?;
    Ok(())
}

/// The authenticated peer opens the UDP socket with the same token hello that
/// opens media. The server never takes an address or rate from a control request.
pub async fn serve(
    local: SocketAddr,
    peer_ip: IpAddr,
    send: &mut quinn::SendStream,
    recv: &mut quinn::RecvStream,
) -> Result<()> {
    let deadline = tokio::time::Instant::now() + LIMIT;
    let udp = UdpMediaServer::bind_port(local, peer_ip).await?;
    tokio::time::timeout_at(
        deadline,
        write_json(
            send,
            &Offer {
                ok: true,
                port: Some(udp.port()),
                token: Some(format!("{:016x}", udp.token())),
                reason: None,
            },
        ),
    )
    .await??;
    ensure!(
        udp.wait_for_client(FRAME_LIMIT).await?.is_some(),
        "{}: {}",
        crate::UDP_BLOCKED_CODE,
        crate::UDP_BLOCKED_TEXT
    );
    let mut loss = Loss::default();
    for rate in RATES {
        ensure!(
            tokio::time::Instant::now() + Duration::from_secs(1) < deadline,
            "connection test timed out"
        );
        let total = packets(rate);
        udp.send_burst(rate, total, move |index| packet_offset(index, rate))
            .await?;
        tokio::time::timeout_at(deadline, write_json(send, &Event::Step { rate_mbps: rate }))
            .await??;
        let feedback_deadline = deadline.min(tokio::time::Instant::now() + FRAME_LIMIT);
        let feedback: Feedback =
            tokio::time::timeout_at(feedback_deadline, read_json(recv)).await??;
        ensure!(feedback.received <= total, "invalid test feedback");
        if loss.stop(total, feedback.received) {
            break;
        }
    }
    tokio::time::timeout_at(deadline, write_json(send, &Event::Done)).await??;
    send.finish()?;
    Ok(())
}

/// The test on `connection`. `credential` is sent only when not null: a group member is known
/// by its certificate and sends none.
pub async fn run(connection: &quinn::Connection, credential: &Value) -> Result<Report> {
    tokio::time::timeout(LIMIT, async {
        let (mut send, mut recv) = connection.open_bi().await?;
        let mut request = json!({"version": 1, "action": {"type": "connection_test"}});
        if !credential.is_null() {
            request["credential"] = credential.clone();
        }
        write_json(&mut send, &request).await?;
        let offer: Offer = read_json(&mut recv).await?;
        if !offer.ok {
            return Err(offer
                .reason
                .unwrap_or(Refusal::ConnectionTestUnavailable)
                .into());
        }
        let token = u64::from_str_radix(offer.token.as_deref().context("missing test token")?, 16)?;
        let mut host: SocketAddr = connection.remote_address();
        host.set_port(
            offer
                .port
                .filter(|&port| port > 0)
                .context("missing test port")?,
        );
        let udp = UdpMediaClient::connect(host, token).await?;
        let mut steps = Vec::new();
        for rate in RATES {
            let mut arrivals = Arrivals::new(rate);
            let mut payload = [0; PAYLOAD_BYTES];
            // Keep a single control read pinned while UDP arrives. Cancelling a
            // partially read QUIC frame would lose framing.
            let event = read_json::<Event>(&mut recv);
            tokio::pin!(event);
            let event = loop {
                tokio::select! {
                    biased;
                    result = &mut event => break result?,
                    result = udp.recv(&mut payload) => {
                        if result? == Some(PAYLOAD_BYTES) { arrivals.record(&payload); }
                    }
                }
            };
            match event {
                Event::Done => break,
                Event::Step { rate_mbps } => ensure!(rate == rate_mbps, "unexpected test step"),
            }
            // QUIC can overtake the final UDP packets.
            let until = tokio::time::Instant::now() + ARRIVAL_GRACE;
            while let Ok(result) = tokio::time::timeout_at(until, udp.recv(&mut payload)).await {
                if result? == Some(PAYLOAD_BYTES) {
                    arrivals.record(&payload);
                }
                if tokio::time::Instant::now() >= until {
                    break;
                }
            }
            let step = arrivals.finish();
            write_json(
                &mut send,
                &Feedback {
                    received: step.received,
                },
            )
            .await?;
            steps.push(step);
        }
        if steps.len() == RATES.len() {
            ensure!(
                matches!(read_json::<Event>(&mut recv).await?, Event::Done),
                "unexpected test step"
            );
        }
        send.finish()?;
        ensure!(!steps.is_empty(), "connection test returned no results");
        let clean = steps.iter().rev().find(|step| step.loss_percent < 0.5);
        let highest_clean_mbps = clean.map_or(0, |step| step.rate_mbps);
        let jitter_ms = clean
            .or_else(|| steps.last())
            .map_or(0.0, |step| step.jitter_ms);
        Ok(Report {
            steps,
            highest_clean_mbps,
            jitter_ms,
            suggestion: suggestion(highest_clean_mbps),
        })
    })
    .await
    .context("connection-test-timeout")?
}

struct Arrivals {
    rate: u32,
    seen: Vec<bool>,
    received: u32,
    last: Option<(Instant, u64)>,
    spread: f64,
    samples: u32,
}

impl Arrivals {
    fn new(rate: u32) -> Self {
        Self {
            rate,
            seen: vec![false; packets(rate) as usize],
            received: 0,
            last: None,
            spread: 0.0,
            samples: 0,
        }
    }

    fn record(&mut self, payload: &[u8; PAYLOAD_BYTES]) {
        let rate = u32::from_be_bytes(payload[..4].try_into().unwrap());
        let index = u32::from_be_bytes(payload[4..8].try_into().unwrap()) as usize;
        if rate != self.rate || index >= self.seen.len() || self.seen[index] {
            return;
        }
        self.seen[index] = true;
        self.received += 1;
        let timestamp = u64::from_be_bytes(payload[8..16].try_into().unwrap());
        let now = Instant::now();
        if let Some((previous, sent)) = self.last {
            // Differences use each machine's own monotonic clock and require no clock sync.
            let arrival_ms = now.duration_since(previous).as_secs_f64() * 1000.0;
            let send_ms = (i128::from(timestamp) - i128::from(sent)) as f64 / 1_000_000.0;
            self.spread += (arrival_ms - send_ms).abs();
            self.samples += 1;
        }
        self.last = Some((now, timestamp));
    }

    fn finish(self) -> Step {
        let sent = self.seen.len() as u32;
        Step {
            rate_mbps: self.rate,
            sent,
            received: self.received,
            loss_percent: 100.0 * f64::from(sent - self.received) / f64::from(sent),
            jitter_ms: self.spread / f64::from(self.samples.max(1)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggestions_use_headroom_and_resolution_caps() {
        for (clean, resolution, bitrate, codec) in [
            (0, "1280x720", 0, "h264"),
            (10, "1280x720", 7, "h264"),
            (20, "1280x720", 14, "h264"),
            (40, "2560x1440", 28, "h264"),
            (60, "3840x2160", 42, "hevc"),
            (100, "3840x2160", 60, "hevc"),
            (22, "1920x1080", 15, "h264"),
        ] {
            let settings = suggestion(clean).settings;
            assert_eq!(settings["display.resolution"], resolution);
            assert_eq!(settings["display.fps"], 60);
            assert_eq!(settings["streaming.bitrate"], bitrate);
            assert_eq!(settings["streaming.video_codec"], codec);
        }
    }

    #[tokio::test]
    async fn udp_bursts_and_feedback_finish_after_two_lossy_steps() -> Result<()> {
        let identity = crate::ServerIdentity::generate()?;
        let bind: SocketAddr = "127.0.0.1:0".parse()?;
        let server = crate::bind_server(bind, &identity)?;
        let address = server.local_addr()?;
        let server_task = tokio::spawn(async move {
            let connection = server.accept().await.context("missing connection")?.await?;
            let (mut send, mut recv) = connection.accept_bi().await?;
            let _: Value = read_json(&mut recv).await?;
            serve(
                SocketAddr::new(address.ip(), 0),
                connection.remote_address().ip(),
                &mut send,
                &mut recv,
            )
            .await?;
            let _ = send.stopped().await;
            Ok::<_, anyhow::Error>(())
        });
        let (_endpoint, peer) = crate::connect(address, identity.certificate_der()).await?;
        let (mut send, mut recv) = peer.open_bi().await?;
        write_json(&mut send, &json!({"type":"connection_test"})).await?;
        let offer: Offer = read_json(&mut recv).await?;
        let token = u64::from_str_radix(offer.token.as_deref().unwrap(), 16)?;
        let udp =
            UdpMediaClient::connect(SocketAddr::new(address.ip(), offer.port.unwrap()), token)
                .await?;
        let mut packet = [0; PAYLOAD_BYTES];
        for rate in [10_u32, 20] {
            let start = Instant::now();
            let mut arrived = Arrivals::new(rate);
            let event = read_json::<Event>(&mut recv);
            tokio::pin!(event);
            loop {
                tokio::select! {
                    event = &mut event => {
                        assert!(matches!(event?, Event::Step { rate_mbps } if rate_mbps == rate));
                        break;
                    }
                    result = udp.recv(&mut packet) => {
                        if result? == Some(PAYLOAD_BYTES) {
                            arrived.record(&packet);
                        }
                    }
                }
            }
            assert!(start.elapsed() >= Duration::from_millis(900));
            assert!(arrived.received > 0);
            // Model a receiver that lost a tenth of the offered burst.
            write_json(
                &mut send,
                &Feedback {
                    received: packets(rate) * 9 / 10,
                },
            )
            .await?;
        }
        assert!(matches!(read_json::<Event>(&mut recv).await?, Event::Done));
        send.finish()?;
        peer.close(0u32.into(), b"fixture complete");
        server_task.await??;
        Ok(())
    }

    #[test]
    fn pacing_and_loss_thresholds() {
        assert_eq!(packet_offset(1, 100), Duration::from_micros(96));
        assert_eq!(packet_offset(1000, 10), Duration::from_millis(960));
        let mut loss = Loss::default();
        assert!(!loss.stop(100, 94));
        assert!(!loss.stop(100, 95));
        assert!(loss.stop(100, 94));
    }
}
