#!/usr/bin/env python3
"""Owned synthetic Common capture matrix; no desktop capture/physical audio.
Requires prebuilt markers and sdl_vsync_probe fixtures. JSON reports distinguish
source timestamps from display/speaker acceptance. Every fixture is bounded.
"""
import argparse,json,os,pathlib,statistics,subprocess,sys,time
HERE=pathlib.Path(__file__).resolve();ROOT=HERE.parents[3]
sys.path.insert(0,str(ROOT/'tools'))
from av_sync_smoke import match_events

def process_table():
    result={}
    for item in pathlib.Path('/proc').iterdir():
        if not item.name.isdigit():continue
        try:
            tail=(item/'stat').read_text().rsplit(')',1)[1].split()
            result[int(item.name)]={'ppid':int(tail[1]),'birth':int(tail[19]),'state':tail[0]}
        except (OSError,ValueError,IndexError):pass
    return result

def descendants(table,pid):
    own={pid}
    while True:
        more={p for p,v in table.items()if v['ppid']in own}
        if more<=own:return own
        own|=more

def default_sink():return subprocess.check_output(['pactl','get-default-sink'],text=True).strip()

def load(path):return [json.loads(line)for line in path.read_text().splitlines()]

def edges(rows,key,threshold):return [r['pts_ns']/1e9 for i,r in enumerate(rows)if r[key]>threshold and(i==0 or rows[i-1][key]<=threshold)]

def analyze(directory,codec):
    packets=load(directory/'packets.jsonl');v=[x for x in packets if x['kind']=='video'];m=load(directory/'marker.jsonl');raw=[x for x in m if x.get('event')=='raw_video'];audio=[x for x in m if x.get('event')=='raw_audio'];prod=load(directory/'producer.jsonl')
    assert m[-1]['event']=='trace_finished'and m[-1]['valid'],m[-1]
    decoded=subprocess.check_output(['ffmpeg','-v','error','-i',str(directory/('video.hevc'if codec=='hevc'else'video.h264')),'-vf','scale=32:18','-pix_fmt','gray','-fps_mode','passthrough','-f','rawvideo','pipe:1'],timeout=10)
    assert len(decoded)==len(v)*576,(len(decoded),len(v))
    means=[sum(decoded[i:i+576])/576 for i in range(0,len(decoded),576)]
    matches=[match_events(observed)for observed in [edges([dict(x,mean=mean)for x,mean in zip(v,means)],'mean',100),edges(raw,'mean_luma',100),edges(audio,'rms',.03)]]
    video,rawmap,amap=[{x['id']:x['observed_s']for x in match['events']}for match in matches];ids=sorted(set(video)&set(rawmap)&set(amap));assert len(ids)==5,ids
    encoder_delta=[(video[i]-rawmap[i])*1000 for i in ids];assert max(map(abs,encoder_delta))==0,encoder_delta
    source_phase=[(amap[i]-video[i])*1000 for i in ids];assert all(abs(value)<=38.334 for value in source_phase),source_phase
    mapping=[min(abs(x['pts_ns']+x['pipeline_base_ns']-p['capture_completed_ns'])for p in prod)for x in raw];assert max(mapping)==0,max(mapping)
    frames=[];truncated=0
    for line in (directory/'sdl-frames.jsonl').read_text().splitlines():
        try:
            row=json.loads(line)
            if row['event']=='frame':frames.append(row)
        except json.JSONDecodeError:truncated+=1
    fps=(len(frames)-1)*1e9/(frames[-1]['present_returned_ns']-frames[0]['present_returned_ns']);assert 27<fps<33,fps
    steady=[p for p in prod if p['capture_started_ns']>=prod[0]['capture_started_ns']+1_000_000_000]
    capturefps=(len(steady)-1)*1e9/(steady[-1]['capture_started_ns']-steady[0]['capture_started_ns']);assert 27<capturefps<33,capturefps
    durations={};begin={}
    for line in (directory/'stderr.log').read_text().splitlines():
        if not line.startswith('MYGS_CLEANUP '):continue
        row=json.loads(line[len('MYGS_CLEANUP '):]);event=row['event']
        if event.endswith('_begin'):begin[event[:-6]]=row['mono_ns']
        elif event.endswith('_end')and event[:-4]in begin:durations[event[:-4]]=(row['mono_ns']-begin[event[:-4]])/1e6
    return {'video_aus':len(v),'pcm_packets':len(audio),'nonzero_private_audio':max(x['rms']for x in audio)>0,'source_event_ids':ids,'producer_header_mapping_max_error_ns':max(mapping),'encoded_minus_raw_video_ms':encoder_delta,'audio_minus_video_ms':source_phase,'source_marker_bound_ms':38.334,'actual_game_fps':fps,'steady_capture_fps':capturefps,'truncated_source_log_rows':truncated,'ready_to_snapshot_median_ms':statistics.median((p['capture_started_ns']-p['content_ready_ns'])/1e6 for p in prod),'cleanup_ms':durations}

def main():
    parser=argparse.ArgumentParser();parser.add_argument('output',type=pathlib.Path);parser.add_argument('--compositor',type=pathlib.Path,required=True);parser.add_argument('--markers',type=pathlib.Path,default=ROOT/'target/debug/examples/markers');args=parser.parse_args();root=args.output.absolute();root.mkdir(mode=0o700)
    before=default_sink();reports=[]
    try:
        for encoder,codec in [('nvenc','h264'),('nvenc','hevc'),('vaapi','h264'),('vaapi','hevc'),('software','h264')]:
            name=f'{encoder}-{codec}';directory=root/name;env={k:v for k,v in os.environ.items()if not k.startswith('MYGS_PROBE_')};env.pop('MYGS_CAPTURE_ON_READY',None);env.pop('MYGS_CAPTURE_MAX_FPS',None);env.pop('MYGS_CAPTURE_TIMESTAMP_MODE',None);env.pop('MYGS_CAPTURE_BOUNDARY_LOG',None)
            env.update(MYGS_TEST_GAMESCOPE_BINARY=str(args.compositor.absolute()),MYGS_PROBE_PRODUCER='sdl',MYGS_PROBE_ENCODER=encoder,MYGS_PROBE_CODEC=codec,MYGS_CAPTURE_TIMING_FILE=str(directory/'producer.jsonl'),MYGS_CAPTURE_MARKER_TRACE=str(directory/'marker.jsonl'),MYGS_CLEANUP_TRACE='1')
            # markers creates its own directory before opening these paths.
            log=root/(name+'.stderr.tmp');stdout=root/(name+'.stdout.tmp');owned={};started=time.monotonic()
            with log.open('w')as err,stdout.open('w')as out:
                child=subprocess.Popen([str(args.markers.absolute()),str(directory)],env=env,stdout=out,stderr=err)
                while child.poll()is None:
                    table=process_table()
                    for pid in descendants(table,child.pid):
                        if pid in table:owned[pid]=table[pid]['birth']
                    if time.monotonic()-started>20:
                        child.kill();child.wait();raise RuntimeError(f'{name}: fixture deadline exceeded')
                    time.sleep(.025)
                assert child.returncode==0,(name,log.read_text())
            log.replace(directory/'stderr.log');stdout.replace(directory/'stdout.log');time.sleep(.1);table=process_table();remaining={pid:value for pid,value in table.items()if pid in owned and value['birth']==owned[pid]};assert not remaining,(name,'owned descendants not reaped',remaining)
            report=analyze(directory,codec);report.update(case=name,owned_processes_observed=len(owned),owned_processes_remaining=0,default_audio_sink_unchanged=default_sink()==before);assert report['default_audio_sink_unchanged'];reports.append(report);print(json.dumps(report),flush=True)
    finally:
        summary={'scope':'Available Linux hardware synthetic source/capture matrix; no physical output','cases':reports,'system_default_sink_unchanged':default_sink()==before,'amd':'not present; unverified','limitations':['Source marker/capture verification only; not physical display/speaker acceptance.','Private SDL fixture audio flag precedes RenderPresent.','No personal game, Steam/Epic IPC handoff, or physical controller fidelity tested.']};(root/'summary.json').write_text(json.dumps(summary,indent=2))
if __name__=='__main__':main()
