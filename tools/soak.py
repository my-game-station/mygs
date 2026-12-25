#!/usr/bin/env python3
"""Repeat bounded synthetic streaming scenarios, retaining logs and leak evidence.

No personal games/devices, external hosts, or physical audio output are used.

--drops: watch a stream the owner started (real size and bitrate, for example the test
scene from tools/mygs-testgame) for --minutes, then report drops per hour by cause from the
host's incident list (<streaming profile>/incidents.json). It starts nothing itself.
"""
import argparse, datetime, hashlib, json, os, pathlib, re, signal, subprocess, sys, time
from zoneinfo import ZoneInfo
ROOT=pathlib.Path(__file__).resolve().parents[1]
PRODUCER=ROOT/'local/runtime/gamescope-pts/bin/gamescope-mygs'
COMMON=['--capture-clock','common','--compositor',str(PRODUCER)]
SCENARIOS=[
 ('nvenc-h264-opus',['--encoder','nvenc',*COMMON]),
 ('nvenc-h264-loss-fec',['--encoder','nvenc','--loss','0.01','--jitter-ms','10','--fec',*COMMON]),
 ('intel-hevc-opus',['--encoder','vaapi','--vaapi-device','/dev/dri/renderD129','--codec','hevc',*COMMON]),
 ('software-av1-loss',['--encoder','software','--codec','av1','--loss','0.01','--jitter-ms','10']),
]

def digest(path):
    h=hashlib.sha256()
    with path.open('rb') as stream:
        while chunk:=stream.read(1024*1024):h.update(chunk)
    return h.hexdigest()

def read_incidents(profile):
    path=pathlib.Path(profile)/'incidents.json'
    return json.loads(path.read_text()) if path.is_file() else None

def drops_per_hour(first,last,seconds):
    """Incidents and dropped frames by cause between two summaries of one session, per hour."""
    if first is not None and first.get('started_unix_ms')!=last.get('started_unix_ms'):
        raise RuntimeError('the stream restarted during the soak; start it again')
    before=lambda key:(first or {}).get(key) or {}
    delta=lambda key:{cause:count-before(key).get(cause,0) for cause,count in (last.get(key) or {}).items()}
    hours=max(seconds,1)/3600
    incidents=delta('incidents_by_cause')
    return {'minutes':round(seconds/60,1),'receiver_reports':last.get('reports',0)-(first or {}).get('reports',0),
            'missing_reports':last.get('missing_reports',0)-(first or {}).get('missing_reports',0),
            'incidents_by_cause':incidents,'frames_by_cause':delta('frames_by_cause'),
            'incidents_per_hour_by_cause':{cause:round(count/hours,1) for cause,count in incidents.items()},
            'incidents_per_hour':round(sum(incidents.values())/hours,1)}

def drop_soak(options):
    first=read_incidents(options.profile)
    start=time.monotonic(); end=start+options.minutes*60
    while time.monotonic()<end:time.sleep(min(30,max(0,end-time.monotonic())))
    # The host writes at most every 10 s.
    time.sleep(12)
    last=read_incidents(options.profile)
    if last is None:raise RuntimeError('no incidents.json: is a stream running on this host?')
    row=drops_per_hour(first,last,time.monotonic()-start)
    if row['receiver_reports']==0:row['note']='The receiver sent no drop reports (an older receiver, or not on this host).'
    options.output.mkdir(parents=True,exist_ok=True)
    out=options.output/f'drops-{datetime.datetime.now().strftime("%Y%m%d-%H%M%S")}.json'
    out.write_text(json.dumps(row,indent=2)+'\n')
    print(json.dumps(row),flush=True)

def main():
    p=argparse.ArgumentParser()
    p.add_argument('--drops',action='store_true',help='report drops per hour by cause for a running stream')
    p.add_argument('--profile',type=pathlib.Path,help='streaming profile directory holding incidents.json')
    p.add_argument('--minutes',type=float,default=45)
    p.add_argument('--cycles',type=int,default=4)
    p.add_argument('--until',help='ISO8601 deadline with timezone; repeat until that time')
    p.add_argument('--output',type=pathlib.Path,default=ROOT/'local/verification/soak')
    options=p.parse_args()
    if options.drops:
        if options.profile is None:p.error('--drops needs --profile')
        if not 1<=options.minutes<=240:p.error('minutes must be 1 to 240 (30 to 60 for a soak)')
        return drop_soak(options)
    if options.cycles<1:p.error('cycles must be positive')
    deadline=datetime.datetime.fromisoformat(options.until) if options.until else None
    if deadline is not None and deadline.tzinfo is None:p.error('--until requires a timezone offset')
    if not PRODUCER.is_file():p.error('build the private clocked producer before this matrix')
    options.output.mkdir(parents=True,exist_ok=True)
    measured={'myhost':ROOT/'target/debug/myhost','myclient':ROOT/'target/debug/myclient',
              'myguardian':ROOT/'target/debug/myguardian','myinputv-guard':ROOT/'target/debug/myinputv-guard',
              'capture-station':ROOT/'target/debug/capture-station',
              'compositor-wrapper':PRODUCER,'compositor':PRODUCER.with_name('streamscope'),
              'compositor-reaper':PRODUCER.with_name('gamescopereaper')}
    results=[]; index=0
    try:
        while (datetime.datetime.now(datetime.timezone.utc)<deadline if deadline else index<options.cycles):
            name,args=SCENARIOS[index%len(SCENARIOS)]
            hashes={name:digest(path) for name,path in measured.items()}
            logpath=options.output/f'{index:05d}-{name}.log'
            start=time.monotonic()
            with logpath.open('wb') as log:
                child=subprocess.Popen([sys.executable,str(ROOT/'tools/network_smoke.py'),*args],stdout=log,stderr=subprocess.STDOUT,start_new_session=True)
                try:code=child.wait(timeout=120)
                except (subprocess.TimeoutExpired,KeyboardInterrupt):
                    # Give the fixture's finally block time to stop its own host.
                    os.killpg(child.pid,signal.SIGINT)
                    try:child.wait(timeout=25)
                    except subprocess.TimeoutExpired:os.killpg(child.pid,signal.SIGKILL);child.wait()
                    raise
            text=logpath.read_text(errors='replace')
            frame=re.search(r'Video independently decoded: (\d+)',text)
            repaired=re.search(r'fec_recovered_units=(\d+)',text)
            cleanup_line=re.search(r'Fixture cleanup evidence: (.+)',text)
            cleanup=json.loads(cleanup_line[1]) if cleanup_line else None
            if cleanup is None:raise RuntimeError(f'fixture did not report cleanup ownership: {logpath}')
            leaks=cleanup['remaining_processes']
            roots=cleanup['remaining_roots']
            changed=[name for name,sha in hashes.items() if digest(measured[name])!=sha]
            row={'cycle':index,'scenario':name,'at':datetime.datetime.now(ZoneInfo('Asia/Kuala_Lumpur')).isoformat(),
                 'exit_code':code,'elapsed_seconds':round(time.monotonic()-start,3),
                 'decoded_frames':int(frame[1]) if frame else None,'fec_recovered_units':int(repaired[1]) if repaired else 0,
                 'fixture_process_leaks':leaks,'resource_root_leaks':roots,'owned_cleanup':cleanup,'binaries_changed':changed,'sha256':hashes,'log':str(logpath)}
            results.append(row)
            with (options.output/'results.jsonl').open('a') as out:out.write(json.dumps(row)+'\n')
            print(json.dumps(row),flush=True)
            if code!=0 or leaks or roots or changed:raise RuntimeError(f'soak cycle failed or evidence invalid: {logpath}')
            index+=1
    finally:
        summary={'completed_cycles':len(results),'passed_cycles':sum(r['exit_code']==0 and not r['fixture_process_leaks'] and not r['resource_root_leaks'] and not r['binaries_changed'] for r in results),
                 'scenarios':[r['scenario'] for r in results],'logs':str(options.output),'note':'Synthetic loopback correctness/leak evidence; no physical controller, Wi-Fi, latency or complete game-compatibility claim.'}
        (options.output/'summary.json').write_text(json.dumps(summary,indent=2)+'\n')
        print(json.dumps(summary),flush=True)
if __name__=='__main__':main()
