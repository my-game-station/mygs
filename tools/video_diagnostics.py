#!/usr/bin/env python3
"""Private matched-AU/pixel analysis. Never pairs frames by ordinal or host/client clock.

Inputs are the bounded native MyGS video traces. All outputs stay in a new 0700
operator-selected directory; reports contain identities/statistics, never source
paths, credentials, or copies of encoded gameplay. Optional PNGs are private.
"""
import argparse
from collections import Counter, defaultdict
import hashlib
import json
import math
import os
from pathlib import Path
import stat
import subprocess
import tempfile


def private_root(path):
    path = Path(path).absolute()
    for part in (path, *path.parents):
        if part.is_symlink():
            raise ValueError("diagnostic paths must not contain symlinks")
    info = path.stat()
    if not stat.S_ISDIR(info.st_mode) or info.st_uid != os.getuid() or info.st_mode & 0o077:
        raise ValueError("diagnostic root must be an owner-only directory")
    return path


def write_json(path, value):
    with open(path, "x", encoding="utf-8") as f:
        os.chmod(path, 0o600)
        json.dump(value, f, indent=2, allow_nan=False)
        f.write("\n")


class UnsafeDiagnosticFile(ValueError):
    """Unsafe input admission fails the load, unlike incomplete media evidence."""


def open_regular(path, maximum):
    """Reject special files before opening, then validate the opened descriptor.

    O_NONBLOCK also prevents a replacement FIFO from waiting for a writer between
    lstat and open; O_NOFOLLOW rejects a replacement leaf symlink.
    """
    def validate(info):
        if not stat.S_ISREG(info.st_mode) or info.st_uid != os.getuid() or info.st_mode & 0o077:
            raise UnsafeDiagnosticFile("diagnostic input must be an owner-only regular file")
        if info.st_size > maximum:
            raise ValueError("invalid diagnostic file size")

    validate(path.lstat())
    fd = os.open(path, os.O_RDONLY | os.O_NONBLOCK | os.O_NOFOLLOW)
    try:
        validate(os.fstat(fd))
        return os.fdopen(fd, "rb")
    except BaseException:
        os.close(fd)
        raise


def load(root, side):
    root = private_root(root)
    files = sorted(root.glob("trace-*/events.jsonl"))
    if not files or len(files) > 32:
        raise ValueError("expected 1..32 trace files")
    rows, faults = [], []
    # Discovery is evidence even when the writer died before its first buffered
    # row reached disk. Track the final record independently of parsed rows.
    traces = {(side, file.parent.name): None for file in files}
    for file in files:
        private_root(file.parent)
        with open_regular(file, 64 * 1024 * 1024) as f:
            metadata_bytes = 0
            for line_number, line in enumerate(iter(lambda: f.readline(65537), b""), 1):
                metadata_bytes += len(line)
                traces[(side, file.parent.name)] = None
                if len(line) > 65536 or metadata_bytes > 64 * 1024 * 1024 or len(rows) >= 300000:
                    raise ValueError("trace metadata exceeds analysis bounds")
                try:
                    row = json.loads(line)
                    if not isinstance(row, dict):
                        raise ValueError("trace record must be an object")
                    if row.get("schema") != 1:
                        raise ValueError("unsupported trace schema")
                    row.update(_trace=file.parent.name, _side=side)
                    traces[(side, file.parent.name)] = row.get("stage")
                    rows.append(row)
                    if "payload" in row:
                        name = row["payload"]
                        if not isinstance(name, str) or Path(name).name != name:
                            raise ValueError("invalid payload filename")
                        payload = file.parent / name
                        with open_regular(payload, 64 * 1024 * 1024) as blob:
                            data = blob.read(64 * 1024 * 1024 + 1)
                        if len(data) > 64 * 1024 * 1024:
                            raise ValueError("payload grew beyond analysis bound")
                        if len(data) != row["bytes"] or hashlib.sha256(data).hexdigest() != row["sha256"]:
                            faults.append({"side": side, "trace": file.parent.name, "line": line_number, "reason": "payload_integrity"})
                        else:
                            row["_payload"] = payload
                except UnsafeDiagnosticFile:
                    raise
                except (ValueError, KeyError, OSError):
                    faults.append({"side": side, "trace": file.parent.name, "line": line_number, "reason": "incomplete_or_invalid_record"})
    return rows, faults, traces


def identity(row):
    key = tuple(row.get(k) for k in ("epoch", "frame_id", "pts_ns"))
    return key if all(isinstance(n, int) and n >= 0 for n in key) else None


def label(key):
    return dict(zip(("epoch", "frame_id", "pts_ns"), key))


def index(rows, stage):
    result = defaultdict(list)
    for row in rows:
        if row.get("stage") == stage and (key := identity(row)) is not None:
            result[key].append(row)
    return result


def unique_payload(values):
    return values[0] if len(values) == 1 and "_payload" in values[0] else None


def attach_pts(rows, mapping):
    """PTS-only pixel taps are joined only to a unique actual AU identity."""
    by_pts = defaultdict(set)
    for key in mapping:
        by_pts[key[2]].add(key)
    matched, unmatched = [], []
    for row in rows:
        keys = by_pts.get(row.get("pts_ns"), set())
        if len(keys) == 1:
            matched.append((next(iter(keys)), row))
        else:
            unmatched.append({"stage": row["stage"], "pts_ns": row.get("pts_ns"), "reason": "ambiguous_pts" if keys else "no_matching_au"})
    return matched, unmatched


def distribution(values):
    if not values:
        return {"count": 0}
    values = sorted(values)
    return {"count": len(values), "min": values[0], "median": values[len(values) // 2], "p95": values[min(len(values) - 1, int(len(values) * .95))], "max": values[-1]}


def counts(rows):
    return dict(sorted(Counter(r.get("stage", "unknown") + (":" + r["reason"] if "reason" in r else "") for r in rows).items()))


def local_delay(rows, start_stage, end_stage):
    starts, ends = defaultdict(list), defaultdict(list)
    for row in rows:
        if row.get("pts_ns") is None:
            continue
        key = (row["_trace"], row["pts_ns"])
        if row.get("stage") == start_stage:
            starts[key].append(row)
        if row.get("stage") == end_stage:
            ends[key].append(row)
    values, unmatched = [], 0
    for key, left in starts.items():
        right = ends.get(key, [])
        if len(left) != 1 or len(right) != 1:
            unmatched += 1
            continue
        elapsed = right[0]["local_elapsed_ns"] - left[0]["local_elapsed_ns"]
        if elapsed < 0:
            unmatched += 1
        else:
            values.append(elapsed / 1e6)
    return distribution(values) | {"unmatched_or_ambiguous": unmatched}


def cadence(rows, stage):
    groups = defaultdict(list)
    for row in rows:
        if row.get("stage") == stage and isinstance(row.get("pts_ns"), int):
            groups[row["_trace"]].append(row["pts_ns"])
    result = []
    for trace, pts in groups.items():
        delta = [b - a for a, b in zip(pts, pts[1:])]
        span = max(pts) - min(pts)
        result.append({"trace": trace, "observations": len(pts), "source_pts_span_ns": span, "observed_fps": (len(pts) - 1) * 1e9 / span if span else None, "nonincreasing_pts": sum(d <= 0 for d in delta), "source_pts_step_ms": distribution([d / 1e6 for d in delta if d > 0])})
    return result


def metrics(a, b):
    import numpy as np
    if a.shape != b.shape:
        return {"comparable": False, "reason": "shape_mismatch"}
    delta = a.astype(np.float64) - b.astype(np.float64)
    mse = float(np.mean(delta * delta))
    return {"comparable": True, "exact": mse == 0, "mse": mse, "mae": float(np.mean(np.abs(delta))), "psnr_db": None if mse == 0 else 10 * math.log10(255 ** 2 / mse), "max_error": float(np.max(np.abs(delta)))}


def software_decode(decoder, codec, units, samples, format_, workspace, name):
    request = workspace / (name + ".json")
    output = workspace / name
    write_json(request, {"codec": codec, "format": format_, "units": [{"pts_ns": row["pts_ns"], "payload": str(row["_payload"])} for row in units], "samples": sorted(samples)})
    try:
        result = subprocess.run([str(decoder), str(request), str(output)], stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=310)
    except subprocess.TimeoutExpired:
        return {}, "reference_decode_timeout"
    # Decoder stderr can contain file paths; keep it private, never export it in report.
    if result.returncode:
        (workspace / (name + "-stderr.txt")).write_bytes(result.stderr)
        return {}, "reference_decode_failed"
    frames = defaultdict(list)
    for line in (output / "frames.jsonl").read_text().splitlines():
        row = json.loads(line)
        if "payload" in row:
            row["_payload"] = output / row["payload"]
        frames[row["pts_ns"]].append(row)
    return dict(frames), None


def plane(row, format_):
    import numpy as np
    data = row["_payload"].read_bytes()
    width, height = row["width"], row["height"]
    if format_ == "nv12":
        if len(data) != width * height * 3 // 2:
            raise ValueError("raw NV12 sample has wrong size")
        data = data[:width * height]
    return np.frombuffer(data, dtype=np.uint8).reshape((height, width))


def pixel_comparison_status(host, client, results=None):
    inputs = {
        "compression_luma": (sum(r.get("stage") == "raw_sample" and "_payload" in r for r in host), "no_valid_raw_samples"),
        "received_decode": (len(index(client, "decoder_input")), "no_recorded_decoder_input"),
    }
    status = {}
    for name, (count, missing_reason) in inputs.items():
        compared = sum(bool(row.get("comparable")) for row in results[name]) if results is not None else 0
        if count == 0:
            state, reason = "unavailable", missing_reason
        elif results is None:
            state, reason = "not_run", "reference_decoder_not_supplied"
        elif compared == 0:
            state, reason = "unavailable", "no_exact_pts_reference_comparison"
        elif compared < count:
            state, reason = "partial", "some_inputs_unmatched_or_uncomparable"
        else:
            state, reason = "compared", None
        status[name] = {"status": state, "reason": reason, "input_observations": count, "compared": compared}
    return status


def pixel_analysis(host, client, encoded, received, decoder_inputs, decoder, output):
    import numpy as np
    from PIL import Image
    raw, raw_unmatched = attach_pts([r for r in host if r.get("stage") == "raw_sample" and "_payload" in r], encoded)
    result = {"compression_luma": [], "received_decode": [], "unmatched_samples": raw_unmatched, "reference_errors": []}
    # The temporary directory is deliberately under the private operator output.
    with tempfile.TemporaryDirectory(prefix="reference-", dir=output) as temporary:
        workspace = Path(temporary)
        for epoch in sorted({k[0] for k in encoded}):
            source = [unique_payload(v) for k, v in sorted(encoded.items()) if k[0] == epoch]
            source = [r for r in source if r is not None]
            if not source:
                continue
            configs = [r for r in client if r.get("stage") == "stream_reply" and r.get("epoch") == epoch]
            codec = configs[0].get("video", {}).get("codec") if len(configs) == 1 else None
            if codec not in ("h264", "hevc"):
                result["reference_errors"].append({"epoch": epoch, "reason": "missing_unambiguous_effective_codec"})
                continue
            requested = {key[2] for key, _ in raw if key[0] == epoch}
            ref, error = software_decode(decoder, codec, source, requested, "I420", workspace, f"{epoch}-source-y")
            # Use actual decoder-input order, never reorder received data to make it look good.
            accepted = []
            for row in client:
                if row.get("stage") == "decoder_input" and (key := identity(row)) and key[0] == epoch:
                    if row.get("restored_parameters"):
                        value = row if "_payload" in row else None
                        if value is None:
                            result["reference_errors"].append({**label(key), "reason": "restored_decoder_payload_unavailable"})
                    else:
                        value = unique_payload(received.get(key, []))
                    if value is not None:
                        accepted.append(value)
            actual, error_rx = software_decode(decoder, codec, accepted, set(), "I420", workspace, f"{epoch}-receiver-y") if accepted else ({}, "no_recorded_decoder_input")
            for error_ in (error, error_rx):
                if error_:
                    result["reference_errors"].append({"epoch": epoch, "reason": error_})
            for key, sample in raw:
                if key[0] != epoch:
                    continue
                matches = ref.get(key[2], [])
                if len(matches) != 1 or "_payload" not in matches[0]:
                    result["unmatched_samples"].append({**label(key), "stage": "raw_sample", "reason": "source_decode_pts_unavailable"})
                    continue
                a, b = plane(sample, "nv12"), plane(matches[0], "gray")
                measured = {**label(key), **metrics(a, b), "source_caps": sample.get("caps"), "decode_caps": matches[0].get("caps")}
                result["compression_luma"].append(measured)
                if len(result["compression_luma"]) <= 4 and a.shape == b.shape:
                    stem = f"difference-{epoch}-{key[1]}"
                    Image.fromarray(a).save(output / (stem + "-raw.png"))
                    Image.fromarray(b).save(output / (stem + "-source-decode.png"))
                    Image.fromarray(np.clip(np.abs(a.astype(int) - b.astype(int)) * 4, 0, 255).astype(np.uint8)).save(output / (stem + "-x4.png"))
            for key in sorted(k for k in decoder_inputs if k[0] == epoch):
                left, right = ref.get(key[2], []), actual.get(key[2], [])
                result["received_decode"].append({**label(key), "comparable": len(left) == len(right) == 1, "exact_luma": left[0]["sha256"] == right[0]["sha256"] if len(left) == len(right) == 1 else None})
    result["comparison_status"] = pixel_comparison_status(host, client, result)
    result["metric_note"] = "PSNR compares stored raw NV12 luma to exact-PTS source software decode luma. Null PSNR with exact=true means infinite PSNR."
    return result


def analyze(host_root, client_root, output, decoder=None):
    output = Path(output).absolute()
    if output.exists():
        raise ValueError("output directory must be new")
    # Require its parent already private, and make artifacts private even under permissive umask.
    private_root(output.parent)
    os.mkdir(output, 0o700)
    host, faults_h, host_traces = load(host_root, "host")
    client, faults_c, client_traces = load(client_root, "client")
    encoded, received = index(host, "encoded"), index(client, "reassembled")
    inputs = index(client, "decoder_input")
    summaries = [r for r in host + client if r.get("stage") == "recorder_summary"]
    discovered = host_traces | client_traces
    traces = set(discovered)
    finished = {key for key, terminal_stage in discovered.items() if terminal_stage == "recorder_summary"}
    incomplete = bool(not encoded or not received or faults_h or faults_c or traces - finished or any(r.get("failed") or r.get("queue_rejected") or r.get("budget_rejected") for r in summaries))
    receiver_windows = {}
    for epoch in {key[0] for key in received}:
        stamps = [key[2] for key in received if key[0] == epoch]
        receiver_windows[epoch] = {"epoch": epoch, "first_pts_ns": min(stamps), "last_pts_ns": max(stamps), "observed_au_identities": len(stamps)}
    reasons_by_key = defaultdict(set)
    for row in host + client:
        if (key := identity(row)) is not None and (row.get("stage") in ("admission_bytes", "admission_count", "admission_closed", "sender_cancelled", "send_failed") or row.get("stage") == "access_unit" and row.get("reason") != "complete"):
            reasons_by_key[key].add(row["stage"] + (":" + row["reason"] if "reason" in row else ""))
    encoded_comparison, missing = [], []
    for key in sorted(encoded):
        left, right = unique_payload(encoded[key]), unique_payload(received.get(key, []))
        if left is not None and right is not None:
            encoded_comparison.append({**label(key), "equal": left["_payload"].read_bytes() == right["_payload"].read_bytes(), "hash_equal": left["sha256"] == right["sha256"], "bytes": left["bytes"]})
        else:
            reasons = sorted(reasons_by_key[key])
            window = receiver_windows.get(key[0])
            if len(encoded[key]) > 1 or len(received.get(key, [])) > 1:
                classification = "ambiguous_duplicate_identity"
            elif reasons:
                classification = "explicit_origin_observed"
            elif incomplete:
                classification = "recording_incomplete"
            elif window is None:
                classification = "receiver_window_unobserved"
            elif not window["first_pts_ns"] <= key[2] <= window["last_pts_ns"]:
                classification = "outside_observed_receiver_window"
            else:
                classification = "interior_gap_origin_unproven"
            if not reasons:
                reasons = ["No complete matching payload observation; this alone does not establish media or network loss."]
            missing.append({**label(key), "classification": classification, "observations": sorted(set(reasons))})
    decoded, unmatched_decoded = attach_pts([r for r in client if r.get("stage") == "decoded"], inputs)
    presented, unmatched_presented = attach_pts([r for r in client if r.get("stage") == "presented"], inputs)
    accepted, unmatched_accepted = attach_pts([r for r in client if r.get("stage") == "player_input_accepted"], inputs)
    accepted_keys = {k for k, _ in accepted}
    presented_keys = {k for k, _ in presented}
    decoded_keys = {k for k, _ in decoded}
    report = {
        "schema": 1,
        "evidence_incomplete": incomplete,
        "missing_recorder_summaries": [{"side": side, "trace": trace} for side, trace in sorted(traces - finished)],
        "recording_faults": faults_h + faults_c,
        "receiver_pts_windows": list(receiver_windows.values()),
        "recording_outcomes": [{"side": r["_side"], "trace": r["_trace"], "intended_window_completed": r.get("window_completed", False), "io_failed": r.get("failed", False), "queue_rejected": r.get("queue_rejected", 0), "budget_rejected": r.get("budget_rejected", 0)} for r in summaries],
        "recorders": [{k: v for k, v in r.items() if not k.startswith("_")} | {"side": r["_side"]} for r in summaries],
        "effective_streams": [{k: v for k, v in r.items() if not k.startswith("_")} for r in client if r.get("stage") == "stream_reply"],
        "capture_configuration": [{k:v for k,v in r.items() if not k.startswith("_")} for r in host if r.get("stage") == "capture_config"],
        "receiver_configuration": [{k:v for k,v in r.items() if not k.startswith("_")} for r in client if r.get("stage") == "receiver_config"],
        "stage_counts": {"host": counts(host), "client": counts(client)},
        "encoded_comparison": encoded_comparison,
        "missing_or_uncomparable_encoded": missing,
        "receiver_only": [label(k) for k in sorted(received.keys() - encoded.keys())],
        "duplicates": [{"stage": stage, **label(k), "count": len(v)} for stage, entries in (("encoded", encoded), ("reassembled", received), ("decoder_input", inputs)) for k, v in entries.items() if len(v) > 1],
        "decoder_input_without_output": [label(k) for k in sorted(inputs.keys() - decoded_keys)],
        "reassembled_without_decoder_input": [label(k) for k in sorted(received.keys() - inputs.keys())],
        "decoder_input_transformations": [
            {**label(key), "kind": "cached_parameter_sets_restored", "payload_available": "_payload" in row, "reassembled_sha256": (unique_payload(received.get(key, [])) or {}).get("sha256"), "decoder_input_sha256": row.get("sha256"), "decoder_input_bytes": row.get("bytes")}
            for key, rows in inputs.items() for row in rows if row.get("restored_parameters")
        ],
        "decoded_without_presentation": [label(k) for k in sorted(decoded_keys - presented_keys)],
        "unmatched_output": unmatched_decoded + unmatched_presented + unmatched_accepted,
        "decoder_handoff_without_player_accept": [label(k) for k in sorted(inputs.keys() - accepted_keys)],
        "timing": {
            "assembly_ms": distribution([r["age_ns"] / 1e6 for r in client if r.get("stage") == "access_unit" and r.get("reason") == "complete"]),
            "encoder_pipeline_ms": local_delay(host, "raw_input", "capture_output"),
            "encoder_to_send_begin_ms": local_delay(host, "encoded", "send_begin"),
            "send_duration_ms": local_delay(host, "send_begin", "sent"),
            "player_input_to_decoded_ms": local_delay(client, "player_input_accepted", "decoded"),
            "decoded_to_presented_ms": local_delay(client, "decoded", "presented"),
            "source_cadence": {stage: cadence(host if stage in ("raw_input", "capture_output", "encoded") else client, stage) for stage in ("raw_input", "capture_output", "encoded", "reassembled", "decoder_input", "decoded", "presented")},
            "note": "No host/client OS clocks are subtracted. Local stage durations are not physical end-to-end latency. Decoding includes the decoder's buffering and the pixel conversion; presented is the call that handed the picture to the GPU. Capture/decoded/presented rates do not establish game simulation FPS."
        },
        "origin_events": [{k:v for k,v in r.items() if not k.startswith("_")} for r in host + client if r.get("stage") in ("admission_count", "admission_bytes", "admission_closed", "sender_cancelled", "send_failed", "startup_video_drop", "decoder_discontinuity", "recovery_reset", "recovery_gated", "recovery_accepted", "fec_recovered", "fec", "wire_fragment", "wire_invalid", "fec_invalid", "au_invalid", "epoch_rejected") or r.get("stage") == "access_unit" and r.get("reason") != "complete" or r.get("stage") == "ordering" and r.get("reason") not in ("accepted", "waiting_gap")],
    }
    report["encoded_rates"] = []
    for epoch in sorted({k[0] for k in encoded}):
        units = [v[0] for k, v in encoded.items() if k[0] == epoch and len(v) == 1 and "bytes" in v[0]]
        if units:
            span = max(r["pts_ns"] for r in units) - min(r["pts_ns"] for r in units)
            report["encoded_rates"].append({"epoch": epoch, "observed_units": len(units), "source_pts_span_ns": span, "encoded_bytes": sum(r["bytes"] for r in units), "au_bytes": distribution([r["bytes"] for r in units]), "kbps_over_pts_span": sum(r["bytes"] for r in units) * 8e6 / span if span else None, "note": "Rate uses first-to-last recorded source PTS span; trailing-frame duration is excluded."})
    if decoder:
        report["pixels"] = pixel_analysis(host, client, encoded, received, inputs, Path(decoder).absolute(), output)
    else:
        report["pixels"] = {"status": "not_run", "reason": "reference_decoder_not_supplied", "comparison_status": pixel_comparison_status(host, client)}
    write_json(output / "report.json", report)
    equal = sum(r["equal"] for r in encoded_comparison)
    text = f"# Matched video evidence\n\nEncoded byte/hash equality: {equal}/{len(encoded_comparison)} comparable AUs.\n\nUnmatched or uncomparable encoded AUs: {len(missing)}. Recording incomplete: {incomplete}.\n\nDecoder input without observed output: {len(report['decoder_input_without_output'])}; decoded without observed SDL presentation: {len(report['decoded_without_presentation'])}. Missing observations are not automatically network loss.\n\nSee report.json for exact epoch/frame ID/source PTS, explicit reassembly/admission/order reasons, recorder limits and pixel metrics. No cross-machine physical latency is inferred.\n"
    text += "\nPixel comparisons: " + "; ".join(name + ": " + state["status"] + (" (" + state["reason"] + ")" if state["reason"] else "") for name, state in report["pixels"]["comparison_status"].items()) + ".\n"
    with open(output / "report.md", "x") as f:
        os.chmod(output / "report.md", 0o600)
        f.write(text)
    for artifact in output.glob("*.png"):
        artifact.chmod(0o600)
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--host", required=True)
    parser.add_argument("--client", required=True)
    parser.add_argument("--output", required=True)
    parser.add_argument("--decoder", help="path to the mygs-video-decode software-only helper")
    args = parser.parse_args()
    report = analyze(args.host, args.client, args.output, args.decoder)
    print(json.dumps({"matched_aus": len(report["encoded_comparison"]), "mismatched_aus": sum(not r["equal"] for r in report["encoded_comparison"]), "missing_aus": len(report["missing_or_uncomparable_encoded"]), "evidence_incomplete": report["evidence_incomplete"]}))


if __name__ == "__main__":
    main()
