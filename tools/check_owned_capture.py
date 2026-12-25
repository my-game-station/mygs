#!/usr/bin/env python3
"""Run the private PipeWire graph tests with synthetic sources and no hardware."""

import json
from pathlib import Path
import subprocess
import tempfile


ROOT = Path(__file__).resolve().parents[1]


def executable(name, *args):
    # Cargo's artifact paths vary with the target directory and build layout.
    result = subprocess.run(
        ["cargo", *args, "--locked", "--message-format=json-render-diagnostics"],
        cwd=ROOT, check=True, stdout=subprocess.PIPE, text=True,
    )
    paths = [
        item["executable"]
        for item in map(json.loads, result.stdout.splitlines())
        if item["reason"] == "compiler-artifact" and item["target"]["name"] == name
        and item.get("executable")
    ]
    if len(paths) != 1:
        raise RuntimeError(f"expected one Cargo executable for {name}")
    return paths[0]


def main():
    worker = executable("capture-station", "build", "-p", "mygs-host", "--bin", "capture-station")
    graph = executable("owned_graph", "test", "-p", "mss-capture", "--test", "owned_graph", "--no-run")
    with tempfile.TemporaryDirectory(prefix="owned-graph-") as scratch:
        for directory in ("home", "runtime"):
            (Path(scratch) / directory).mkdir(mode=0o700)
        # The worker is resolved beside the test executable. Hide the desktop
        # runtime, network and physical devices even if the caller has access.
        subprocess.run([
            "bwrap", "--unshare-all", "--die-with-parent",
            "--ro-bind", "/", "/", "--dev", "/dev", "--proc", "/proc",
            "--tmpfs", "/run", "--bind", scratch, "/run/check",
            "--ro-bind", graph, "/run/check/graph",
            "--ro-bind", worker, "/run/check/capture-station",
            "--chdir", "/run/check", "--clearenv",
            "--setenv", "PATH", "/usr/bin:/bin",
            "--setenv", "HOME", "/run/check/home",
            "--setenv", "XDG_RUNTIME_DIR", "/run/check/runtime",
            "--setenv", "TMPDIR", "/run/check",
            "--", "/run/check/graph", "--ignored", "--test-threads=1",
        ], check=True, timeout=150)


if __name__ == "__main__":
    main()
