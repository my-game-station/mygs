"""Owner control socket client and test-game registration."""
import argparse
import fcntl
import ipaddress
import json
import os
from pathlib import Path
import shlex
import shutil
import socket
import subprocess
import sys
import tempfile

SCENE = "MyGS Test Scene"


def runtime_dir():
    return Path(os.environ.get("XDG_RUNTIME_DIR") or f"/run/user/{os.getuid()}")


def control(request):
    path = runtime_dir() / "mygs-host/control.sock"
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as sock:
        sock.settimeout(30)
        sock.connect(str(path))
        sock.sendall(json.dumps(request).encode() + b"\n")
        with sock.makefile("rb") as response:
            header = json.loads(response.readline(65536))
            length = header["length"]
            if not 0 < length <= 64 * 1024 * 1024:
                raise ValueError("Unexpected MyGS reply length")
            payload = response.read(length)
            if len(payload) != length:
                raise OSError("Incomplete MyGS reply")
            body = json.loads(payload)
    if header["status"] != 200 or body.get("ok", request["type"] in ("status", "group.status")) is not True:
        raise RuntimeError(body.get("message") or body.get("error") or "MyGS control request failed")
    return body


def registration_request(games, executable, cwd):
    matches = [row for row in games if row["game"]["name"] == SCENE]
    if len(matches) > 1 or any(row["game"]["platform"] != "native" for row in matches):
        raise ValueError(f"Resolve duplicate or non-native registrations for {SCENE}")
    request = {"type": "local.add", "name": SCENE, "platform": "native", "executable": executable,
               "cwd": cwd, "args": ["--fullscreen"]}
    if matches:
        request.update(type="local.update", gameId=matches[0]["gameId"])
    return request


def scene_id(request_host=control):
    request = registration_request(request_host({"type": "local.list"})["games"], "", "")
    if "gameId" not in request:
        raise ValueError(f"Register {SCENE} with tools/mygs-testgame/register.sh first")
    return request["gameId"]


def scene_sockets(runtime=None, temp=None):
    """MyGS runs each game with its guardian directory as XDG_RUNTIME_DIR."""
    return [Path(runtime or runtime_dir()) / "mygs-testgame.ctl",
            *sorted(Path(temp or tempfile.gettempdir()).glob("mygs-guard-*/mygs-testgame.ctl"))]


def quit_scene(temp=None):
    sent = False
    with socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM) as sock:
        sock.settimeout(1)
        for path in scene_sockets(temp=temp):
            try:
                sock.sendto(b"quit\n", str(path))
            except OSError:
                continue
            sent = True
    return sent


def checked_ssh(alias, argv, options=()):
    return ["ssh", "-o", "BatchMode=yes", "-o", "ConnectTimeout=10",
            "-o", "ServerAliveInterval=10", "-o", "ServerAliveCountMax=3",
            *[part for option in options for part in ("-o", option)],
            "--", alias, shlex.join(argv)]


def host_address(status):
    port = status.get("port")
    if type(port) is not int or not 0 < port < 65536:
        return None
    try:
        address = ipaddress.ip_address(status.get("address"))
    except ValueError:
        return None
    if address.is_unspecified or address.is_loopback:
        return None
    return f"[{address}]:{port}" if address.version == 6 else f"{address}:{port}"


class RemoteHost:
    def __init__(self, alias, options):
        self.alias = alias
        self.options = options
        # Run the same socket client on the other machine without a checkout there.
        self.script = Path(__file__).read_text()

    def run(self, operation, *args, timeout=45, **kwargs):
        command = checked_ssh(self.alias, ["python3", "-c", self.script, operation, *args], self.options)
        command.insert(1, "-T")
        if "input" not in kwargs and "stdin" not in kwargs:
            kwargs["stdin"] = subprocess.DEVNULL
        try:
            return subprocess.run(command, check=True, timeout=timeout, **kwargs)
        except subprocess.CalledProcessError as error:
            raise RuntimeError(f"{operation} on {self.alias} exited {error.returncode}") from None
        except subprocess.TimeoutExpired:
            raise RuntimeError(f"{operation} on {self.alias} timed out after {timeout} seconds") from None

    def control(self, request):
        return json.loads(self.run("--control", input=json.dumps(request).encode() + b"\n",
                                   stdout=subprocess.PIPE).stdout)

    def quit_scene(self):
        return json.loads(self.run("--quit-scene", stdout=subprocess.PIPE).stdout)

    def log_start(self, path):
        return self.run("--log-start", path, stdout=subprocess.PIPE).stdout.decode().strip()

    def collect_log(self, path, start, output):
        with output.open("wb") as out:
            self.run("--log-end", path, start, stdout=out)

    def gpu_command(self, duration):
        script = """if command -v intel_gpu_top >/dev/null 2>&1; then
    timeout --signal=INT --kill-after=5 "$1" intel_gpu_top -J -s 1000 -o - &
    sampler=$!
    trap 'kill -INT "$sampler" 2>/dev/null; wait "$sampler"' EXIT
    read -r unused || :
else
    echo 'intel_gpu_top unavailable'
fi
"""
        return checked_ssh(self.alias, ["sh", "-c", script, "stream-matrix", str(duration + 190)],
                           self.options)

    def machine(self):
        # Two aliases or SSH users can point at the same running Linux system.
        return self.run("--machine", stdout=subprocess.PIPE).stdout.strip()


def register_scene(binary, *, upload=None, upload_size=None, unregister=False):
    # Serialize changes among register.sh callers on the host.
    with (runtime_dir() / "mygs-testgame-register.lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        request = registration_request(control({"type": "local.list"})["games"], str(binary), str(binary.parent))
        if unregister:
            if "gameId" in request:
                control({"type": "local.remove", "gameId": request["gameId"]})
            binary.unlink(missing_ok=True)
            return
        if upload is not None:
            binary.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
            with tempfile.NamedTemporaryFile(dir=binary.parent, delete=False) as staging:
                staged = Path(staging.name)
                try:
                    shutil.copyfileobj(upload, staging)
                    staging.flush()
                    if not upload_size or staging.tell() != upload_size:
                        raise ValueError("The test scene upload is incomplete or empty")
                    staged.chmod(0o700)
                    staged.replace(binary)
                finally:
                    staged.unlink(missing_ok=True)
        print(control(request)["gameId"])


def host_log(operation, path, start=None):
    path = Path(path).expanduser()
    try:
        with path.open("rb") as log:
            stat = os.fstat(log.fileno())
            identity = f"{stat.st_dev}:{stat.st_ino}"
            if operation == "--log-start":
                print(f"{identity}:{stat.st_size}")
                return
            old_identity, _, offset = start.rpartition(":")
            if old_identity == identity and int(offset) <= stat.st_size:
                log.seek(int(offset))
            shutil.copyfileobj(log, sys.stdout.buffer)
    except FileNotFoundError:
        if operation == "--log-start":
            print("missing")


def remote_operation(operation, *args):
    if operation == "--control":
        print(json.dumps(control(json.loads(sys.stdin.buffer.readline()))))
    elif operation == "--quit-scene":
        print(json.dumps(quit_scene(temp="/tmp")))
    elif operation in ("--log-start", "--log-end"):
        host_log(operation, *args)
    elif operation == "--machine":
        print(Path("/proc/sys/kernel/random/boot_id").read_text().strip())
    elif operation in ("--receive-scene", "--remove-scene"):
        binary = Path.home() / ".local/share/mygs-testgame/mygs-testgame"
        if operation == "--remove-scene":
            register_scene(binary, unregister=True)
        else:
            register_scene(binary, upload=sys.stdin.buffer, upload_size=int(args[0]))


def main():
    if len(sys.argv) > 1 and sys.argv[1] in ("--control", "--quit-scene", "--log-start", "--log-end",
                                           "--machine", "--receive-scene", "--remove-scene"):
        remote_operation(*sys.argv[1:])
        return
    cli = argparse.ArgumentParser(description=__doc__)
    source = cli.add_mutually_exclusive_group()
    source.add_argument("binary", type=Path, nargs="?")
    source.add_argument("--build-from", type=Path, help=argparse.SUPPRESS)
    cli.add_argument("--host-ssh", metavar="ALIAS", help="register on the SSH host")
    cli.add_argument("--ssh-option", action="append", default=[], metavar="NAME=VALUE",
                     help="ssh -o option for the host (repeatable)")
    cli.add_argument("--unregister", action="store_true", help="remove the remote entry and binary")
    args = cli.parse_args()
    remote = RemoteHost(args.host_ssh, args.ssh_option) if args.host_ssh else None
    if args.unregister:
        if not remote:
            cli.error("--unregister requires --host-ssh")
        remote.run("--remove-scene")
        return
    if args.build_from:
        here = args.build_from
        # A program that limits how many builds run at once, when there is one.
        gate = [os.environ["MYGS_BUILD_SLOT"]] if os.environ.get("MYGS_BUILD_SLOT") else []
        subprocess.run(["timeout", "1800", *gate, "cargo", "build", "--release", "--locked",
                        "--manifest-path", str(here / "Cargo.toml"), "--target-dir", str(here / "target")],
                       check=True)
        args.binary = here / "target/release/mygs-testgame"
    if not args.binary:
        cli.error("a built test scene binary is required")
    binary = args.binary.resolve(strict=True)
    if remote:
        with binary.open("rb") as source_file:
            size = os.fstat(source_file.fileno()).st_size
            remote.run("--receive-scene", str(size), stdin=source_file, timeout=180)
    else:
        register_scene(binary)


if __name__ == "__main__":
    try:
        main()
    except (KeyError, ValueError, OSError, RuntimeError, subprocess.SubprocessError) as error:
        sys.exit(f"Host operation failed: {error}")
