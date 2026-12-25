#!/usr/bin/env python3
"""Compare independently decoded flash/tone edges using native common source PTS.
No per-track zeroing, fixed compensation or arrival-time substitution is applied.
"""
import array,json,math,pathlib,statistics,subprocess,sys
root=pathlib.Path(sys.argv[1]);meta=[json.loads(line)for line in(root/'packets.jsonl').read_text().splitlines()]
v=[p for p in meta if p['kind']=='video'];a=[p for p in meta if p['kind']=='audio']
pixels=subprocess.run(['ffmpeg','-v','error','-i',str(root/('video.h264'if(root/'video.h264').exists()else'video.hevc')),'-vf','scale=32:18','-pix_fmt','gray','-fps_mode','passthrough','-f','rawvideo','pipe:1'],capture_output=True,check=True).stdout
assert len(pixels)==len(v)*576,(len(pixels),len(v))
means=[sum(pixels[i:i+576])/576 for i in range(0,len(pixels),576)]
pcm=array.array('h');pcm.frombytes((root/'audio.pcm').read_bytes())
if sys.byteorder!='little':pcm.byteswap()
assert len(pcm)==len(a)*480
rms=[math.sqrt(sum(int(n)*int(n)for n in pcm[i:i+480])/480)for i in range(0,len(pcm),480)]
def edges(values,pts,threshold):
    result=[];previous=True
    for value,t in zip(values,pts):
        active=value>threshold
        if active and not previous and t>.3:result.append(t)
        previous=active
    return result
vedges=edges(means,[p['pts_ns']/1e9 for p in v],160);aedges=edges(rms,[p['pts_ns']/1e9 for p in a],max(100,max(rms)*.2))
end=min(v[-1]['pts_ns'],a[-1]['pts_ns'])/1e9-.5
pairs=[(t,min(aedges,key=lambda a:abs(a-t))-t)for t in vedges if .5<t<end]
assert len(pairs)>=3,(vedges,aedges)
report={'video_frames':len(v),'audio_frames':len(a),'first_video_source_pts_ns':v[0]['pts_ns'],'first_audio_source_pts_ns':a[0]['pts_ns'],'first_video_callback_ns':v[0]['received_ns'],'first_audio_callback_ns':a[0]['received_ns'],'video_edges_s':vedges,'audio_edges_s':aedges,'audio_minus_video_ms':[round(delta*1000,3)for _,delta in pairs],'median_audio_minus_video_ms':round(statistics.median(delta for _,delta in pairs)*1000,3),'sampling_bound_ms':38.334,'limitations':['Compares capture source timestamps; not display/speaker synchronization.','One-second markers are ambiguous modulo1second.','Source ffplay scheduling, Pulse and compositor sampling remain included.']}
raw_path=root/'raw-video.jsonl'
if raw_path.exists():
    raw=[json.loads(line)for line in raw_path.read_text().splitlines()]
    redges=edges([p['mean_luma']for p in raw],[p['pts_ns']/1e9 for p in raw],160)
    rdelta=[min(aedges,key=lambda a:abs(a-t))-t for t in redges if .5<t<end]
    report['raw_video_edges_s']=redges
    report['audio_minus_raw_video_ms']=[round(value*1000,3)for value in rdelta]
    report['encoded_minus_raw_video_edge_ms']=[round((min(vedges,key=lambda v:abs(v-t))-t)*1000,6)for t in redges if .5<t<end]
    options=json.loads((root/'options.json').read_text());report['timestamp_authority_note']=f"Verified producer {options.get('producer_pts_origin')} time converted to pipeline running time; not physical presentation."if options.get('producer_pts_origin')in('monotonic-capture-complete-v1','monotonic-snapshot-request-v1')and not options.get('video_do_timestamp')else'Unverified or receive-clock diagnostic; not strict producer capture time.'
(root/'analysis.json').write_text(json.dumps(report,indent=2));print(json.dumps(report,indent=2))
