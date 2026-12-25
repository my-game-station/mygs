#!/usr/bin/env python3
"""Verify native UI cues through the real PulseAudio sink monitor, without games.

Requires cargo, libpulse-simple development files, pactl and parec. Records only
this probe's sink input, keeps PCM in memory, prints levels and exits in seconds.
"""
import array
import json
import math
from pathlib import Path
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parents[1]


def main():
    build = subprocess.run(
        ["cargo", "test", "--manifest-path", str(ROOT / "bridge/Cargo.toml"),
         "--lib", "--no-run", "--message-format=json"],
        capture_output=True, text=True, check=True, timeout=180,
    )
    binaries = [v["executable"] for line in build.stdout.splitlines()
                if (v := json.loads(line)).get("reason") == "compiler-artifact"
                and v.get("executable") and v["target"]["name"] == "mygs_bridge"]
    assert binaries, "No native desktop test executable"
    probe = subprocess.Popen(
        [binaries[-1], "sound::tests::native_output_probe", "--ignored", "--exact", "--nocapture"],
        stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
    )
    recording = None
    try:
        deadline = time.monotonic() + 3
        stream = None
        while time.monotonic() < deadline and probe.poll() is None:
            streams = json.loads(subprocess.check_output(["pactl", "-f", "json", "list", "sink-inputs"]))
            stream = next((s for s in streams if s.get("properties", {}).get("application.process.id") == str(probe.pid)), None)
            if stream:
                break
            time.sleep(0.02)
        assert stream, "Native UI worker did not create a PulseAudio stream"
        sinks = json.loads(subprocess.check_output(["pactl", "-f", "json", "list", "sinks"]))
        sink = next(s for s in sinks if s["index"] == stream["sink"])
        recording = subprocess.Popen(
            ["parec", "--device=" + sink.get("monitor_source_name", sink["monitor_source"]),
             "--monitor-stream=" + str(stream["index"]), "--format=float32le", "--rate=44100", "--channels=1", "--latency-msec=10", "--process-time-msec=10"],
            stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        )
        try:
            recording.communicate(timeout=1.6)
            raise AssertionError("PulseAudio monitor stopped before the probe completed")
        except subprocess.TimeoutExpired:
            recording.terminate()
            pcm, errors = recording.communicate(timeout=3)
        output = probe.communicate(timeout=3)[0].decode()
        assert probe.returncode == 0, output
        samples = array.array("f")
        samples.frombytes(pcm[:len(pcm) // 4 * 4])
        if sys.byteorder != "little":
            samples.byteswap()
        assert samples, errors.decode()
        peak = max(abs(x) for x in samples)
        rms = math.sqrt(sum(x * x for x in samples) / len(samples))
        assert all(math.isfinite(x) for x in samples), "Nonfinite native PCM"
        assert 0.05 < peak <= 0.9, f"Unexpected native cue peak: {peak}"
        active = [x for x in samples if abs(x) > 0.0001]
        active_rms = math.sqrt(sum(x * x for x in active) / len(active)) if active else 0
        assert len(active) >= 100 and active_rms > 0.003, (
            f"Insufficient native cue signal: active={len(active)}, active RMS={active_rms}, peak={peak}"
        )
        blocks = [max(abs(x) for x in samples[i:i + 441]) > 0.002
                  for i in range(0, len(samples), 441)]
        bursts = sum(active and not any(blocks[max(0, i - 3):i])
                     for i, active in enumerate(blocks))
        assert bursts >= 3, f"Later cues stalled: only {bursts} distinct bursts"
        print(f"PASS: native UI worker, isolated sink-input monitor, {len(samples)} samples, "
              f"peak={peak:.5f}, RMS={rms:.5f}, active={len(active)}, active RMS={active_rms:.5f}, bursts={bursts}")
        print("This verifies signal delivery to the audio server, not subjective headset audibility.")
    finally:
        for process in (recording, probe):
            if process and process.poll() is None:
                process.terminate()
                process.communicate(timeout=3)


if __name__ == "__main__":
    main()
