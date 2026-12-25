#!/usr/bin/env python3
"""Measure recorded marker alignment, not glass latency or device playback sync.

Synthetic private ffplay only; no personal games, visible host window or physical
speaker output. Independently decode grayscale video/PTS and stereo PCM RMS.
"""
import argparse
import hashlib
import array
import json
import math
import os
from pathlib import Path
import signal
import socket
import statistics
import subprocess
import tempfile
import time
import threading
import shutil
import sys
from udp_proxy import LossyProxy
from client_keys import profile_keys

ROOT=Path(__file__).resolve().parents[1]
BINS=ROOT/'target/debug'
EVENTS=[(.4,.08),(1.3,.12),(2.9,.10),(4.7,.16),(6.8,.09)]
EVENT_TIMES=[event[0]for event in EVENTS]
ACTIVE='+'.join(f'between(t,{start},{start+duration})'for start,duration in EVENTS)
GRAPH=f"color=c=black:s=320x180:r=30,drawbox=color=white:t=fill:enable='gt({ACTIVE},0)'[out0];aevalsrc=exprs='if(gt({ACTIVE},0),0.4*sin(2*PI*440*t),0)':s=48000[out1]"

def match_events(observed,known=EVENT_TIMES,tolerance=.08):
    """Identify source event IDs from the full irregular gap sequence, not phase."""
    candidates={}
    for source in known:
        for edge in observed:
            shift=source-edge;matches={}
            for j,value in enumerate(observed):
                i=min(range(len(known)),key=lambda i:abs(known[i]-(value+shift)))
                error=abs(known[i]-(value+shift))
                if error<=tolerance and (i not in matches or error<matches[i][1]):matches[i]=(j,error)
            if len(matches)<3:continue
            ordered=tuple(sorted((i,j)for i,(j,_)in matches.items()))
            refined=statistics.median(known[i]-observed[j]for i,j in ordered)
            errors=[abs(known[i]-observed[j]-refined)for i,j in ordered]
            candidates[ordered]=(len(ordered),statistics.mean(errors),refined)
    assert candidates,{'error':'insufficient uniquely identifiable source events','observed':observed,'known':known}
    ranked=sorted(candidates.items(),key=lambda item:(-item[1][0],item[1][1]))
    mapping,(count,error,shift)=ranked[0]
    if len(ranked)>1:
        _,(other_count,other_error,_)=ranked[1]
        assert other_count!=count or abs(other_error-error)>.01,{'error':'ambiguous event identity','observed':observed,'best':ranked[:2]}
    return {'source_shift_s':shift,'residual_s':error,'events':[{'id':i,'source_s':known[i],'observed_s':observed[j]}for i,j in mapping]}

def run(*args,timeout=45,input=None):
    return subprocess.run([str(a)for a in args],capture_output=True,check=True,timeout=timeout,input=input)

def rising(values,times,threshold):
    # Ignore an already-active marker cut off by the beginning/end of recording.
    edges=[];previous=True
    for value,t in zip(values,times):
        active=value>threshold
        if active and not previous and t>.15:edges.append(t)
        previous=active
    return edges

def pcm_markers(path):
    samples=array.array('h');samples.frombytes(path.read_bytes())
    if __import__('sys').byteorder!='little':samples.byteswap()
    window=480 # 240 stereo frames =5ms.
    rms=[math.sqrt(sum(int(v)*int(v)for v in samples[i:i+window])/window)for i in range(0,len(samples)-window+1,window)]
    threshold=max(100,max(rms,default=0)*.2)
    return {'edges':rising(rms,[i*.005 for i in range(len(rms))],threshold),'duration':len(samples)/96000,'rms_peak':max(rms,default=0),'rms_threshold':threshold}

def measure(video,audio,baseline=False):
    metadata_path=video.parent/'stream.json'
    common_metadata=json.loads(metadata_path.read_text())if not baseline and metadata_path.exists()else{}
    if common_metadata.get('capture_clock')=='common':
        from timed_recording import video_samples,audio_samples
        samples=video_samples(video.parent,common_metadata);timed_audio=audio_samples(video.parent,common_metadata)
        pts=[point[0]for point in samples];means=[point[1]for point in samples];times=pts;origin=pts[0];count=len(pts)
        peak=max(point[1]for point in timed_audio);aedges=rising([p[1]for p in timed_audio],[p[0]for p in timed_audio],max(100,peak*.2))
        audio_data={'edges':aedges,'duration':timed_audio[-1][0]-timed_audio[0][0]+.005,'rms_peak':peak}
    elif baseline:
        pixels=video.read_bytes();pts=[i/30 for i in range(len(pixels)//576)]
    else:
        pixels=run('ffmpeg','-v','error','-i',video,'-vf','scale=32:18','-pix_fmt','gray','-fps_mode','passthrough','-f','rawvideo','pipe:1').stdout
        metadata=json.loads(run('ffprobe','-v','error','-select_streams','v:0','-show_frames','-show_entries','frame=best_effort_timestamp_time','-of','json',video).stdout)
        pts=[float(frame['best_effort_timestamp_time'])for frame in metadata['frames']if'best_effort_timestamp_time'in frame]
    if common_metadata.get('capture_clock')!='common':
        count=len(pixels)//576
        assert count==len(pts),(count,len(pts))
        origin=pts[0];times=[p-origin for p in pts]
        means=[sum(pixels[i*576:(i+1)*576])/576 for i in range(count)]
        audio_data=pcm_markers(audio);aedges=audio_data['edges']
    vedges=rising(means,times,160)
    video_match=match_events(vedges);audio_match=match_events(aedges)
    audio_by_id={e['id']:e for e in audio_match['events']}
    pairs=[];matched_ids=[]
    for event in video_match['events']:
        if event['id']in audio_by_id:
            audio_event=audio_by_id[event['id']];pairs.append((event['observed_s'],audio_event['observed_s']-event['observed_s']));matched_ids.append(event['id'])
    assert len(pairs)>=3,{'video_edges':vedges,'audio_edges':aedges}
    xmean=statistics.mean(x for x,y in pairs);ymean=statistics.mean(y for x,y in pairs)
    denom=sum((x-xmean)**2 for x,y in pairs)
    drift=sum((x-xmean)*(y-ymean)for x,y in pairs)/denom if denom else 0
    return {'recording_origin':'common_capture_pts'if common_metadata.get('capture_clock')=='common'else'independently_zeroed_legacy_or_source_control','marker_scheme':'nonperiodic-v1','matched_source_event_ids':matched_ids,'source_events_s':EVENT_TIMES,'video_event_matching':video_match,'audio_event_matching':audio_match,'video_frames':count,'video_initial_pts_s':origin,'video_last_pts_s':times[-1],'video_duration_s':times[-1]-times[0],
            'audio_duration_s':audio_data['duration'],'video_marker_s':vedges,'audio_marker_s':aedges,
            'audio_rms_peak':audio_data['rms_peak'],'matched_audio_minus_video_ms':[round(y*1000,3)for x,y in pairs],
            'median_audio_minus_video_ms':round(statistics.median(y for x,y in pairs)*1000,3),
            'drift_ms_per_s':round(drift*1000,3),'sampling_bound_ms':38.334,
            'interpretation':('negative means recorded audio capture PTS precedes matching video capture PTS; shared origin retained'if common_metadata.get('capture_clock')=='common'else'negative means recorded audio content leads video after independent zeroing; unique source event IDs matched')}

def process_timeline(root_pid,stop,events):
    seen=set();origin=time.monotonic()
    while not stop.is_set():
        todo=[root_pid];visited=set()
        while todo:
            pid=todo.pop()
            if pid in visited:continue
            visited.add(pid)
            try:
                argv=Path(f'/proc/{pid}/cmdline').read_bytes().split(b'\0')[:-1]
                if argv and pid not in seen:
                    name=Path(os.fsdecode(argv[0])).name
                    role=('video_capture_encode' if name=='gst-launch-1.0' and b'pipewiresrc'in argv else
                          'audio_capture' if name=='ffmpeg' and b'pulse'in argv else
                          'game' if name=='ffplay' else 'private_audio_daemon' if name=='pipewire' else
                          'private_audio_policy' if name=='wireplumber' else 'compositor' if name in('streamscope','gamescope') else None)
                    if role:events.append({'role':role,'pid':pid,'observed_since_host_start_s':round(time.monotonic()-origin,6)});seen.add(pid)
                for path in Path(f'/proc/{pid}/task').glob('*/children'):
                    try:todo.extend(int(v)for v in path.read_text().split())
                    except OSError:pass
            except OSError:pass
        stop.wait(.01)

def first_byte_wrappers(directory,log):
    directory.mkdir()
    programs={name:shutil.which(name)for name in ['ffmpeg','gst-launch-1.0']}
    assert all(programs.values())
    body=r'''import json,os,pathlib,subprocess,sys,time
name=pathlib.Path(sys.argv[0]).name
programs=PROGRAMS
args=sys.argv[1:]
role='audio'if name=='ffmpeg'and'pulse'in args else'video'if name=='gst-launch-1.0'and'pipewiresrc'in args else None
if role is None:os.execv(programs[name],[programs[name],*args])
def stamp(event,**data):
 entry={'role':role,'event':event,'monotonic_ns':time.monotonic_ns(),**data}
 with open(os.environ['MYGS_SYNC_TIMELINE_LOG'],'a')as out:out.write(json.dumps(entry)+'\n')
stamp('spawn_real')
child=subprocess.Popen([programs[name],*args],stdout=subprocess.PIPE)
stamp('spawned',pid=child.pid)
first=True;total=0
while True:
 data=os.read(child.stdout.fileno(),65536)
 if not data:break
 if first:stamp('first_stdout',bytes=len(data));first=False
 total+=len(data);view=memoryview(data)
 while view:
  count=os.write(1,view);view=view[count:]
code=child.wait();stamp('eof',bytes=total,returncode=code);sys.exit(code)
'''
    body=body.replace('PROGRAMS',repr(programs))
    for name in programs:
        path=directory/name;path.write_text('#!'+sys.executable+'\n'+body);path.chmod(0o700)
    env=os.environ.copy();env['PATH']=str(directory)+os.pathsep+env['PATH'];env['MYGS_SYNC_TIMELINE_LOG']=str(log.resolve())
    return env

def stream_case(evidence,seconds,loss,jitter,fec,trace_first_bytes=False,capture_clock='legacy',compositor_binary=None):
    with tempfile.TemporaryDirectory(prefix='mygs-av-sync-profile-')as profile:
        profile=Path(profile);binary_hashes={name:hashlib.sha256((BINS/name).read_bytes()).hexdigest()for name in ['myhost','myclient']};run(BINS/'myhost','init',profile)
        config=json.loads((profile/'host.json').read_text())
        with socket.socket(socket.AF_INET,socket.SOCK_DGRAM)as sock:sock.bind(('127.0.0.1',0));port=sock.getsockname()[1]
        config.update(bind=f'127.0.0.1:{port}',disconnect_grace_secs=2,fec_enabled=fec,capture_clock=capture_clock)
        if compositor_binary:config['compositor_binary']=str(compositor_binary.resolve())
        config['video'].update(width=320,height=180,fps=30,bitrate_kbps=1500,codec='h264',container='annex_b'if capture_clock=='common'else'mpeg_ts',encoder={'kind':'nvenc'})
        config['audio_codec']='opus'
        config['games']=[{'id':'markers','name':'Synthetic synchronized flash and tone','executable':'/usr/bin/ffplay','args':['-hide_banner','-loglevel','error','-f','lavfi','-i',GRAPH],'cwd':None,'env':{}}]
        (profile/'host.json').write_text(json.dumps(config));os.chmod(profile/'host.json',0o600)
        with open(evidence/'host.log','w+')as log,LossyProxy(('127.0.0.1',port),loss,jitter)as proxy:
            env=first_byte_wrappers(profile/'wrappers',evidence/'first-bytes.jsonl')if trace_first_bytes else None
            host=subprocess.Popen([BINS/'myhost','serve',profile],stdout=log,stderr=log,env=env)
            events=[];stop=threading.Event();watch=threading.Thread(target=process_timeline,args=(host.pid,stop,events),daemon=True);watch.start()
            address=f'{proxy.address[0]}:{proxy.address[1]}'
            def client(*args,timeout=45):return run(BINS/'myclient',address,*args,timeout=timeout,input=profile_keys(profile))
            try:
                for _ in range(20):
                    try:client('status',timeout=3);break
                    except (subprocess.SubprocessError,OSError):time.sleep(.1)
                else:raise RuntimeError('host did not become ready')
                result=client('launch','markers','--record',evidence/'recording','--hold',str(seconds),'--close-on-exit',timeout=seconds+35)
                (evidence/'client.stdout').write_bytes(result.stdout);(evidence/'client.stderr').write_bytes(result.stderr)
                measured=measure(evidence/'recording/video.ts',evidence/'recording/audio.pcm')
                measured.update(compositor_binary_sha256=hashlib.sha256(compositor_binary.read_bytes()).hexdigest()if compositor_binary else None,binary_sha256=binary_hashes,loss=loss,jitter_ms=jitter,fec=fec,proxy_forwarded=proxy.sent,proxy_dropped=proxy.dropped,process_timeline=events)
                v=next((e['observed_since_host_start_s']for e in events if e['role']=='video_capture_encode'),None)
                a=next((e['observed_since_host_start_s']for e in events if e['role']=='audio_capture'),None)
                measured['observed_audio_spawn_after_video_ms']=round((a-v)*1000,3)if a is not None and v is not None else None
                if trace_first_bytes:
                    stamps=[json.loads(line)for line in(evidence/'first-bytes.jsonl').read_text().splitlines()]
                    info={}
                    for role in ['video','audio']:
                        start=next(e['monotonic_ns']for e in stamps if e['role']==role and e['event']=='spawn_real')
                        first=next(e['monotonic_ns']for e in stamps if e['role']==role and e['event']=='first_stdout')
                        info[role+'_spawn_to_first_stdout_ms']=round((first-start)/1e6,3)
                        info[role+'_first_stdout_ns']=first
                    info['audio_first_stdout_after_video_first_stdout_ms']=round((info['audio_first_stdout_ns']-info['video_first_stdout_ns'])/1e6,3)
                    measured['first_stdout_instrumentation']=info
                return measured
            except Exception as error:
                if isinstance(error,subprocess.CalledProcessError):
                    (evidence/'client.stdout').write_bytes(error.stdout or b'');(evidence/'client.stderr').write_bytes(error.stderr or b'');print((error.stderr or b'').decode(errors='replace'))
                log.flush();log.seek(0);print(log.read());raise
            finally:
                stop.set();watch.join(1)
                host.send_signal(signal.SIGINT)
                try:host.wait(timeout=10)
                except subprocess.TimeoutExpired:host.kill();host.wait()

def main():
    parser=argparse.ArgumentParser()
    parser.add_argument('--evidence',type=Path,required=True)
    parser.add_argument('--seconds',type=int,default=8)
    parser.add_argument('--loss',type=float,default=0)
    parser.add_argument('--jitter-ms',type=float,default=0)
    parser.add_argument('--fec',action='store_true')
    parser.add_argument('--trace-first-bytes',action='store_true')
    parser.add_argument('--source-only',action='store_true')
    parser.add_argument('--capture-clock',choices=['legacy','common'],default='legacy')
    parser.add_argument('--compositor-binary',type=Path)
    options=parser.parse_args();assert 5<=options.seconds<=12
    assert not(options.trace_first_bytes and options.capture_clock=='common'),'native common capture has no subprocess stdout to trace'
    options.evidence.mkdir(parents=True,exist_ok=False)
    # Offline control proves the chosen source graph itself has aligned markers.
    run('ffmpeg','-v','error','-f','lavfi','-i',GRAPH,'-t',str(options.seconds),'-map','0:v:0','-vf','scale=32:18','-pix_fmt','gray','-f','rawvideo',options.evidence/'source.gray','-t',str(options.seconds),'-map','0:a:0','-ac','2','-ar','48000','-f','s16le',options.evidence/'source.pcm')
    baseline=measure(options.evidence/'source.gray',options.evidence/'source.pcm',True)
    assert abs(baseline['median_audio_minus_video_ms'])<40,baseline
    if options.source_only:
        (options.evidence/'source-control.json').write_text(json.dumps(baseline,indent=2));print(json.dumps(baseline,indent=2));return
    result={'source_control':baseline,'network_recording':stream_case(options.evidence,options.seconds,options.loss,options.jitter_ms,options.fec,options.trace_first_bytes,options.capture_clock,options.compositor_binary),
            'limitations':(['Not glass latency: recorded capture PTS does not measure actual device presentation.',
                            'Both tracks retain recorded common PTS; producer provenance must be validated independently.']if options.capture_clock=='common'else['Not glass latency: no common device presentation clock recorded.',
                            'Legacy PCM lacks capture timestamps; tracks are independently zeroed.'])+[
                           'Unique matching requires at leastthree identifiable events; ambiguous mappings are rejected.',
                           'FFplay scheduling, compositor/capture buffering, source-to-sink and codec delays are included.',
                           'Loss concealment and frame omissions affect edge matching; drift is a short-window estimate.']}
    (options.evidence/'measurement.json').write_text(json.dumps(result,indent=2))
    print(json.dumps(result,indent=2))
if __name__=='__main__':main()
