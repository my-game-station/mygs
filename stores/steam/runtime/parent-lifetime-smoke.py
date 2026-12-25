#!/usr/bin/env python3
"""Unauthenticated owned-fixture proof: creator process loss cancels even with stdin held open."""
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import time

helper, root, home = (Path(value).resolve() for value in sys.argv[1:4])
assert root.is_relative_to(Path('/tmp')) and home.is_relative_to(Path('/tmp'))
with tempfile.TemporaryDirectory(prefix='mygs-core-parent-proof-') as temporary:
    record = Path(temporary) / 'owned.json'
    proxy = r'''import json,os,subprocess,sys
from pathlib import Path
helper,root,home,record=sys.argv[1:]
core=subprocess.Popen([helper,'--runtime-root',root,'--home',home],stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=subprocess.DEVNULL,text=True)
core.stdin.write(json.dumps({'id':'ready','operation':'status','payload':{}})+'\n');core.stdin.flush()
reply=json.loads(core.stdout.readline())
if not reply.get('result',{}).get('ready'):raise SystemExit('owned core did not become ready')
holder=subprocess.Popen(['/bin/sleep','15'],pass_fds=(core.stdin.fileno(),),stdin=subprocess.DEVNULL,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
Path(record).write_text(json.dumps({'core':core.pid,'holder':holder.pid}))
os._exit(0)
'''
    spawned = subprocess.run([sys.executable, '-c', proxy, str(helper), str(root), str(home), str(record)], capture_output=True, text=True, timeout=25)
    assert spawned.returncode == 0, spawned.stderr
    owned = json.loads(record.read_text())
    def alive(pid):
        try:return Path(f'/proc/{pid}/stat').read_text().rsplit(') ',1)[1].split()[0] not in ('Z','X')
        except FileNotFoundError:return False
    handles = {name: os.pidfd_open(pid) for name,pid in owned.items() if alive(pid)}
    try:
        deadline = time.monotonic() + 8
        while alive(owned['core']) and time.monotonic() < deadline:time.sleep(.01)
        assert not alive(owned['core']), 'Core survived loss of its creator while stdin remained open'
        assert not (home / '.steam/steam.pid').exists(), 'Graceful core cleanup did not finish'
        assert alive(owned['holder']), 'The separate fixture stdin holder was terminated'
    finally:
        for handle in handles.values():
            try:signal.pidfd_send_signal(handle,signal.SIGTERM)
            except ProcessLookupError:pass
            os.close(handle)
print('Creator-process loss stops the unauthenticated core with stdin still open; unrelated fixture holder survives.')
