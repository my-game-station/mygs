#!/usr/bin/env python3
"""Prove IPC attach/detach using an owned, unauthenticated pinned core fixture.

Arguments: helper, disposable managed runtime root, disposable managed HOME.
Never point the fixture at an owner's Steam installation or HOME.
"""
import json
import os
import pathlib
import select
import signal
import subprocess
import sys

helper, root, home = (pathlib.Path(argument).resolve() for argument in sys.argv[1:4])
assert root.is_relative_to(pathlib.Path('/tmp')) and home.is_relative_to(pathlib.Path('/tmp'))
pid_file = home / '.steam/steam.pid'
if pid_file.exists():
    stale_pid = int(pid_file.read_text().strip())
    assert not pathlib.Path(f'/proc/{stale_pid}').exists(), 'The fixture must have no live owner'
    pid_file.unlink()
owner_command = [str(helper), '--runtime-root', str(root), '--home', str(home)]
attach_command = [str(helper), '--attach-existing', '--runtime-root', str(root), '--home', str(home)]
environment = dict(os.environ, HOME=str(home), XDG_DATA_HOME=str(home / '.local/share'), XDG_CONFIG_HOME=str(home / '.config'))
for name in ['MYGS_STEAM_CORE_BOOTSTRAPPED', 'LD_PRELOAD']:
    environment.pop(name, None)

def request(process, name, operation, payload=None):
    process.stdin.write(json.dumps({'id': name, 'operation': operation, 'payload': payload or {}}) + '\n')
    process.stdin.flush()
    if not select.select([process.stdout], [], [], 20)[0]:
        raise AssertionError('Native fixture response timed out')
    reply = json.loads(process.stdout.readline())
    assert reply['id'] == name, reply
    return reply

owner = subprocess.Popen(owner_command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
attached = None
try:
    status = request(owner, 'owner-status', 'status')['result']
    assert status['ready'] and not status['authenticated'] and not status['attached']
    recorded_pid = (home / '.steam/steam.pid').read_text()
    attached = subprocess.Popen(attach_command, env=environment, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    status = request(attached, 'attached-status', 'status')['result']
    assert status['ready'] and status['attached'] and not status['authenticated'] and status['steam_id'] is None
    assert status['client_pid'] == owner.pid and attached.pid != owner.pid
    for operation in ['login', 'logoff']:
        reply = request(attached, operation, operation, {'refreshToken': 'never-use-this-probe'})
        assert not reply['ok'] and reply['error'] == 'attached_client_auth_owned_by_steam', reply
    binding = {'appId': 123, 'steamId': '76561198000000000', 'home': str(home), 'contentPath': str(home),
               'platform': 'linux_native', 'compatDataPath': None, 'backend': 'hybrid'}
    for operation, extra in [('cloud.status', {}), ('cloud.sync', {'direction': 'download'}),
                             ('cloud.sync', {'direction': 'upload'}), ('cloud.resolve', {'choice': 'remote'})]:
        reply = request(attached, operation, operation, {**binding, **extra})
        assert reply['ok'] and reply['result'] == {'state': 'unavailable', 'reason': 'account_unavailable'}, reply
    reply = request(attached, 'wrong-backend', 'cloud.status', {**binding, 'backend': 'standalone'})
    assert reply['result'] == {'state': 'unavailable', 'reason': 'backend_mismatch'}, reply
    request(attached, 'detach', 'quit')
    output, error = attached.communicate(timeout=15)
    assert attached.returncode == 0 and 'never-use-this-probe' not in output + error
    assert owner.poll() is None and (home / '.steam/steam.pid').read_text() == recorded_pid
    assert request(owner, 'owner-still-ready', 'status')['result']['ready']
    attached = subprocess.Popen(attach_command, env=environment, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    assert request(attached, 'signal-status', 'status')['result']['attached']
    attached.send_signal(signal.SIGTERM)
    attached.communicate(timeout=15)
    # Valve's IPC stub may terminate with the conventional SIGTERM status before managed cleanup.
    assert attached.returncode in (0, -signal.SIGTERM, 128 + signal.SIGTERM), ('attach signal exit', attached.returncode)
    assert request(owner, 'owner-after-signal', 'status')['result']['ready']
    attached = subprocess.Popen(attach_command, env=environment, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    assert request(attached, 'replacement-status', 'status')['result']['attached']
    request(owner, 'owner-quit', 'quit')
    owner.communicate(timeout=15)
    reply = request(attached, 'owner-gone', 'status')
    assert not reply['ok'] and reply['error'] == 'official_client_replaced', reply
    request(attached, 'detach-after-owner', 'quit')
    attached.communicate(timeout=15)
    # The native stub can exit nonzero once its owner disappears. The refusal and bounded exit are the contract.
    assert attached.returncode is not None
    assert owner.returncode == 0, ('owned fixture exit', owner.returncode)
    assert not (home / '.steam/steam.pid').exists(), 'Owned fixture did not clear its PID file'
finally:
    for process in [attached, owner]:
        if process is not None and process.poll() is None:
            process.terminate()
            try:
                process.communicate(timeout=10)
            except subprocess.TimeoutExpired:
                process.kill()
                process.communicate(timeout=5)
print('Genuine pinned-core IPC attach, auth refusal, Cloud refusal, backend isolation, owner survival, SIGTERM, and owner-loss checks passed without login.')
