#!/usr/bin/env python3
"""Bounded active-media disconnect-grace regression; synthetic private fixture only.

No physical inputs/audio, personal games, modules or sysfs writes. The client is
run with a bounded --hold deadline, which ends playback and closes QUIC WITHOUT Action::Close.
Status connections must neither cancel the owner's grace nor turn peer EOF into a
capture failure. Results retain media byte counts, negotiated format and timing.
"""
import argparse
import array
import hashlib
import json
import math
import os
from pathlib import Path
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time

from client_keys import popen_with_keys, profile_keys

ROOT = Path(__file__).resolve().parents[1]
BINS = ROOT / 'target/debug'


def run(*args, timeout=20):
    return subprocess.run([str(a) for a in args], capture_output=True, text=True,
                          check=True, timeout=timeout)


def available_port():
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as udp:
        udp.bind(('127.0.0.1', 0))
        return udp.getsockname()[1]


def size(path):
    try:
        return path.stat().st_size
    except FileNotFoundError:
        return 0



def process_identity(pid):
    """Birth-ID check prevents treating a recycled PID as this fixture."""
    try:
        fields = Path(f'/proc/{pid}/stat').read_text().rpartition(')')[2].split()
        return {'pid': pid, 'birth_ticks': int(fields[19]), 'state': fields[0]}
    except (OSError, ValueError, IndexError):
        return None


def owned_fixture_pid(root_pid):
    todo, seen = [root_pid], set()
    while todo:
        pid = todo.pop()
        if pid in seen:
            continue
        seen.add(pid)
        assert len(seen) <= 256, 'unexpectedly large synthetic fixture process tree'
        try:
            args = Path(f'/proc/{pid}/cmdline').read_bytes().split(b'\0')
            if args and Path(os.fsdecode(args[0])).name == 'ffplay':
                return process_identity(pid)
            for task in Path(f'/proc/{pid}/task').glob('*'):
                try:
                    todo.extend(int(p) for p in (task / 'children').read_text().split())
                except OSError:
                    pass
        except OSError:
            pass
    raise RuntimeError('owned synthetic ffplay process was not found')


def observe_exit(identity, stop, evidence):
    while not stop.is_set():
        current = process_identity(identity['pid'])
        if current is None or current['birth_ticks'] != identity['birth_ticks'] or current['state'] == 'Z':
            evidence['exit_monotonic_s'] = time.monotonic()
            return
        stop.wait(.01)


def one_run(directory, options, index):
    directory.mkdir(mode=0o700)
    run(BINS / 'myhost', 'init', directory)
    path = directory / 'host.json'
    config = json.loads(path.read_text())
    config.update(bind=f'127.0.0.1:{available_port()}',
                  disconnect_grace_secs=options.grace,
                  capture_clock='common', audio_codec='opus',
                  presentation='private', compositor_binary=str(options.compositor),
                  local_audio_sink=None, fec_enabled=False)
    config['video'].update(width=320, height=180, fps=30, bitrate_kbps=1500,
                           codec='h264', container='mpeg_ts', encoder={'kind': options.encoder})
    config['games'] = [{
        'id': 'active-grace-fixture', 'name': 'Private synthetic active-grace fixture',
        'executable': '/usr/bin/ffplay', 'args': [
            '-hide_banner', '-loglevel', 'error', '-f', 'lavfi', '-i',
            'testsrc2=size=320x180:rate=30[out0];sine=frequency=440:sample_rate=48000[out1]'],
        'cwd': None, 'env': {}}]
    path.write_text(json.dumps(config))
    path.chmod(0o600)
    record = directory / 'recording'
    result = {'run': index, 'configured_grace_secs': options.grace,
              'fixture': 'private_ffplay_testsrc2_and_private_tone',
              'disconnect': 'client --hold deadline; QUIC close without Action::Close',
              'status_samples': [], 'pass': False,
              'binary_sha256': {name: hashlib.sha256(path.read_bytes()).hexdigest() for name, path in [('host', BINS / 'myhost'), ('client', BINS / 'myclient'), ('compositor', options.compositor)]}}
    host = None
    client = None
    start = None
    observer_stop, observed_exit = threading.Event(), {}
    observer = None
    with (directory / 'host.log').open('w+') as host_log, \
         (directory / 'client.stdout').open('w+') as client_out, \
         (directory / 'client.stderr').open('w+') as client_err:
        try:
            host = subprocess.Popen([str(BINS / 'myhost'), 'serve', str(directory)],
                                    stdout=host_log, stderr=host_log)
            prefix = [BINS / 'myclient', config['bind']]
            keys = profile_keys(directory)

            status_counter = 0

            def status():
                nonlocal status_counter
                status_counter += 1
                started = time.monotonic()
                # Separate host reply arrival from CLI QUIC endpoint.wait_idle;
                # the latter must not be mislabeled as a blocked host mutex.
                with (directory / f'status-{status_counter}.stdout').open('w+') as out, \
                     (directory / f'status-{status_counter}.stderr').open('w+') as err:
                    process = popen_with_keys([*prefix, 'status'], keys, stdout=out, stderr=err)
                    reply = None
                    reply_time = None
                    forced = False
                    try:
                        while time.monotonic() - started < (3 if client is None else 12):
                            out.flush()
                            text = Path(out.name).read_text()
                            assert len(text) <= 65536, 'oversized synthetic Status reply'
                            try:
                                reply = json.loads(text)
                                reply_time = time.monotonic()
                                break
                            except ValueError:
                                if process.poll() is not None:
                                    raise RuntimeError(f'Status exited without valid reply: {process.returncode}')
                            time.sleep(.005)
                        if reply is None:
                            raise RuntimeError('host Status JSON reply timed out')
                        try:
                            process.wait(timeout=3)
                        except subprocess.TimeoutExpired:
                            forced = True
                            process.kill()
                            process.wait(timeout=3)
                        finished = time.monotonic()
                        if start is not None:
                            result['status_samples'].append({
                                'started_after_disconnect_s': round(started - start, 6),
                                'completed_after_disconnect_s': round(reply_time - start, 6),
                                'cli_exited_after_disconnect_s': round(finished - start, 6),
                                'cli_idle_shutdown_forced': forced,
                                'running': reply.get('running'), 'media_state': reply.get('media_state'),
                                'session_error': reply.get('session_error')})
                        return reply
                    except Exception as error:
                        if start is not None:
                            result['status_samples'].append({'started_after_disconnect_s': round(started - start, 6), 'error_after_disconnect_s': round(time.monotonic() - start, 6), 'error': str(error)})
                        raise
                    finally:
                        if process.poll() is None:
                            process.kill()
                            process.wait(timeout=3)

            startup_deadline = time.monotonic() + 10
            for _ in range(50):
                try:
                    status()
                    break
                except (subprocess.SubprocessError, OSError, ValueError, RuntimeError):
                    if time.monotonic() > startup_deadline:
                        raise RuntimeError("host startup exceeded10seconds")
                    if host.poll() is not None:
                        raise RuntimeError('fixture host exited during startup')
                    time.sleep(.1)
            else:
                raise RuntimeError('fixture host did not become ready')
            client = popen_with_keys([*prefix, 'launch', 'active-grace-fixture',
                                       '--record', record, '--hold', str(math.ceil(options.active_seconds) + 1), '--codec', 'h264'],
                                      keys, stdout=client_out, stderr=client_err)
            wait_until = time.monotonic() + 20
            active_since = None
            while time.monotonic() < wait_until:
                if client.poll() is not None:
                    raise RuntimeError(f'streaming client exited early: {client.returncode}')
                if size(record / 'video.ts') > 10000 and size(record / 'audio.pcm') > 10000:
                    if active_since is None:
                        active_since = time.monotonic()
                    if time.monotonic() - active_since >= options.active_seconds:
                        break
                time.sleep(.02)
            else:
                raise RuntimeError('did not record both active media tracks')
            live = status()
            assert live.get('running') == 'active-grace-fixture', live
            assert live.get('media_state') == 'streaming', live
            result['active_before_disconnect_s'] = round(time.monotonic() - active_since, 6)
            result['owned_game'] = owned_fixture_pid(host.pid)
            result['cleanup_trace_env'] = {name: os.environ[name] for name in ['MYGS_CLEANUP_TRACE'] if name in os.environ}
            observer = threading.Thread(target=observe_exit, args=(result['owned_game'], observer_stop, observed_exit), daemon=True)
            observer.start()
            # Bound the disconnect instant without adding a test-only host hook:
            # bytes observed within20ms must have been produced before QUIC close.
            # Subtract50ms for observation scheduling; exit follows endpoint idle.
            last_growth = time.monotonic()
            previous_sizes = (size(record / 'video.ts'), size(record / 'audio.pcm'))
            finish_deadline = time.monotonic() + 12
            while client.poll() is None and time.monotonic() < finish_deadline:
                current_sizes = (size(record / 'video.ts'), size(record / 'audio.pcm'))
                if current_sizes != previous_sizes:
                    last_growth = time.monotonic()
                    previous_sizes = current_sizes
                time.sleep(.01)
            if client.poll() is None:
                raise RuntimeError('deadline client failed to close within12seconds')
            start = last_growth - .05
            result['disconnect_bracket_width_s'] = round(time.monotonic() - start, 6)
            result['client_exit_after_disconnect_s'] = round(time.monotonic() - start, 6)
            result['client_exit_code'] = client.returncode
            assert client.returncode == 0, ('client shutdown failed', client.returncode)
            result['video_bytes'] = size(record / 'video.ts')
            result['decoded_pcm_bytes'] = size(record / 'audio.pcm')
            result['negotiated_recording'] = json.loads((record / 'stream.json').read_text())
            assert result['negotiated_recording']['capture_clock'] == 'common'
            assert result['negotiated_recording']['audio_wire_codec'] == 'opus'
            pcm = array.array('h')
            pcm.frombytes((record / 'audio.pcm').read_bytes())
            if sys.byteorder != 'little':
                pcm.byteswap()
            result['pcm_rms'] = round(math.sqrt(sum(int(v) * int(v) for v in pcm) / max(1, len(pcm))), 3)
            assert result['pcm_rms'] > 50, 'private audio was silent'
            assert result['decoded_pcm_bytes'] / 192000 >= options.active_seconds, 'recording shorter than required active media'
            result['recorded_audio_duration_s'] = round(result['decoded_pcm_bytes'] / 192000, 6)
            # A failure racing disconnect often shows as None at the first query,
            # well before the five-second deadline. Query repeatedly throughout
            # grace; Status must not reconnect/renew the owning media attachment.
            deadline = start + options.grace + 8
            saw_early_running = False
            while time.monotonic() < deadline:
                reply = status()
                sample = result['status_samples'][-1]
                elapsed = sample['completed_after_disconnect_s']
                if reply.get('running') is None:
                    result['closed_observed_after_disconnect_s'] = elapsed
                    assert elapsed <= result['client_exit_after_disconnect_s'] + options.grace + 4, ('grace teardown/status stalled', sample)
                    assert elapsed >= options.grace - .2, ('game closed before grace', sample)
                    assert reply.get('session_error') is None, ('transport loss became session failure', sample)
                    break
                assert reply.get('running') == 'active-grace-fixture', reply
                if elapsed < options.grace - .5:
                    saw_early_running = True
                    assert not observed_exit, 'synthetic game exited while early Status still said running'
                time.sleep(.2)
            else:
                raise RuntimeError('game survived beyond bounded grace/teardown allowance')
            assert saw_early_running, 'game was not observed alive during grace'
            exit_deadline = time.monotonic() + 2.5
            while not observed_exit and time.monotonic() < exit_deadline:
                time.sleep(.01)
            assert observed_exit, 'game process remained beyond graceful teardown after session closed'
            result['game_exit_after_disconnect_s'] = round(observed_exit['exit_monotonic_s'] - start, 6)
            assert result['game_exit_after_disconnect_s'] >= options.grace - .2, 'actual game process exited before grace'
            assert result['game_exit_after_disconnect_s'] <= result['client_exit_after_disconnect_s'] + options.grace + 3, 'actual game process outlived bounded grace/teardown'
            result['pass'] = True
        except Exception as error:
            result['error'] = f'{type(error).__name__}: {error}'
        finally:
            if client is not None and client.poll() is None:
                client.send_signal(signal.SIGINT)
                try:
                    client.wait(timeout=12)
                except subprocess.TimeoutExpired:
                    client.kill()
                    client.wait(timeout=3)
            if host is not None and host.poll() is None:
                host.send_signal(signal.SIGINT)
                try:
                    host.wait(timeout=20)
                except subprocess.TimeoutExpired:
                    host.kill()
                    host.wait(timeout=3)
            observer_stop.set()
            if observer is not None:
                observer.join(timeout=1)
            if start is not None and observed_exit:
                result['game_exit_after_disconnect_s'] = round(observed_exit['exit_monotonic_s'] - start, 6)
            result['host_exit_code'] = host.returncode if host else None
            if start is not None:
                result['host_exit_after_disconnect_s'] = round(time.monotonic() - start, 6)
    cleanup = []
    for line in (directory / 'host.log').read_text(errors='replace').splitlines():
        if line.startswith('MYGS_CLEANUP '):
            event = json.loads(line.removeprefix('MYGS_CLEANUP '))
            if start is not None:
                event['after_disconnect_s'] = round(event['mono_ns'] / 1e9 - start, 6)
            cleanup.append(event)
    result['cleanup_boundaries'] = cleanup
    samples = [sample for sample in result['status_samples'] if 'completed_after_disconnect_s' in sample]
    result['status_idle_shutdowns_forced'] = sum(sample['cli_idle_shutdown_forced'] for sample in samples)
    result['max_status_reply_latency_s'] = round(max((sample['completed_after_disconnect_s'] - sample['started_after_disconnect_s'] for sample in samples), default=0), 6)
    if os.environ.get('MYGS_CLEANUP_TRACE') == '1' and not cleanup:
        result['pass'] = False
        result['error'] = 'cleanup trace requested but no instrumentation emitted; rebuild host binary'
    (directory / 'result.json').write_text(json.dumps(result, indent=2) + '\n')
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--repeats', type=int, default=3)
    parser.add_argument('--grace', type=int, default=5)
    parser.add_argument('--active-seconds', type=float, default=2)
    parser.add_argument('--encoder', choices=['nvenc', 'software'], default='nvenc')
    parser.add_argument('--compositor', type=Path,
                        default=ROOT / 'local/runtime/gamescope-pts/bin/streamscope')
    parser.add_argument('--output', type=Path)
    parser.add_argument('--check-native-feedback', action='store_true', help='also run hardware-free encrypted native feedback peer-close fixture')
    options = parser.parse_args()
    assert 1 <= options.repeats <= 10 and 3 <= options.grace <= 60
    assert .5 <= options.active_seconds <= 10
    assert options.compositor.is_file(), 'strict Common capture requires the reviewed private producer'
    directory = options.output or Path(tempfile.mkdtemp(prefix='mygs-active-grace-'))
    directory.mkdir(mode=0o700, parents=True, exist_ok=True)
    results = []
    native_check = None
    if options.check_native_feedback:
        checked = run('cargo', 'test', '--manifest-path', ROOT / 'Cargo.toml', '-p', 'mss-transport', '--test', 'native_hid', 'peer_connection_close', timeout=60)
        native_check = {'pass': True, 'scope': 'encrypted userspace peer-close classification only; no native controller', 'stdout': checked.stdout[-4000:]}
    for index in range(1, options.repeats + 1):
        result = one_run(directory / f'run-{index}', options, index)
        results.append(result)
        print(json.dumps({k: v for k, v in result.items() if k not in ['status_samples', 'negotiated_recording', 'cleanup_boundaries']}), flush=True)
    report = {'scope': 'synthetic active Common+Opus network disconnect grace; no physical controller',
              'timing_limits': 'Disconnect lies between the last observed media write minus50ms and client exit; own game birth-ID is polled every10ms. Status JSON availability and CLI endpoint shutdown are measured separately.',
              'default_grace_note': 'Host default remains 20 seconds; this fixture configures 5 unless overridden.',
              'all_passed': all(r['pass'] for r in results), 'native_feedback_transport': native_check, 'runs': results}
    (directory / 'report.json').write_text(json.dumps(report, indent=2) + '\n')
    print(f'Evidence: {directory / "report.json"}', flush=True)
    return 0 if report['all_passed'] else 1


if __name__ == '__main__':
    raise SystemExit(main())
