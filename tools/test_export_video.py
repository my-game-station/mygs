#!/usr/bin/env python3
"""CPU-only original-AU remux regressions; no game, display or audio."""
import hashlib
import json
import os
from pathlib import Path
import re
import stat
import subprocess
import sys
import tempfile
import time
import unittest
from unittest import mock

import export_video

TOOL = Path(__file__).with_name("export_video.py")


class ExportTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        encoded = subprocess.run([
            "ffmpeg", "-v", "error", "-f", "lavfi", "-i", "testsrc2=size=64x64:rate=30",
            "-frames:v", "6", "-c:v", "libx264", "-threads", "1", "-preset", "ultrafast",
            "-tune", "zerolatency", "-g", "1", "-bf", "0", "-x264-params", "aud=1:repeat-headers=1",
            "-f", "h264", "pipe:1"], capture_output=True, check=True).stdout
        starts = [i for i in range(len(encoded) - 4) if encoded[i:i + 5] == b"\0\0\0\1\x09"]
        starts.append(len(encoded))
        cls.units = [encoded[a:b] for a, b in zip(starts, starts[1:])]
        assert len(cls.units) == 6
        cls.pts = [123456789 + delta for delta in [0, 33333333, 87000001, 120000002, 153333335, 203333339]]
        decoded = subprocess.run(["ffmpeg", "-v", "error", "-c:v", "h264", "-f", "h264", "-i", "pipe:0",
            "-fps_mode", "passthrough", "-f", "framehash", "-hash", "sha256", "pipe:1"],
            input=encoded, capture_output=True, check=True).stdout.decode()
        cls.hashes = [line.rsplit(",", 1)[-1].strip() for line in decoded.splitlines() if not line.startswith("#")]

    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="mygs-export-test-")
        self.root = Path(self.temp.name)
        self.root.chmod(0o700)
        for side in ["host", "client"]:
            (self.root / side / "trace-1-0").mkdir(parents=True, mode=0o700)
            (self.root / side).chmod(0o700)
        self.rows = {"host": [], "client": [{"schema": 1, "stage": "stream_reply", "epoch": 7,
            "video": {"codec": "h264", "container": "annex_b", "fps": 30}}]}
        for i, data in enumerate(self.units):
            key = {"epoch": 7, "frame_id": i, "pts_ns": self.pts[i]}
            self.add("host", "encoded", key, data)
            if i != 3:
                self.add("host", "sent", key)
            if i in [0, 2, 4, 5]:
                if i == 4:
                    # Model cached-header restoration: wire lacks SPS/PPS;
                    # restored bytes keep AUD first and canonical4-byte prefixes.
                    nals = re.split(b"\x00\x00(?:\x00)?\x01", data)[1:]
                    wire = b"".join(b"\0\0\0\1" + nal for nal in nals if nal[0] & 31 not in (7, 8))
                    restored = b"".join(b"\0\0\0\1" + nal for nal in nals)
                    self.add("client", "reassembled", key, wire)
                    self.add("client", "decoder_input", key, restored, restored_parameters=True)
                else:
                    self.add("client", "reassembled", key, data)
                    self.add("client", "decoder_input", key)
        self.save()

    def tearDown(self):
        self.temp.cleanup()

    def add(self, side, stage, key, data=None, **fields):
        row = {"schema": 1, "stage": stage, **key, **fields}
        if data is not None:
            name = f"{len(self.rows[side]):08d}.bin"
            path = self.root / side / "trace-1-0" / name
            path.write_bytes(data)
            path.chmod(0o600)
            row.update(payload=name, bytes=len(data), sha256=hashlib.sha256(data).hexdigest())
        self.rows[side].append(row)

    def save(self):
        for side, rows in self.rows.items():
            path = self.root / side / "trace-1-0" / "events.jsonl"
            path.write_text("".join(json.dumps(row) + "\n" for row in rows + [
                {"schema": 1, "stage": "recorder_summary", "failed": False, "queue_rejected": 0, "budget_rejected": 0}]))
            path.chmod(0o600)

    def run_export(self, name="output", timeout=30, extra_args=(), **kwargs):
        args = [sys.executable, str(TOOL), "--host", str(self.root / "host"),
                "--client", str(self.root / "client"), "--output", str(self.root / name)]
        return subprocess.run(args + list(extra_args), capture_output=True, text=True, timeout=timeout, **kwargs)

    def test_three_views_preserve_irregular_pts_gaps_and_transformed_provenance(self):
        result = self.run_export()
        self.assertEqual(result.returncode, 0, result.stderr)
        output = self.root / "output"
        manifest = json.loads((output / "manifest.json").read_text())
        self.assertEqual(manifest["status"], "complete")
        for name, ids in [("sent", [0, 1, 2, 4, 5]), ("reassembled", [0, 2, 4, 5]), ("decoder-input", [0, 2, 4, 5])]:
            sidecar = json.loads((output / f"7-{name}.json").read_text())
            self.assertEqual(sidecar["status"], "available")
            self.assertEqual([r["frame_id"] for r in sidecar["access_units"]], ids)
            self.assertEqual([r["source_pts_ns"] for r in sidecar["access_units"]], [self.pts[i] for i in ids])
            self.assertTrue(sidecar["gaps"])
            self.assertEqual(sidecar["terminal_duration_provenance"], "derived_from_negotiated_fps_not_recorded")
            probe = json.loads(subprocess.run(["ffprobe", "-v", "error", "-select_streams", "v:0",
                "-show_entries", "stream=time_base:packet=pts", "-of", "json", str(output / f"7-{name}.mp4")],
                capture_output=True, check=True).stdout)
            self.assertEqual(probe["streams"][0]["time_base"], "1/1000000000")
            self.assertEqual([p["pts"] for p in probe["packets"]], [self.pts[i] - self.pts[0] for i in ids])
            decoded = subprocess.run(["ffmpeg", "-v", "error", "-c:v", "h264", "-i", str(output / f"7-{name}.mp4"),
                "-fps_mode", "passthrough", "-f", "framehash", "-hash", "sha256", "pipe:1"],
                capture_output=True, check=True).stdout.decode()
            self.assertEqual([line.rsplit(",", 1)[-1].strip() for line in decoded.splitlines() if not line.startswith("#")],
                             [self.hashes[i] for i in ids])
        sent = json.loads((output / "7-sent.json").read_text())
        actual = json.loads((output / "7-decoder-input.json").read_text())
        self.assertNotEqual(next(r["sha256"] for r in sent["access_units"] if r["frame_id"] == 4),
                            next(r["sha256"] for r in actual["access_units"] if r["frame_id"] == 4))
        self.assertEqual(actual["access_units"][2]["payload_provenance"], "archived_decoder_input")
        for path in output.iterdir():
            self.assertEqual(path.stat().st_mode & 0o777, 0o600)
        self.assertNotIn(str(self.root), (output / "manifest.json").read_text())

    def test_missing_restored_payload_is_unavailable_without_wire_fallback(self):
        row = next(r for r in self.rows["client"] if r["stage"] == "decoder_input" and r.get("restored_parameters"))
        row.pop("payload")
        self.save()
        result = self.run_export()
        self.assertEqual(result.returncode, 0, result.stderr)
        report = json.loads((self.root / "output" / "7-decoder-input.json").read_text())
        self.assertEqual(report["status"], "unavailable")
        self.assertIn("actual_decoder_payload_unavailable", report["unavailable_reasons"])
        self.assertFalse((self.root / "output" / "7-decoder-input.mp4").exists())

    def test_out_of_order_reassembly_is_not_silently_sorted(self):
        rows = self.rows["client"]
        positions = [i for i, r in enumerate(rows) if r["stage"] == "reassembled"]
        rows[positions[1]], rows[positions[2]] = rows[positions[2]], rows[positions[1]]
        self.save()
        result = self.run_export()
        self.assertEqual(result.returncode, 0, result.stderr)
        report = json.loads((self.root / "output" / "7-reassembled.json").read_text())
        self.assertIn("nonmonotonic_recorded_order", report["unavailable_reasons"])
        self.assertEqual([r["frame_id"] for r in report["access_units"]], [0, 4, 2, 5])

    def test_existing_output_and_symlinked_roots_are_rejected(self):
        (self.root / "output").mkdir(mode=0o700)
        marker = self.root / "output" / "keep"
        marker.write_text("unchanged")
        self.assertNotEqual(self.run_export().returncode, 0)
        self.assertEqual(marker.read_text(), "unchanged")
        real = self.root / "actual-host"
        (self.root / "host").rename(real)
        (self.root / "host").symlink_to(real, target_is_directory=True)
        self.assertNotEqual(self.run_export("new").returncode, 0)

    def test_initial_gap_and_unsigned_epoch_survive_container_normalization(self):
        epoch = 2**63 + 7
        for rows in self.rows.values():
            for row in rows:
                row["epoch"] = epoch
        self.rows["client"] = [row for row in self.rows["client"] if row.get("frame_id") != 0]
        self.save()
        result = self.run_export()
        self.assertEqual(result.returncode, 0, result.stderr)
        sidecar = json.loads((self.root / "output" / f"{epoch}-reassembled.json").read_text())
        self.assertEqual(sidecar["status"], "available", sidecar["unavailable_reasons"])
        self.assertEqual(sidecar["initial_shared_offset_ns"], 87000001)
        self.assertEqual(sidecar["source_origin_pts_ns"], self.pts[2])
        self.assertEqual(sidecar["shared_source_origin_pts_ns"], self.pts[0])
        self.assertEqual([row["source_pts_ns"] for row in sidecar["access_units"]], [self.pts[i] for i in [2, 4, 5]])
        probe = json.loads(subprocess.run(["ffprobe", "-v", "error", "-show_entries", "packet=pts", "-of", "json",
            str(self.root / "output" / f"{epoch}-reassembled.mp4")], capture_output=True, check=True).stdout)
        self.assertEqual([p["pts"] for p in probe["packets"]], [self.pts[i] - self.pts[2] for i in [2, 4, 5]])

    def test_parser_child_deadline_cleans_temporary_requests_and_reports_unavailable(self):
        # Substitute a real stuck child at the external remux boundary. The
        # parent's actual subprocess timeout must terminate it; no mocked timer.
        sleeper = self.root / "stuck-worker"
        sleeper.write_text("#!/bin/sh\nexec sleep 60\n")
        sleeper.chmod(0o700)
        start = time.monotonic()
        with mock.patch.object(export_video.sys, "executable", str(sleeper)):
            report = export_video.export(self.root / "host", self.root / "client", self.root / "output", 32, 1)
        self.assertLess(time.monotonic() - start, 4)
        self.assertEqual(report["status"], "unavailable")
        self.assertFalse(list((self.root / "output").glob("*.request.json")))
        self.assertFalse(list((self.root / "output").glob("*.mp4")))
        self.assertTrue(all("remux_or_verification_unavailable" in view["unavailable_reasons"] for view in report["views"]))

    def test_b_slice_support_is_refused_without_inventing_decode_order(self):
        # first_mb=0/slice_type=B in the bounded slice prefix.
        with self.assertRaisesRegex(ValueError, "unsupported_reordered"):
            export_video.validate_picture(b"\0\0\0\1\x41\xa8", False)

    def test_actual_cli_rejects_metadata_fifo_without_waiting_for_a_writer(self):
        path = self.root / "host" / "trace-1-0" / "events.jsonl"
        path.unlink()
        os.mkfifo(path, 0o600)
        try:
            result = self.run_export(timeout=3, extra_args=["--timeout-seconds", "1"])
        except subprocess.TimeoutExpired:
            self.fail("actual CLI blocked opening metadata FIFO before its deadline")
        self.assertEqual(result.returncode, 2)
        self.assertTrue(stat.S_ISFIFO(path.stat().st_mode))
        self.assertFalse((self.root / "output").exists())

    def test_actual_cli_rejects_payload_fifo_without_waiting_for_a_writer(self):
        row = next(r for r in self.rows["host"] if r["stage"] == "encoded")
        path = self.root / "host" / "trace-1-0" / row["payload"]
        path.unlink()
        os.mkfifo(path, 0o600)
        try:
            result = self.run_export(timeout=3, extra_args=["--timeout-seconds", "1"])
        except subprocess.TimeoutExpired:
            self.fail("actual CLI blocked reading referenced payload FIFO before its deadline")
        self.assertEqual(result.returncode, 2, result.stderr)
        self.assertTrue(stat.S_ISFIFO(path.stat().st_mode))
        self.assertFalse((self.root / "output").exists())

    def test_corrupt_source_archive_is_not_replaced_with_receiver_bytes(self):
        row = next(r for r in self.rows["host"] if r["stage"] == "encoded")
        path = self.root / "host" / "trace-1-0" / row["payload"]
        data = bytearray(path.read_bytes())
        data[-1] ^= 1
        path.write_bytes(data)
        result = self.run_export()
        self.assertEqual(result.returncode, 0, result.stderr)
        report = json.loads((self.root / "output" / "7-sent.json").read_text())
        self.assertEqual(report["status"], "unavailable")
        self.assertTrue(report["evidence_incomplete"])
        self.assertFalse((self.root / "output" / "7-sent.mp4").exists())
        self.assertTrue((self.root / "output" / "7-reassembled.mp4").exists())

    def test_long_timeline_uses_large_duration_without_timestamp_quantization(self):
        # A75s source timeline must survive container headers and be completely
        # extractable. Remux/decode are offline; this does not wait75 real seconds.
        self.rows = {"host": [], "client": [{"schema": 1, "stage": "stream_reply", "epoch": 7,
            "video": {"codec": "h264", "container": "annex_b", "fps": 30}}]}
        for i in range(76):
            key = {"epoch": 7, "frame_id": i, "pts_ns": 123456789 + i * 1_000_000_001}
            data = self.units[i % 6]
            self.add("host", "encoded", key, data)
            self.add("host", "sent", key)
            self.add("client", "reassembled", key, data)
            self.add("client", "decoder_input", key)
        self.save()
        result = self.run_export()
        self.assertEqual(result.returncode, 0, result.stderr)
        manifest = json.loads((self.root / "output" / "manifest.json").read_text())
        self.assertEqual(manifest["status"], "complete", manifest["views"])
        for name in ["sent", "reassembled", "decoder-input"]:
            decoded = subprocess.run(["ffmpeg", "-v", "error", "-c:v", "h264", "-i",
                str(self.root / "output" / f"7-{name}.mp4"), "-fps_mode", "passthrough",
                "-f", "framehash", "-hash", "sha256", "pipe:1"], capture_output=True, check=True).stdout.decode()
            hashes = [line.rsplit(",", 1)[-1].strip() for line in decoded.splitlines() if not line.startswith("#")]
            self.assertEqual(hashes, [self.hashes[i % 6] for i in range(76)])


if __name__ == "__main__":
    unittest.main()
