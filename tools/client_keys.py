#!/usr/bin/env python3
"""The keys `myclient` reads on stdin (never argv or a file): the certificate it pins and this
device's key, as `client_keys::Keys` JSON. Nothing here prints a key.

- `control_keys(peer)`: from this device's control socket (`group.device-key`, and
  `group.peer` for another member; without a peer the client connects to this device itself).
- `profile_keys(profile)`: a smoke's own throwaway host profile, which the client connects to
  as that host's own device.
- `python3 client_keys.py exec [--peer ID] -- myclient ...`: fetch the keys, put them on
  stdin and exec the client, so the process keeps the client's pid.
"""
import argparse
import json
import os
from pathlib import Path
import socket
import sys


def control(request):
    runtime = Path(os.environ.get("XDG_RUNTIME_DIR") or f"/run/user/{os.getuid()}")
    path = runtime / "mygs-host/control.sock"
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as sock:
        sock.settimeout(30)
        sock.connect(str(path))
        sock.sendall(json.dumps(request).encode() + b"\n")
        with sock.makefile("rb") as response:
            header = json.loads(response.readline(65536))
            length = header["length"]
            if not 0 < length <= 1024 * 1024:
                raise ValueError("Unexpected control reply length")
            body = json.loads(response.read(length))
    if header["status"] != 200 or body.get("ok") is False:
        # The code only: a reply never carries a key when it fails.
        raise RuntimeError(f"{request['type']} failed: {body.get('error') or header['status']}")
    return body


def keys(certificate_hex, identity):
    return json.dumps({"certificate": certificate_hex,
                       "identity": {"certificate": identity["certificate"], "key": identity["key"]}}).encode()


def control_keys(peer=None, request=control):
    me = request({"type": "group.device-key"})
    certificate = me["certificate"] if peer is None else request({"type": "group.peer", "device": peer})["certificate"]
    return keys(certificate, me)


def profile_keys(profile):
    stored = json.loads((Path(profile) / "identity" / "identity.json").read_text())
    identity = {"certificate": bytes(stored["certificate"]).hex(), "key": bytes(stored["private_key"]).hex()}
    return keys(identity["certificate"], identity)


def popen_with_keys(argv, data, **kwargs):
    """`subprocess.Popen` of a client that reads `data` (the keys) on stdin."""
    import subprocess
    process = subprocess.Popen([str(part) for part in argv], stdin=subprocess.PIPE, **kwargs)
    process.stdin.write(data)
    process.stdin.close()
    return process


def exec_with_keys(data, argv):
    read, write = os.pipe()
    os.write(write, data)  # far below a pipe's buffer
    os.close(write)
    os.dup2(read, 0)
    os.close(read)
    os.execvp(argv[0], argv)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("operation", choices=["exec"])
    parser.add_argument("--peer", help="device id of the member the client connects to")
    parser.add_argument("argv", nargs="+")
    args = parser.parse_args()
    exec_with_keys(control_keys(args.peer), args.argv)


if __name__ == "__main__":
    try:
        main()
    except (KeyError, ValueError, OSError, RuntimeError) as error:
        sys.exit(f"client keys: {error}")
