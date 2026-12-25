#!/usr/bin/env python3
"""CPU-only end-to-end diagnostic fixtures (libx264 + avdec_h264, synthetic NV12)."""
import json
import hashlib
import os
from pathlib import Path
import subprocess
import shutil
import tempfile
import unittest
import video_diagnostics as analysis

WORKSPACE = Path(__file__).resolve().parents[1]


class DiagnosticCompleteness(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="mygs-trace-completeness-")
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.host, self.client = self.root / "host", self.root / "client"
        payload = b"independently synthetic AU evidence"
        for root, stage in ((self.host, "encoded"), (self.client, "reassembled")):
            root.mkdir(mode=0o700)
            trace = root / "trace-1-0"
            trace.mkdir(mode=0o700)
            blob = trace / "00000000.bin"
            blob.write_bytes(payload)
            blob.chmod(0o600)
            rows = [
                {"schema": 1, "stage": stage, "epoch": 7, "frame_id": 0, "pts_ns": 123, "payload": blob.name, "bytes": len(payload), "sha256": hashlib.sha256(payload).hexdigest()},
                {"schema": 1, "stage": "recorder_summary", "accepted": 1, "rejected": 0, "queue_rejected": 0, "budget_rejected": 0, "failed": False, "window_completed": True},
            ]
            events = trace / "events.jsonl"
            events.write_text("".join(json.dumps(row) + "\n" for row in rows))
            events.chmod(0o600)

    def test_empty_discovered_captureworker_trace_requires_its_own_summary(self):
        trace = self.host / "trace-2-0"
        trace.mkdir(mode=0o700)
        (trace / "events.jsonl").touch(mode=0o600)
        report = analysis.analyze(self.host, self.client, self.root / "analysis")
        self.assertEqual(len(report["encoded_comparison"]), 1)
        self.assertTrue(report["encoded_comparison"][0]["equal"])
        self.assertTrue(report["evidence_incomplete"])
        self.assertEqual(report["missing_recorder_summaries"], [{"side": "host", "trace": "trace-2-0"}])

    def test_summary_must_be_the_terminal_record(self):
        with (self.host / "trace-1-0/events.jsonl").open("a") as stream:
            stream.write(json.dumps({"schema": 1, "stage": "unexpected_after_summary"}) + "\n")
        report = analysis.analyze(self.host, self.client, self.root / "analysis")
        self.assertTrue(report["evidence_incomplete"])
        self.assertEqual(report["missing_recorder_summaries"], [{"side": "host", "trace": "trace-1-0"}])

    def test_absent_pixel_inputs_are_explicitly_unavailable(self):
        report = analysis.analyze(self.host, self.client, self.root / "analysis")
        self.assertFalse(report["evidence_incomplete"], "clean byte evidence remains complete")
        status = report["pixels"]["comparison_status"]
        self.assertEqual(status["compression_luma"]["status"], "unavailable")
        self.assertEqual(status["compression_luma"]["reason"], "no_valid_raw_samples")

    def test_latency_stages_are_separate_local_scheduling_intervals(self):
        path = self.client / "trace-1-0/events.jsonl"
        rows = [json.loads(line) for line in path.read_text().splitlines()]
        summary = rows.pop()
        for stage, milliseconds in [("player_input_accepted",10),("decoded",113),("presented",146)]:
            rows.append({"schema":1,"stage":stage,"pts_ns":123,"local_elapsed_ns":milliseconds*1000000})
        rows.append(summary)
        path.write_text("".join(json.dumps(row)+"\n" for row in rows))
        report = analysis.analyze(self.host,self.client,self.root/"analysis")
        timing = report["timing"]
        self.assertEqual(timing["player_input_to_decoded_ms"]["median"],103)
        self.assertEqual(timing["decoded_to_presented_ms"]["median"],33)
        self.assertIn("not physical end-to-end",timing["note"])


class DiagnosticLoop(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.temp = tempfile.TemporaryDirectory(prefix="mygs-synthetic-video-")
        cls.root = Path(cls.temp.name)
        subprocess.run(["cargo", "build", "-p", "mss-player", "--bin", "mygs-video-decode"], cwd=WORKSPACE, check=True, capture_output=True)
        built = subprocess.run(["cargo", "test", "-p", "mygs-host", "--bin", "myclient", "--no-run", "--message-format=json"], cwd=WORKSPACE, check=True, capture_output=True, text=True)
        cls.fixture = next(json.loads(line)["executable"] for line in built.stdout.splitlines() if line.startswith("{") and json.loads(line).get("executable"))
        cls.reports = {}
        for mode in ("identical", "loss", "compression", "fec"):
            root = cls.root / mode
            root.mkdir(mode=0o700)
            env = os.environ | {"MYGS_VIDEO_DIAGNOSTICS": str(root), "MYGS_VIDEO_FIXTURE": mode}
            result = subprocess.run([cls.fixture, "--exact", "client_io::video_diagnostic_tests::diagnostic_fixture_child", "--nocapture"], cwd=WORKSPACE, env=env, capture_output=True, timeout=30)
            if result.returncode:
                raise AssertionError(result.stderr.decode() + result.stdout.decode())
            cls.reports[mode] = analysis.analyze(root, root, cls.root / (mode + "-analysis"), WORKSPACE / "target/debug/mygs-video-decode")

    @classmethod
    def tearDownClass(cls):
        cls.temp.cleanup()

    def test_identical_aus_preserve_exact_source_pts_and_decoded_pixels(self):
        report = self.reports["identical"]
        self.assertFalse(report["evidence_incomplete"])
        self.assertEqual(len(report["encoded_comparison"]), 60)
        self.assertTrue(all(row["equal"] for row in report["encoded_comparison"]))
        self.assertEqual(report["missing_or_uncomparable_encoded"], [])
        self.assertEqual(report["pixels"]["reference_errors"], [])
        self.assertEqual(report["pixels"]["unmatched_samples"], [])
        self.assertEqual(len(report["pixels"]["compression_luma"]), 4)
        self.assertEqual(report["pixels"]["comparison_status"]["compression_luma"]["status"], "compared")
        self.assertTrue(all(row["exact_luma"] for row in report["pixels"]["received_decode"]))

    def test_missing_shard_is_assembly_expiry_and_decoder_discontinuity(self):
        report = self.reports["loss"]
        self.assertEqual(len(report["encoded_comparison"]), 89)
        missing = report["missing_or_uncomparable_encoded"]
        self.assertEqual(len(missing), 1)
        self.assertEqual(missing[0]["frame_id"], 30)
        self.assertIn("access_unit:expiry", missing[0]["observations"])
        self.assertEqual(report["stage_counts"]["client"]["decoder_discontinuity:ordered_gap"], 1)
        self.assertEqual(report["stage_counts"]["client"]["recovery_gated:waiting_valid_idr"], 29)
        decoded = report["pixels"]["received_decode"]
        self.assertEqual(len(decoded), 60)
        self.assertTrue(all(row["exact_luma"] for row in decoded))
        self.assertEqual([row["frame_id"] for row in decoded], list(range(30)) + list(range(60,90)))
        transformed = report["decoder_input_transformations"]
        self.assertEqual(len(transformed), 1)
        self.assertEqual(transformed[0]["frame_id"], 60)
        self.assertNotEqual(transformed[0]["reassembled_sha256"], transformed[0]["decoder_input_sha256"])

    def test_known_compression_degradation_is_measured_without_transport_mismatch(self):
        good = self.reports["identical"]["pixels"]["compression_luma"]
        bad_report = self.reports["compression"]
        bad = bad_report["pixels"]["compression_luma"]
        self.assertEqual(len(good), len(bad))
        self.assertTrue(all(r["equal"] for r in bad_report["encoded_comparison"]))
        self.assertLess(sum(r["psnr_db"] for r in bad) / len(bad), sum(r["psnr_db"] for r in good) / len(good) - 6)

    def test_fec_recovers_known_shard_loss_with_exact_output(self):
        report = self.reports["fec"]
        self.assertEqual(len(report["encoded_comparison"]), 60)
        self.assertTrue(all(r["equal"] for r in report["encoded_comparison"]))
        self.assertEqual(report["stage_counts"]["client"]["fec_recovered"], 1)
        self.assertTrue(all(r["exact_luma"] for r in report["pixels"]["received_decode"]))

    def shortened_receiver(self, name, drop, **summary_fields):
        root = self.root / name
        root.mkdir(mode=0o700)
        source = next(path for path in (self.root / "identical").glob("trace-*/events.jsonl") if '"reassembled"' in path.read_text())
        destination = root / source.parent.name
        destination.mkdir(mode=0o700)
        rows = [json.loads(line) for line in source.read_text().splitlines()]
        kept = [row for row in rows if not drop(row)]
        for row in kept:
            if row["stage"] == "recorder_summary":
                row.update(summary_fields)
                row["accepted"] = len(kept) - 1
            if "payload" in row:
                shutil.copyfile(source.parent / row["payload"], destination / row["payload"])
                (destination / row["payload"]).chmod(0o600)
        path = destination / "events.jsonl"
        path.write_text("".join(json.dumps(row) + "\n" for row in kept))
        path.chmod(0o600)
        return analysis.analyze(self.root / "identical", root, self.root / (name + "-analysis"))

    def test_intended_receiver_window_end_is_boundary_not_media_loss(self):
        cutoff = 123456789 + 55 * 33333333
        report = self.shortened_receiver("boundary", lambda row: isinstance(row.get("pts_ns"), int) and row["pts_ns"] >= cutoff, window_completed=True)
        self.assertFalse(report["evidence_incomplete"])
        self.assertEqual(len(report["missing_or_uncomparable_encoded"]), 5)
        self.assertTrue(all(row["classification"] == "outside_observed_receiver_window" for row in report["missing_or_uncomparable_encoded"]))

    def test_missing_trace_record_with_writer_rejection_is_incomplete_evidence(self):
        report = self.shortened_receiver("overflow", lambda row: row["stage"] == "reassembled" and row.get("frame_id") == 30, queue_rejected=1, rejected=1)
        self.assertTrue(report["evidence_incomplete"])
        missing = report["missing_or_uncomparable_encoded"]
        self.assertEqual(len(missing), 1)
        self.assertEqual(missing[0]["classification"], "recording_incomplete")

    def test_fixture_reports_do_not_export_private_paths(self):
        for report in self.reports.values():
            self.assertNotIn(str(self.root), json.dumps(report))


if __name__ == "__main__":
    unittest.main()
