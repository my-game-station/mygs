#!/usr/bin/env python3
"""One continuous synthetic Common session with real fake-sink playback and RSS evidence.

Uses only owned child processes/private media; no physical outputs or personal data.
RSS is observational evidence, not a universal driver/GPU memory bound.
"""
import argparse, datetime, json, os, pathlib, signal, subprocess, sys, time
from crash_smoke import children, command
ROOT=pathlib.Path(__file__).resolve().parents[1]

def main():
    parser=argparse.ArgumentParser()
    parser.add_argument('--duration',type=int,default=600)
    parser.add_argument('--sessions',type=int,default=1)
    parser.add_argument('--recording',action='store_true',help='Record/decode samples instead of live fake-sink output')
    parser.add_argument('--output',type=pathlib.Path,required=True)
    options=parser.parse_args()
    if not 5<=options.duration<=7200:parser.error('duration must be5..7200 seconds')
    if not 1<=options.sessions<=128:parser.error('sessions must be1..128')
    if options.output.exists():parser.error('choose a new evidence output directory')
    options.output.mkdir(parents=True)
    producer=ROOT/'local/runtime/gamescope-pts/bin/gamescope-mygs'
    start=time.monotonic();samples=[]
    with (options.output/'network.log').open('wb') as log:
        playback=[] if options.recording else ['--headless-playback']
        child=subprocess.Popen([sys.executable,str(ROOT/'tools/network_smoke.py'),
            '--duration',str(options.duration),'--sessions',str(options.sessions),*playback,'--capture-clock','common',
            '--compositor',str(producer)],stdout=log,stderr=subprocess.STDOUT,start_new_session=True)
        try:
            while child.poll() is None:
                observed=[]
                for process in children(child.pid):
                    args=command(process['pid'])
                    if not args:continue
                    name=pathlib.Path(os.fsdecode(args[0])).name
                    if name not in ('myhost','myclient','myguardian','capture-station','streamscope','gamescope','ffmpeg','pipewire','wireplumber'):continue
                    try:
                        rss=int(pathlib.Path(f"/proc/{process['pid']}/statm").read_text().split()[1])*os.sysconf('SC_PAGE_SIZE')
                    except (OSError,ValueError,IndexError):continue
                    observed.append({'name':name,'pid':process['pid'],'birth':process['birth'],'rss_bytes':rss})
                row={'elapsed_s':round(time.monotonic()-start,3),'at':datetime.datetime.now(datetime.timezone.utc).isoformat(),'processes':observed}
                samples.append(row)
                with (options.output/'rss.jsonl').open('a')as out:out.write(json.dumps(row)+'\n')
                if time.monotonic()-start > (options.duration+20)*options.sessions+150:raise TimeoutError('continuous fixture exceeded media+cleanup deadline')
                # Short waits preserve responsiveness to cancellation/new input.
                for _ in range(20):
                    if child.poll()is not None:break
                    time.sleep(.5)
            code=child.returncode
        except BaseException:
            if child.poll()is None:
                os.killpg(child.pid,signal.SIGINT)
                try:child.wait(timeout=25)
                except subprocess.TimeoutExpired:
                    if child.poll()is None:os.killpg(child.pid,signal.SIGKILL)
                    child.wait()
            raise
    series={}
    for sample in samples:
        if sample['elapsed_s']<60:continue
        for process in sample['processes']:
            key=f"{process['name']}:{process['pid']}:{process['birth']}"
            series.setdefault(key,[]).append(process['rss_bytes'])
    memory={key:{'samples_after_60s':len(values),'first_mib':round(values[0]/2**20,3),
                'last_mib':round(values[-1]/2**20,3),'peak_mib':round(max(values)/2**20,3),
                'last_minus_first_mib':round((values[-1]-values[0])/2**20,3)}for key,values in series.items()}
    result={'requested_media_secs_per_session':options.duration,'requested_sessions':options.sessions,'mode':'recording'if options.recording else'live_fake_sinks','elapsed_secs':round(time.monotonic()-start,3),
            'exit_code':code,'pass':code==0,'memory_observations':memory,
            'scope':('Persistent-host repeated recording/decode sessions'if options.recording else'Live player sessions without a window')+'; synthetic encrypted capture/close/grace/cleanup; no physical display/audio/input.',
            'limits':'RSS is sampled process memory, not total GPU/kernel memory or a proof of no possible leaks. The live video frame count and fixture cleanup are in network.log.'}
    (options.output/'summary.json').write_text(json.dumps(result,indent=2)+'\n')
    print(json.dumps(result),flush=True)
    if code:raise SystemExit(code)
if __name__=='__main__':main()
