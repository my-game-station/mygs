#!/usr/bin/env python3
"""Export private native H264 traces as separate original-AU MP4 timelines.

No capture/default discovery, decoding, re-encoding, audio or device access.
The existing analyzer supplies bounded/hash-verified archive loading. A bounded
child performs standard GStreamer remux; ffprobe verifies exact container PTS.
"""
import argparse
from collections import defaultdict
import hashlib
import json
import os
from pathlib import Path
import re
import resource
import signal
import stat
import subprocess
import sys
import time

import video_diagnostics as analysis

MAX_AUS = 14400
MAX_AU_BYTES = 4 * 1024 * 1024
MAX_STREAM_BYTES = 1024 * 1024 * 1024
MAX_SPAN_NS = 120 * 1_000_000_000
MAX_EPOCHS = 8


def key(row):
    values = tuple(row.get(name) for name in ("epoch", "frame_id", "pts_ns"))
    return values if all(type(v) is int and 0 <= v < 2**64 for v in values) and values[2] < 2**63 else None


def write_json(path, value, remaining):
    data = (json.dumps(value, indent=2, allow_nan=False) + "\n").encode()
    if len(data) > min(16 * 1024 * 1024, remaining):
        raise ValueError("output_metadata_budget_exceeded")
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
    with os.fdopen(fd, "wb") as file:
        file.write(data)


def payload(row):
    path = row.get("_payload")
    if path is None or type(row.get("bytes")) is not int or not 0 < row["bytes"] <= MAX_AU_BYTES:
        raise ValueError("payload_unavailable_or_oversized")
    analysis.private_root(path.parent)
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    with os.fdopen(fd, "rb") as file:
        info = os.fstat(file.fileno())
        if not stat.S_ISREG(info.st_mode) or info.st_uid != os.getuid() or info.st_mode & 0o077 or info.st_size > MAX_AU_BYTES:
            raise ValueError("payload_not_private_regular_file")
        data = file.read(MAX_AU_BYTES + 1)
    if len(data) != row["bytes"] or hashlib.sha256(data).hexdigest() != row["sha256"]:
        raise ValueError("payload_integrity_changed")
    return data


def nal_units(data):
    starts = list(re.finditer(b"\x00\x00(?:\x00)?\x01", data))
    if not starts or starts[0].start() != 0 or len(starts) > 1024:
        raise ValueError("unsupported_annex_b_access_unit")
    units = [data[start.end():starts[i + 1].start() if i + 1 < len(starts) else len(data)]
             for i, start in enumerate(starts)]
    if any(not unit for unit in units):
        raise ValueError("empty_nal")
    return units


def validate_picture(data, first):
    units = nal_units(data)
    kinds = [unit[0] & 31 for unit in units]
    if first and not {5, 7, 8}.issubset(kinds):
        raise ValueError("first_au_not_self_contained_sps_pps_idr")
    pictures = 0
    for unit, kind in zip(units, kinds):
        if unit[0] & 0x80 or kind not in (1, 5, 6, 7, 8, 9, 10, 11, 12):
            raise ValueError("unsupported_reordered_or_partitioned_h264")
        if kind in (7, 8) and len(unit) > 4096:
            raise ValueError("parameter_set_exceeds_bound")
        if kind not in (1, 5):
            continue
        # Only the bounded first_mb_in_slice/slice_type prefix is needed to
        # reject B/SP/SI pictures. No full H264 decoder/parser is implemented.
        prefix = unit[1:33].replace(b"\0\0\3", b"\0\0")
        bits = "".join(f"{byte:08b}" for byte in prefix)
        position = 0
        values = []
        for _ in range(2):
            zeros = 0
            while position < len(bits) and bits[position] == "0":
                zeros += 1
                position += 1
            if zeros > 31 or position + zeros >= len(bits):
                raise ValueError("invalid_slice_prefix")
            values.append(int(bits[position:position + zeros + 1], 2) - 1)
            position += zeros + 1
        if values[1] not in (0, 2, 5, 7):
            raise ValueError("unsupported_reordered_or_partitioned_h264")
        pictures += 1
    if not pictures:
        raise ValueError("access_unit_has_no_picture")


def plan_view(name, epoch, rows, encoded, received, origin, config):
    selected = [row for row in rows if row.get("stage") == name.replace("-", "_") and row.get("epoch") == epoch]
    movie_origin = selected[0]["pts_ns"] if selected and key(selected[0]) is not None else origin
    reasons, units, gaps, requests = [], [], [], []
    if not selected:
        reasons.append("no_boundary_observations")
    if len(selected) > MAX_AUS:
        raise ValueError("access_unit_count_exceeds_bound")
    if len({row["_trace"] for row in selected}) > 1:
        reasons.append("multiple_producer_traces_no_order_inferred")
    if config is None:
        reasons.append("missing_unambiguous_h264_configuration")
    previous, total = None, 0
    for row in selected:
        identity = key(row)
        if identity is None:
            reasons.append("invalid_identity")
            continue
        if previous is not None:
            if identity[1] <= previous[1] or identity[2] <= previous[2]:
                reasons.append("nonmonotonic_recorded_order")
            elif identity[1] != previous[1] + 1:
                gaps.append({"after_frame_id": previous[1], "before_frame_id": identity[1],
                             "missing_id_count": identity[1] - previous[1] - 1,
                             "source_pts_step_ns": identity[2] - previous[2]})
        previous = identity
        provenance = "encoded_with_exact_sent_confirmation" if name == "sent" else "original_reassembled"
        matches = encoded.get(identity, []) if name == "sent" else received.get(identity, [])
        if name == "decoder-input" and (row.get("restored_parameters") or "payload" in row):
            matches, provenance = [row], "archived_decoder_input"
            if "_payload" not in row:
                reasons.append("actual_decoder_payload_unavailable")
        source = matches[0] if len(matches) == 1 else None
        if source is not None and key(source) != identity:
            source = None
        item = {"epoch": epoch, "frame_id": identity[1], "source_pts_ns": identity[2],
                "movie_pts_ns": identity[2] - movie_origin, "payload_provenance": provenance,
                "restored_parameters": bool(row.get("restored_parameters"))}
        if source is None:
            reasons.append("missing_or_ambiguous_exact_payload")
        else:
            size, digest = source.get("bytes"), source.get("sha256")
            item.update(bytes=size if type(size) is int else None,
                        sha256=digest if isinstance(digest, str) and re.fullmatch("[0-9a-f]{64}", digest) else None)
            try:
                data = payload(source)
                validate_picture(data, not units)
                total += len(data)
                requests.append({"_payload": str(source["_payload"]), "bytes":len(data),
                                 "sha256":source["sha256"], "pts_ns":identity[2] - movie_origin})
            except (ValueError, OSError) as error:
                reasons.append(str(error) if isinstance(error, ValueError) else "payload_read_failed")
        units.append(item)
    if units and (units[-1]["source_pts_ns"] - units[0]["source_pts_ns"] > MAX_SPAN_NS or total > MAX_STREAM_BYTES):
        reasons.append("timeline_span_or_bytes_exceeds_bound")
    # Duplicate confirmations/handoffs are ambiguous even when the archive hash agrees.
    if len({key(row) for row in selected}) != len(selected):
        reasons.append("duplicate_boundary_identity")
    sidecar = {"schema":1, "epoch":epoch, "boundary":name,
        "status":"unavailable" if reasons else "pending", "unavailable_reasons":sorted(set(reasons)),
        "codec":"h264", "source_origin_pts_ns":movie_origin, "shared_source_origin_pts_ns":origin,
        "origin_provenance":"each_mp4_starts_at_first_observed_au_original_pts_and_shared_offset_retained",
        "dts_provenance":"derived_equal_to_pts_for_supported_native_no_B_frame_stream_not_recorded",
        "terminal_duration_provenance":"derived_from_negotiated_fps_not_recorded",
        "initial_shared_offset_ns":movie_origin - origin if units else None,
        "interior_duration_provenance":"difference_between_adjacent_original_pts_not_recorded_duration",
        "access_units":units, "gaps":gaps,
        "note":"Original AU identity/order/PTS retained. MP4 repackages Annex-B NALs without re-encoding. Gaps are not filled with frames. Playback decoding/concealment and holding a prior image may differ from the actual hardware display."}
    return sidecar, requests


def worker(request_path, output_path, file_limit):
    # This isolated process has finite address space, CPU, output size and an
    # independent parent wall timeout even if malformed input stalls a parser.
    resource.setrlimit(resource.RLIMIT_AS, (1024**3, 1024**3))
    resource.setrlimit(resource.RLIMIT_CPU, (60, 60))
    resource.setrlimit(resource.RLIMIT_FSIZE, (file_limit, file_limit))
    signal.signal(signal.SIGXFSZ, signal.SIG_IGN)
    import gi
    gi.require_version("Gst", "1.0")
    from gi.repository import Gst
    Gst.init(None)
    request = json.loads(Path(request_path).read_text())
    pipeline = Gst.Pipeline.new(None)
    names = ["appsrc", "h264parse", "capsfilter", "mp4mux", "fdsink"]
    elements = [Gst.ElementFactory.make(name) for name in names]
    if any(element is None for element in elements):
        raise ValueError("required_gstreamer_remux_plugin_unavailable")
    source, parser, caps, mux, sink = elements
    for element in elements:
        pipeline.add(element)
    source.set_property("format", Gst.Format.TIME)
    source.set_property("block", True)
    source.set_property("max-bytes", 8 * 1024 * 1024)
    source.set_property("caps", Gst.Caps.from_string("video/x-h264,stream-format=byte-stream,alignment=au"))
    caps.set_property("caps", Gst.Caps.from_string("video/x-h264,stream-format=avc,alignment=au"))
    # Sample/track timestamps retain nanoseconds. The movie header uses the
    # ordinary millisecond scale so long edit durations do not overflow the
    # muxer's32-bit movie edit entries. Every actual packet is verified below.
    for property_, value in [("movie-timescale", 1000), ("trak-timescale", 1_000_000_000)]:
        if mux.find_property(property_) is None:
            raise ValueError("exact_timestamp_mux_support_unavailable")
        mux.set_property(property_, value)
    fd = os.open(output_path, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
    sink.set_property("fd", fd)
    sink.set_property("sync", False)
    try:
        for left, right in zip(elements, elements[1:]):
            if not left.link(right):
                raise ValueError("remux_link_failed")
        if pipeline.set_state(Gst.State.PLAYING) == Gst.StateChangeReturn.FAILURE:
            raise ValueError("remux_start_failed")
        for i, row in enumerate(request["units"]):
            row["_payload"] = Path(row["_payload"])
            data = payload(row)
            buffer = Gst.Buffer.new_allocate(None, len(data), None)
            buffer.fill(0, data)
            buffer.pts = buffer.dts = row["pts_ns"]
            buffer.duration = request["units"][i + 1]["pts_ns"] - row["pts_ns"] if i + 1 < len(request["units"]) else request["terminal_duration_ns"]
            if source.emit("push-buffer", buffer) != Gst.FlowReturn.OK:
                raise ValueError("remux_input_failed")
        source.emit("end-of-stream")
        message = pipeline.get_bus().timed_pop_filtered(20 * Gst.SECOND, Gst.MessageType.EOS | Gst.MessageType.ERROR)
        if message is None or message.type != Gst.MessageType.EOS:
            raise ValueError("remux_failed_or_timed_out")
    finally:
        pipeline.set_state(Gst.State.NULL)
        os.close(fd)


def export(host_root, client_root, output, max_mib, timeout_seconds=180):
    host, hf, ht = analysis.load(host_root, "host")
    client, cf, ct = analysis.load(client_root, "client")
    output = Path(output)
    if not output.is_absolute() or output.exists() or output.is_symlink():
        raise ValueError("output_must_be_fresh_absolute_path")
    analysis.private_root(output.parent)
    encoded, received = analysis.index(host, "encoded"), analysis.index(client, "reassembled")
    boundaries = [row for row in host + client if row.get("stage") in ("sent", "reassembled", "decoder_input")]
    if any(key(row) is None for row in boundaries):
        raise ValueError("invalid_boundary_identity")
    epochs = sorted({key(row)[0] for row in boundaries})
    if not epochs or len(epochs) > MAX_EPOCHS:
        raise ValueError("expected_one_to_eight_epochs")
    os.mkdir(output, 0o700)
    incomplete = bool(hf or cf or any(stage != "recorder_summary" for stage in (ht | ct).values())
        or any(row.get("failed") or row.get("queue_rejected") or row.get("budget_rejected") for row in host + client if row.get("stage") == "recorder_summary"))
    manifest = {"schema":1, "status":"complete", "evidence_incomplete":incomplete,
                "recording_faults":hf + cf, "views":[], "limit_bytes":max_mib * 1024 * 1024}
    deadline = time.monotonic() + timeout_seconds
    used = 0
    for epoch in epochs:
        origin = min(key(row)[2] for row in boundaries if row["epoch"] == epoch)
        configs = [row.get("video", {}) for row in client if row.get("stage") == "stream_reply" and row.get("epoch") == epoch]
        config = configs[0] if len(configs) == 1 and configs[0].get("codec") == "h264" and configs[0].get("container") == "annex_b" and type(configs[0].get("fps")) is int and 1 <= configs[0]["fps"] <= 240 else None
        for name, rows in [("sent", host), ("reassembled", client), ("decoder-input", client)]:
            report, units = plan_view(name, epoch, rows, encoded, received, origin, config)
            report["evidence_incomplete"] = incomplete
            stem = f"{epoch}-{name}"
            movie = output / (stem + ".mp4")
            if report["status"] != "unavailable":
                terminal = 1_000_000_000 // config["fps"]
                report["terminal_duration_ns"] = terminal
                request = output / (stem + ".request.json")
                write_json(request, {"units":units, "terminal_duration_ns":terminal}, manifest["limit_bytes"] - used)
                remaining = manifest["limit_bytes"] - used - request.stat().st_size - 16 * 1024 * 1024
                try:
                    if remaining < sum(row["bytes"] for row in units) + 65536:
                        raise ValueError("output_budget_insufficient")
                    result = subprocess.run([sys.executable, str(Path(__file__).absolute()), "--_mux", str(request), str(movie), str(remaining)],
                        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=max(0.1, min(90, deadline - time.monotonic())))
                    if result.returncode:
                        raise ValueError("bounded_remux_failed")
                    probe = subprocess.run(["ffprobe", "-v", "error", "-select_streams", "v:0", "-show_entries", "stream=codec_name,time_base,has_b_frames:packet=pts,dts", "-of", "json", str(movie)],
                        stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, timeout=max(0.1, min(20, deadline - time.monotonic())))
                    verified = json.loads(probe.stdout)
                    if probe.returncode or len(probe.stdout) > 16 * 1024 * 1024 or verified.get("streams") != [{"codec_name":"h264", "time_base":"1/1000000000", "has_b_frames":0}] or [(p.get("pts"), p.get("dts")) for p in verified.get("packets", [])] != [(row["pts_ns"], row["pts_ns"]) for row in units]:
                        raise ValueError("container_timestamp_or_sample_count_mismatch")
                    report.update(status="available", movie=movie.name, movie_bytes=movie.stat().st_size,
                                  container_pts_verified=True)
                    used += movie.stat().st_size
                except (ValueError, OSError, subprocess.TimeoutExpired) as error:
                    report["status"] = "unavailable"
                    report["unavailable_reasons"].append(str(error) if isinstance(error, ValueError) else "remux_or_verification_unavailable")
                    movie.unlink(missing_ok=True)
                finally:
                    request.unlink(missing_ok=True)
            sidecar = output / (stem + ".json")
            write_json(sidecar, report, manifest["limit_bytes"] - used)
            used += sidecar.stat().st_size
            manifest["views"].append({"epoch":epoch, "boundary":name, "status":report["status"], "sidecar":sidecar.name,
                                      "unavailable_reasons":report["unavailable_reasons"]})
            if report["status"] != "available":
                manifest["status"] = "partial"
    manifest["artifact_bytes_before_manifest"] = used
    if not any(view["status"] == "available" for view in manifest["views"]):
        manifest["status"] = "unavailable"
    write_json(output / "manifest.json", manifest, manifest["limit_bytes"] - used)
    return manifest


def main():
    os.umask(0o077)
    if len(sys.argv) == 5 and sys.argv[1] == "--_mux":
        worker(sys.argv[2], sys.argv[3], int(sys.argv[4]))
        return
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--host", required=True)
    parser.add_argument("--client", required=True)
    parser.add_argument("--output", required=True)
    parser.add_argument("--max-output-mib", type=int, default=2048)
    parser.add_argument("--timeout-seconds", type=int, default=180)
    args = parser.parse_args()
    if not 32 <= args.max_output_mib <= 4096:
        parser.error("max-output-mib must be32..4096")
    if not 1 <= args.timeout_seconds <= 180:
        parser.error("timeout-seconds must be1..180")
    for path in (args.host, args.client):
        if not Path(path).is_absolute():
            parser.error("trace roots must be explicit absolute paths")
    try:
        # Bound metadata loading as well as the parser child. These limits apply
        # only to this standalone CLI process, never the recording applications.
        for kind, cap in [(resource.RLIMIT_AS, 1536 * 1024 * 1024), (resource.RLIMIT_CPU, 180)]:
            soft, hard = resource.getrlimit(kind)
            bound = min([cap] + [v for v in (soft, hard) if v != resource.RLIM_INFINITY])
            resource.setrlimit(kind, (bound, bound))
        result = export(args.host, args.client, args.output, args.max_output_mib, args.timeout_seconds)
    except (ValueError, OSError):
        parser.exit(2, "export rejected: invalid, unsafe or out-of-bounds input/output; originals were not changed\n")
    print(json.dumps({"status":result["status"], "views":result["views"]}))
    if result["status"] == "unavailable":
        raise SystemExit(1)


if __name__ == "__main__":
    main()
