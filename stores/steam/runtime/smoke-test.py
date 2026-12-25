#!/usr/bin/env python3
"""Credential-free preflight; optional managed root/home also load the real core."""
import json
import pathlib
import select
import signal
import subprocess
import sys
import tempfile

helper = pathlib.Path(sys.argv[1]).resolve()
with tempfile.TemporaryDirectory(prefix="mygs-core-check-") as temporary:
    root = pathlib.Path(temporary)
    process = subprocess.run(
        [str(helper), "--runtime-root", str(root / "runtime"), "--home", str(root / "home"), "--check-layout"],
        capture_output=True, text=True, timeout=10,
    )
    lines = process.stdout.splitlines()
    assert len(lines) == 1, process.stdout
    result = json.loads(lines[0])
    assert process.returncode != 0
    assert result["ok"] is False
    assert result["error"] == "runtime_layout_invalid"
    assert not (root / "home").exists(), "Preflight must not alter the managed home"
    assert "refreshToken" not in process.stdout + process.stderr
print("Steam runtime credential-free preflight checks passed.")

# A layout can look complete without loading a byte of native code. Reject an
# unknown or ambiguous manifest before any native/private API or PID ownership.
with tempfile.TemporaryDirectory(prefix="mygs-core-version-") as temporary:
    base = pathlib.Path(temporary)
    runtime, home = base / "runtime", base / "home"
    runtime.mkdir(mode=0o700)
    (home / ".steam").mkdir(parents=True, mode=0o700)
    home.chmod(0o700)
    required = ["linux64/steamclient.so", "linux32/steamclient.so", "ubuntu12_32/steamservice.so",
                "ubuntu12_32/steam-runtime/run.sh", "native/steamserviced", "native/libmygs-steam-bootstrap64.so",
                "native/libmygs-steam-bootstrap32.so", "native/sdk64/steamclient.so",
                "package/steam_client_ubuntu12.manifest"]
    for relative in required:
        file = runtime / relative
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_bytes(b"")
    for name, target in [("root", runtime), ("steam", runtime),
                         ("sdk32", runtime / "linux32"), ("sdk64", runtime / "native/sdk64")]:
        (home / ".steam" / name).symlink_to(target)
    # Any build number is accepted; an ambiguous manifest is not, and a library the probe cannot read
    # (these are empty files) is refused before native loading.
    for manifest, error in [('"version" "1745623383" "version" "1792618285"', "runtime_version_mismatch"),
                            ('"version" "1792618285"', "steam_core_unreadable")]:
        (runtime / required[-1]).write_text(manifest)
        probe = subprocess.run([str(helper), "--runtime-root", str(runtime), "--home", str(home),
                                "--check-layout"], capture_output=True, text=True, timeout=10)
        reply = json.loads(probe.stdout)
        assert probe.returncode != 0 and reply["error"] == error, reply
        assert not (home / ".steam/steam.pid").exists()
print("Ambiguous manifests and unreadable libraries are refused before native loading.")

if len(sys.argv) == 4:
    runtime, home = (pathlib.Path(argument).resolve() for argument in sys.argv[2:4])
    command = [str(helper), "--runtime-root", str(runtime), "--home", str(home)]
    cloud_binding = {"appId": 123, "steamId": "76561198000000000", "contentPath": str(home),
                     "home": str(home), "platform": "linux_native", "compatDataPath": None}
    requests = [
        {"id": "status", "operation": "status", "payload": {}},
        {"id": "invalid-login", "operation": "login", "payload": {
            "accountName": "", "refreshToken": "credential-redaction-probe", "steamId": "invalid"}},
        {"id": "cloud-status", "operation": "cloud.status", "payload": cloud_binding},
        {"id": "cloud-download", "operation": "cloud.sync", "payload": {**cloud_binding, "direction": "download"}},
        {"id": "cloud-upload", "operation": "cloud.sync", "payload": {**cloud_binding, "direction": "upload"}},
        {"id": "cloud-resolve", "operation": "cloud.resolve", "payload": {**cloud_binding, "choice": "remote"}},
        {"id": "quit", "operation": "quit", "payload": {}},
    ]
    probe = subprocess.run(command, input="".join(json.dumps(request) + "\n" for request in requests),
                           capture_output=True, text=True, timeout=30)
    assert probe.returncode == 0, probe.stdout
    replies = [json.loads(line) for line in probe.stdout.splitlines()]
    assert [reply["id"] for reply in replies] == [request["id"] for request in requests], replies
    assert replies[0]["result"]["ready"] is True
    assert replies[0]["result"]["authenticated"] is False
    assert replies[0]["result"]["steam_id"] is None
    assert replies[1]["ok"] is False
    for reply in replies[2:-1]:
        assert reply["ok"] is True, reply
        assert reply["result"] == {"state": "unavailable", "reason": "account_unavailable"}, reply
    assert "credential-redaction-probe" not in probe.stdout + probe.stderr
    assert not (home / ".steam" / "steam.pid").exists()

    idle = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    assert idle.stdin is not None and idle.stdout is not None
    idle.stdin.write(json.dumps(requests[0]) + "\n")
    idle.stdin.flush()
    if not select.select([idle.stdout], [], [], 20)[0]:
        idle.kill()
        idle.communicate(timeout=5)
        raise AssertionError("Core idle status timed out")
    assert json.loads(idle.stdout.readline())["result"]["ready"] is True
    idle.send_signal(signal.SIGTERM)
    idle.communicate(timeout=15)
    assert idle.returncode == 0
    assert not (home / ".steam" / "steam.pid").exists()

    oversized = subprocess.run(command, input="x" * 65_537 + "\n", capture_output=True, text=True, timeout=30)
    assert json.loads(oversized.stdout)["error"] == "request_too_large", oversized.stdout
    assert not (home / ".steam" / "steam.pid").exists()
    eof = subprocess.run(command, input="", capture_output=True, text=True, timeout=30)
    assert eof.returncode == 0 and eof.stdout == "", eof.stdout
    assert not (home / ".steam" / "steam.pid").exists()
    print("Genuine Valve core/service load, unauthenticated Cloud refusal, status/quit, redaction, input bound, SIGTERM, and EOF checks passed without login.")
