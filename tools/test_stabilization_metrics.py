"""Hermetic checks: synthetic logs and fake proc files only."""
import json
from datetime import datetime, timedelta, timezone
import math
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

import stabilization_metrics as metrics


SCRIPT = Path(__file__).with_name("stabilization_metrics.py")


class TimelineTests(unittest.TestCase):
    def test_rejects_unsafe_or_malformed_fields_without_echoing(self):
        base = "launch=42-1 game=steam-123 stage=spawn elapsed_ms=120 duration_ms=20"
        for line in (
            base.replace("steam-123", "private/account"),
            base.replace("steam-123", "a" * 17),
            base.replace("42-1", "b" * 17),
            base.replace("spawn", "account@private"),
            base.replace("elapsed_ms=120", "elapsed_ms=-1"),
            base.replace("elapsed_ms=120", "elapsed_ms=nan"),
            base.replace("duration_ms=20", "duration_ms=20secret"),
            "error: " + base,
        ):
            with self.subTest(line=line):
                self.assertIsNone(metrics.parse_timeline(line))

    def test_cli_emits_only_public_timing_fields(self):
        with tempfile.TemporaryDirectory() as directory:
            log = Path(directory) / "fixture.log"
            log.write_text(
                "2026-11-11T00:00:00.000Z myhost[42] launch "
                "launch=42-1 game=steam-123 stage=prepare.core_start "
                "elapsed_ms=120 duration_ms=20 route=private account=secret "
                "error=PRIVATE_DO_NOT_EXPORT\n"
                "2026-11-11T00:00:00.000Z myhost[42] other "
                "launch=42-1 game=steam-123 stage=end elapsed_ms=130 duration_ms=10\n"
            )
            result = subprocess.run(
                [sys.executable, str(SCRIPT), "timeline", "--log", str(log)],
                capture_output=True, text=True, check=False,
            )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual([json.loads(line) for line in result.stdout.splitlines()], [{
            "launch": "42-1", "game": "steam-123", "stage": "prepare.core_start",
            "elapsed_ms": 120, "duration_ms": 20,
        }])
        self.assertEqual(result.stderr, "")

    def test_unreadable_log_error_does_not_echo_path(self):
        with tempfile.TemporaryDirectory() as directory:
            result = subprocess.run(
                [sys.executable, str(SCRIPT), "timeline", "--log",
                 str(Path(directory) / "PRIVATE_ACCOUNT_PATH")],
                capture_output=True, text=True, check=False,
            )
        self.assertEqual(result.returncode, 2)
        self.assertNotIn("PRIVATE_ACCOUNT_PATH", result.stderr + result.stdout)


def stat_text(pid=42, comm="mygs (host)", ticks=30, start=100, rss=12):
    # Linux stat fields 3..24, including the nontrivial comm delimiters.
    fields = ["S"] + ["0"] * 21
    fields[11], fields[12] = str(ticks - 10), "10"
    fields[19], fields[21] = str(start), str(rss)
    return f"{pid} ({comm}) " + " ".join(fields) + "\n"


class FakeClock:
    def __init__(self):
        self.elapsed = 0

    def now(self):
        return self.elapsed

    def sleep(self, seconds):
        self.elapsed += seconds

    def utcnow(self):
        return datetime(2026, 11, 11, tzinfo=timezone.utc) + timedelta(seconds=self.elapsed)


class ResourceTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.proc = Path(self.temporary.name)
        self.pid = self.proc / "42"
        self.pid.mkdir()
        (self.pid / "stat").write_text(stat_text())
        (self.pid / "smaps_rollup").write_text("Rss: 999 kB\nPss: 31 kB\n")
        # Any attempt to read private process files would fail.
        (self.pid / "cmdline").mkdir()
        (self.pid / "environ").mkdir()
        self.clock = FakeClock()

    def samples(self, **overrides):
        options = dict(pids=[42], duration=2, interval=1, proc_root=self.proc,
                       hz=100, page_size=4096, clock=self.clock.now,
                       sleep=self.clock.sleep, utcnow=self.clock.utcnow)
        options.update(overrides)
        return metrics.sample_resources(**options)

    def test_resource_deltas_units_timestamps_and_finite_deadline(self):
        rows = self.samples(duration=1.5)
        first = next(rows)
        self.assertEqual(first, {
            "pid": 42, "utc": "2026-11-11T00:00:00Z", "elapsed_s": 0,
            "status": "ok", "comm": "mygs (host)", "starttime_ticks": 100,
            "rss_bytes": 49152, "pss_bytes": 31744, "cpu_percent": None,
        })
        (self.pid / "stat").write_text(stat_text(ticks=80))
        second = next(rows)
        self.assertEqual(second["cpu_percent"], 50)
        self.assertEqual(second["elapsed_s"], 1)
        self.assertEqual(second["utc"], "2026-11-11T00:00:01Z")
        self.assertEqual(list(rows), [])
        self.assertEqual(self.clock.elapsed, 1.5)

    def test_slow_reads_stop_before_next_file_or_pid_at_deadline(self):
        other = self.proc / "77"
        other.mkdir()
        (other / "stat").write_text(stat_text(pid=77))
        original = Path.read_text
        for delay in (0.5, 0.6):
            with self.subTest(delay=delay):
                self.clock.elapsed = 0
                reads = []

                def slow_read(path, *args, **kwargs):
                    reads.append((path.relative_to(self.proc).as_posix(), self.clock.elapsed))
                    content = original(path, *args, **kwargs)
                    self.clock.elapsed += delay
                    return content

                with patch.object(Path, "read_text", slow_read):
                    rows = list(self.samples(pids=[42, 77], duration=1))
                self.assertEqual(reads, [("42/stat", 0), ("42/smaps_rollup", delay)])
                self.assertEqual(rows, [])  # Incomplete identity confirmation is discarded.

    def test_oversleep_does_not_start_post_deadline_sample(self):
        def oversleep(seconds):
            self.clock.elapsed += seconds + 0.25

        original = Path.read_text
        reads = []

        def record_read(path, *args, **kwargs):
            reads.append(self.clock.elapsed)
            return original(path, *args, **kwargs)

        with patch.object(Path, "read_text", record_read):
            rows = list(self.samples(duration=1, sleep=oversleep))
        self.assertEqual([row["elapsed_s"] for row in rows], [0])
        self.assertEqual(reads, [0, 0, 0])

    def test_missing_pss_does_not_discard_rss_and_only_selected_pids_sampled(self):
        (self.pid / "smaps_rollup").unlink()
        other = self.proc / "77"
        other.mkdir()
        (other / "stat").write_text(stat_text(pid=77, comm="PRIVATE_OTHER_PROCESS"))
        rows = list(self.samples(duration=1))
        self.assertEqual(len(rows), 1)
        self.assertEqual({row["pid"] for row in rows}, {42})
        self.assertIsNone(rows[0]["pss_bytes"])
        self.assertEqual(rows[0]["rss_bytes"], 49152)

    def test_reused_pid_is_not_followed_or_used_for_cpu_delta(self):
        rows = self.samples()
        next(rows)
        (self.pid / "stat").write_text(stat_text(start=200, ticks=999, comm="NEW_OWNER"))
        row = next(rows)
        self.assertEqual(row["status"], "pid_reused")
        self.assertNotIn("comm", row)
        self.assertNotIn("cpu_percent", row)
        self.assertEqual(list(rows), [])

    def test_reuse_during_pss_read_does_not_mix_processes(self):
        original = Path.read_text

        def read_and_replace(path, *args, **kwargs):
            content = original(path, *args, **kwargs)
            if path == self.pid / "smaps_rollup":
                (self.pid / "stat").write_text(stat_text(start=200, comm="NEW_OWNER"))
            return content

        with patch.object(Path, "read_text", read_and_replace):
            rows = list(self.samples())
        self.assertEqual(rows, [{
            "pid": 42, "utc": "2026-11-11T00:00:00Z", "elapsed_s": 0,
            "status": "pid_reused",
        }])

    def test_explicit_cpu_hz_and_page_size_control_conversion(self):
        rows = self.samples(hz=250, page_size=8192)
        self.assertEqual(next(rows)["rss_bytes"], 98304)
        (self.pid / "stat").write_text(stat_text(ticks=80))
        self.assertEqual(next(rows)["cpu_percent"], 20)

    def test_cpu_counter_regression_has_no_negative_delta(self):
        rows = self.samples()
        next(rows)
        (self.pid / "stat").write_text(stat_text(ticks=20))
        self.assertIsNone(next(rows)["cpu_percent"])

    def test_inaccessible_process_reports_only_status(self):
        (self.pid / "stat").unlink()
        (self.pid / "stat").mkdir()
        self.assertEqual(list(self.samples()), [{
            "pid": 42, "utc": "2026-11-11T00:00:00Z", "elapsed_s": 0,
            "status": "unavailable",
        }])

    def test_cli_rejects_invalid_duration_without_sampling(self):
        result = subprocess.run(
            [sys.executable, str(SCRIPT), "resources", "--pid", "42", "--duration", "nan"],
            capture_output=True, text=True, check=False,
        )
        self.assertEqual(result.returncode, 2)
        self.assertEqual(result.stdout, "")
        self.assertIn("duration must be finite", result.stderr)

    def test_exited_pid_is_not_reattached(self):
        rows = self.samples()
        next(rows)
        (self.pid / "stat").unlink()
        self.assertEqual(next(rows)["status"], "exited")
        (self.pid / "stat").write_text(stat_text(start=200))
        self.assertEqual(list(rows), [])

    def test_invalid_stat_is_reported_without_raw_content(self):
        (self.pid / "stat").write_text("PRIVATE_MALFORMED_PROCESS_DATA")
        rows = list(self.samples())
        self.assertEqual(len(rows), 1)
        self.assertEqual(rows[0]["status"], "unavailable")
        self.assertNotIn("PRIVATE", json.dumps(rows))

    def test_invalid_bounds_rejected_before_reading_proc(self):
        for changes in (
            {"pids": []}, {"pids": [0]}, {"pids": [-1]},
            {"duration": 0}, {"duration": 601}, {"duration": math.inf},
            {"duration": math.nan}, {"interval": 0}, {"interval": -1},
            {"interval": math.inf}, {"interval": math.nan}, {"interval": 3},
            {"hz": 0}, {"page_size": 0},
        ):
            with self.subTest(changes=changes), self.assertRaises(ValueError):
                list(self.samples(proc_root=self.proc / "absent", **changes))


if __name__ == "__main__":
    unittest.main()
