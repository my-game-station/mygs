//! Isolated first-PCM/cadence measurement. Never routes to system/physical sinks.
use anyhow::{Context, Result, ensure};
use mss_media::*;
use std::{process::Stdio, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    time::Instant,
};
fn percentile(values: &[f64], p: f64) -> f64 {
    let mut v = values.to_vec();
    v.sort_by(f64::total_cmp);
    v[((v.len() - 1) as f64 * p).round() as usize]
}
#[tokio::main]
async fn main() -> Result<()> {
    let sink = PrivateAudioSink::create(&format!("mygs_latency_{}", std::process::id()))?;
    let mut command = tokio::process::Command::new("pw-cat");
    command.args([
        "--playback",
        "--raw",
        "--format",
        "s16",
        "--rate",
        "48000",
        "--channels",
        "2",
        "--latency",
        "5ms",
        "--target",
        sink.name(),
        "-",
    ]);
    for (k, v) in sink.game_environment() {
        command.env(k, v);
    }
    let mut playback = command
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let mut input = playback.stdin.take().context("tone input")?;
    let tone = tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_millis(5));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut sample = 0u64;
        loop {
            tick.tick().await;
            let mut pcm = Vec::with_capacity(960);
            for _ in 0..240 {
                let n = ((sample as f64 * 440.0 * std::f64::consts::TAU / 48000.0).sin() * 10000.0)
                    as i16;
                pcm.extend(n.to_le_bytes());
                pcm.extend(n.to_le_bytes());
                sample += 1;
            }
            if input.write_all(&pcm).await.is_err() {
                break;
            }
        }
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    let variants = [
        ("baseline", false, false, false, false),
        ("fragment", true, false, false, false),
        ("flush", false, true, false, false),
        ("fragment_flush", true, true, false, false),
        ("fragment_flush_direct", true, true, true, false),
        ("fragment_flush_nobuffer", true, true, false, true),
    ];
    let mut reports = Vec::new();
    for (name, fragment, flush, direct, nobuffer) in variants {
        for repeat in 0..3 {
            let mut args = vec![
                "-hide_banner".into(),
                "-loglevel".into(),
                "error".into(),
                "-nostdin".into(),
            ];
            if nobuffer {
                args.extend(["-fflags".into(), "nobuffer".into()]);
            }
            args.extend([
                "-f".into(),
                "pulse".into(),
                "-server".into(),
                sink.server().into(),
            ]);
            if fragment {
                args.extend(["-fragment_size".into(), "960".into()]);
            }
            args.extend([
                "-i".into(),
                format!("{}.monitor", sink.name()),
                "-ac".into(),
                "2".into(),
                "-ar".into(),
                "48000".into(),
                "-c:a".into(),
                "pcm_s16le".into(),
            ]);
            if flush {
                args.extend(["-flush_packets".into(), "1".into()]);
            }
            if direct {
                args.extend(["-avioflags".into(), "direct".into()]);
            }
            args.extend(["-f".into(), "s16le".into(), "pipe:1".into()]);
            let begin = Instant::now();
            let mut child = CommandPlan {
                pipewire: None,
                program: "ffmpeg".into(),
                args,
            }
            .spawn()?;
            let mut stdout = child.take_stdout().context("capture output")?;
            let mut times = Vec::new();
            let mut first_nonzero = None;
            let mut frame = [0u8; 960];
            let outcome = tokio::time::timeout(Duration::from_secs(4), async {
                for _ in 0..200 {
                    stdout.read_exact(&mut frame).await?;
                    let at = begin.elapsed().as_secs_f64() * 1000.0;
                    if frame.iter().any(|b| *b != 0) && first_nonzero.is_none() {
                        first_nonzero = Some(at);
                    }
                    times.push(at);
                }
                Ok::<_, anyhow::Error>(())
            })
            .await;
            child.shutdown().await?;
            outcome.context("capture measurement timeout")??;
            ensure!(first_nonzero.is_some(), "capture produced no private tone");
            let gaps = times.windows(2).map(|w| w[1] - w[0]).collect::<Vec<_>>();
            let burst = gaps.iter().filter(|v| **v < 0.25).count();
            let report = serde_json::json!({"variant":name,"repeat":repeat,"first_pcm_ms":times[0],"first_nonzero_ms":first_nonzero,"last_pcm_ms":times.last(),"gap_p50_ms":percentile(&gaps,0.5),"gap_p95_ms":percentile(&gaps,0.95),"gap_max_ms":gaps.iter().copied().fold(0.0,f64::max),"gaps_under_0_25ms":burst});
            eprintln!("{report}");
            reports.push(report);
        }
    }
    tone.abort();
    let _ = tone.await;
    playback.start_kill()?;
    playback.wait().await?;
    println!("{}", serde_json::to_string_pretty(&reports)?);
    Ok(())
}
