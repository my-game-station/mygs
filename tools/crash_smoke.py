#!/usr/bin/env python3
"""Bounded synthetic integrated host crash tests; never starts a personal game.

Requires built myhost bins, gamescope, private PipeWire/WirePlumber, and an
available selected encoder. Only signals this test's child handles and pidfds.
"""
import argparse
import ctypes
import json
import os
from pathlib import Path
import signal
import socket
import subprocess
import tempfile
import time

from client_keys import popen_with_keys, profile_keys

ROOT = Path(__file__).resolve().parents[1]
BINS = ROOT / 'target/debug'

def stat(pid):
    try:
        text = Path(f'/proc/{pid}/stat').read_text()
        fields = text.rsplit(')', 1)[1].split()
        return {'pid': pid, 'parent': int(fields[1]), 'birth': int(fields[19]), 'state': fields[0]}
    except (OSError, ValueError, IndexError):
        return None

def children(pid):
    all_processes = [stat(int(p.name)) for p in Path('/proc').iterdir() if p.name.isdigit()]
    owned = {pid}
    result = []
    while True:
        new = [p for p in all_processes if p and p['parent'] in owned and p['pid'] not in owned]
        if not new:
            return result
        result.extend(new)
        owned.update(p['pid'] for p in new)

def command(pid):
    try:
        return Path(f'/proc/{pid}/cmdline').read_bytes().split(b'\0')[:-1]
    except OSError:
        return []

def wait_for(predicate, seconds, label):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        value = predicate()
        if value:
            return value
        time.sleep(.03)
    raise RuntimeError(f'timed out: {label}')

def run(*args, timeout=35, input=None):
    return subprocess.run([str(a) for a in args], capture_output=True, text=True, check=True, timeout=timeout, input=input)

def signal_fd(fd, sig):
    try:
        signal.pidfd_send_signal(fd, sig)
    except ProcessLookupError:
        pass

def fixture(mode, encoder):
    with tempfile.TemporaryDirectory(prefix='mygs-crash-smoke-') as folder:
        folder = Path(folder)
        run(BINS / 'myhost', 'init', folder)
        config = json.loads((folder / 'host.json').read_text())
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as sock:
            sock.bind(('127.0.0.1', 0))
            port = sock.getsockname()[1]
        config['bind'] = f'127.0.0.1:{port}'
        config['disconnect_grace_secs'] = 30
        config['video'].update(width=320, height=180, fps=30, bitrate_kbps=1500, encoder={'kind': encoder})
        config['games'] = [{'id': 'fixture', 'name': 'Synthetic crash fixture', 'executable': '/usr/bin/ffplay',
                            'args': ['-hide_banner', '-loglevel', 'error', '-f', 'lavfi', '-i', 'testsrc2=size=320x180:rate=30'],
                            'cwd': None, 'env': {}}]
        (folder / 'host.json').write_text(json.dumps(config))
        os.chmod(folder / 'host.json', 0o600)
        log = open(folder / 'host.log', 'w+')
        client_log = open(folder / 'client.log', 'w+')
        frontend = subprocess.Popen([BINS / 'myhost', 'serve', folder], stdout=log, stderr=log)
        client = None
        handles = []
        guardian_pid = None
        resource = None
        def client_command(*args):
            return run(BINS / 'myclient', f'127.0.0.1:{port}', *args, timeout=3, input=profile_keys(folder).decode())
        def ready():
            try:
                return json.loads(client_command('status').stdout)
            except (subprocess.SubprocessError, OSError, ValueError):
                return None
        try:
            wait_for(ready, 8, 'QUIC host ready')
            client = popen_with_keys([BINS / 'myclient', f'127.0.0.1:{port}',
                                       'launch', 'fixture', '--record', folder / 'record', '--hold', '60'], profile_keys(folder), stdout=client_log, stderr=client_log)
            video = folder / 'record/video.ts'
            audio = folder / 'record/audio.pcm'
            wait_for(lambda: video.exists() and audio.exists() and video.stat().st_size > 10000 and audio.stat().st_size > 10000,
                     35, 'real encoded private video and audio')
            owned = children(frontend.pid)
            guardian = next(p for p in owned if b'--monitor-fd' in command(p['pid']))
            guardian_pid = guardian['pid']
            argv = command(guardian_pid)
            resource = Path(os.fsdecode(argv[argv.index(b'--resource-root') + 1]))
            worker = next(p for p in owned if len(command(p['pid'])) >= 3 and command(p['pid'])[1] == b'worker')
            pipewire = [p for p in owned if command(p['pid']) and Path(os.fsdecode(command(p['pid'])[0])).name == 'pipewire']
            gamescope = [p for p in owned if command(p['pid']) and Path(os.fsdecode(command(p['pid'])[0])).name in ('streamscope', 'gamescope')]
            assert pipewire and gamescope, 'real audio/compositor were not running'
            native = list(resource.glob('mygs-audio-*/pulse/native'))
            assert native and all(p.is_socket() for p in native), 'private Pulse native socket missing'
            assert all(len(os.fsencode(p)) < 108 for p in native), 'Unix socket path overflow'
            # PID handles bind each cleanup target to its actual kernel identity.
            for process in [stat(frontend.pid), *owned]:
                if process:
                    try:
                        fd = os.pidfd_open(process['pid'])
                    except ProcessLookupError:
                        continue
                    if stat(process['pid']) and stat(process['pid'])['birth'] == process['birth']:
                        handles.append((process, fd))
                    else:
                        os.close(fd)
            target = frontend.pid if mode == 'frontend' else worker['pid']
            target_fd = next(fd for process, fd in handles if process['pid'] == target)
            begin = time.monotonic()
            signal_fd(target_fd, signal.SIGKILL)
            frontend.wait(timeout=8)
            def cleaned():
                # Test process is itself a subreaper, so the orphan guardian can
                # be reaped rather than leaving a test-created zombie under PID1.
                if mode == 'frontend':
                    try:
                        os.waitpid(guardian_pid, os.WNOHANG)
                    except ChildProcessError:
                        pass
                remaining = [p for p, _ in handles if (current := stat(p['pid'])) and current['birth'] == p['birth']]
                return not remaining and not resource.exists()
            wait_for(cleaned, 7, 'owned tree reaped and resource root removed')
            print(f'PASS {mode} SIGKILL: {len(handles)} owned processes gone; private socket path {len(os.fsencode(native[0]))} bytes; '
                  f'{video.stat().st_size} video/{audio.stat().st_size} PCM bytes; cleanup {time.monotonic()-begin:.2f}s')
        except Exception:
            log.flush(); log.seek(0); print(log.read())
            client_log.flush(); client_log.seek(0); print(client_log.read())
            raise
        finally:
            if client and client.poll() is None:
                client.terminate()
                try:
                    client.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    client.kill(); client.wait()
            if frontend.poll() is None:
                frontend.send_signal(signal.SIGINT)
                try:
                    frontend.wait(timeout=8)
                except subprocess.TimeoutExpired:
                    frontend.kill(); frontend.wait()
            # Failure recovery is still scoped to saved pidfds, never names/PID reuse.
            for _, fd in handles:
                signal_fd(fd, signal.SIGKILL)
                os.close(fd)
            if guardian_pid:
                try:
                    os.waitpid(guardian_pid, os.WNOHANG)
                except ChildProcessError:
                    pass
            log.close(); client_log.close()

def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--encoder', choices=['nvenc', 'vaapi', 'software'], default='nvenc')
    options = parser.parse_args()
    # Adopt only this test's orphan guardian; no effect on unrelated processes.
    assert ctypes.CDLL(None, use_errno=True).prctl(36, 1, 0, 0, 0) == 0, 'enable test subreaper'
    fixture('frontend', options.encoder)
    fixture('worker', options.encoder)

if __name__ == '__main__':
    main()
