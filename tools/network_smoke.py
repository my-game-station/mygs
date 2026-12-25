#!/usr/bin/env python3
"""Bounded real QUIC/game/video/audio test; never accesses personal games/saves."""
import argparse, json, os, pathlib, signal, socket, subprocess, tempfile, time, threading, re
from udp_proxy import LossyProxy
from crash_smoke import children, command, stat
from client_keys import popen_with_keys, profile_keys
parser=argparse.ArgumentParser()
parser.add_argument("--width",type=int,default=320)
parser.add_argument("--height",type=int,default=180)
parser.add_argument("--fps",type=int,default=30)
parser.add_argument("--bitrate-kbps",type=int,default=1500)
parser.add_argument("--sessions",type=int,default=1,help="Repeat launch/close/grace cycles on one persistent host,1..128")
parser.add_argument("--duration",type=int,default=5,help="Seconds of active media,1..7200")
parser.add_argument("--headless-playback",action="store_true",help="Exercise real clocked fake output sinks without physical audio/window")
parser.add_argument("--bin-dir",type=pathlib.Path,help="Use staged host/client/guardian binaries instead of target/debug")
parser.add_argument("--loss",type=float,default=0)
parser.add_argument("--jitter-ms",type=float,default=0)
parser.add_argument("--codec",choices=["h264","hevc","av1"],default="h264")
parser.add_argument("--encoder",choices=["nvenc","vaapi","software"],default="nvenc")
parser.add_argument("--vaapi-device",default="/dev/dri/renderD129")
parser.add_argument("--fec",action="store_true")
parser.add_argument("--capture-clock",choices=["common","legacy"],default="legacy")
parser.add_argument("--compositor",default="gamescope")
options=parser.parse_args()
if not 1<=options.sessions<=128:parser.error("sessions must be1..128")
if not 1<=options.duration<=7200:parser.error("duration must be1..7200 seconds")
if options.headless_playback and options.capture_clock!="common":parser.error("headless live-playback test requires explicit --capture-clock common")
if not (16<=options.width<=8192 and 16<=options.height<=8192 and options.width%2==0 and options.height%2==0):parser.error("dimensions must be even,16..8192")
if not 1<=options.fps<=240:parser.error("fps must be1..240")
if not 100<=options.bitrate_kbps<=200000:parser.error("bitrate must be100..200000kbit/s")
root=pathlib.Path(__file__).resolve().parents[1]
binpath=(options.bin_dir or root/'target/debug').resolve()

def run(*args,timeout=35,input=None):
    return subprocess.run([str(x) for x in args],check=True,capture_output=True,text=True,timeout=timeout,input=input)

with tempfile.TemporaryDirectory(prefix='mygs-network-smoke-') as directory:
    directory=pathlib.Path(directory)
    run(binpath/'myhost','init',directory)
    config=json.loads((directory/'host.json').read_text())
    with socket.socket(socket.AF_INET,socket.SOCK_DGRAM) as s:
        s.bind(('127.0.0.1',0)); port=s.getsockname()[1]
    config['bind']=f'127.0.0.1:{port}'
    config['disconnect_grace_secs']=2
    config['games']=[{'id':'fixture','name':'Synthetic test pattern','executable':'/usr/bin/ffplay','args':['-hide_banner','-loglevel','error','-f','lavfi','-i',f'testsrc2=size={options.width}x{options.height}:rate={options.fps}[out0];sine=frequency=440:sample_rate=48000[out1]'],'cwd':None,'env':{}}]
    # Serialize actual enum spellings from defaults; serde defaults use snake_case in media.
    original=json.loads((directory/'host.json').read_text())
    config['video']=original['video'] | {'width':options.width,'height':options.height,'fps':options.fps,'bitrate_kbps':options.bitrate_kbps}
    config['video']['encoder']={'kind':options.encoder}
    if options.encoder=='vaapi':config['video']['encoder']['device']=options.vaapi_device
    config['video']['codec']=options.codec
    config['video']['container']='ivf' if options.codec=='av1' else 'mpeg_ts'
    config['fec_enabled']=options.fec
    config['capture_clock']=options.capture_clock
    config['compositor_binary']=options.compositor
    (directory/'host.json').write_text(json.dumps(config));os.chmod(directory/'host.json',0o600)
    log=open(directory/'host.log','w+')
    proxy=LossyProxy(('127.0.0.1',port),options.loss,options.jitter_ms)
    proxy.__enter__()
    address=f'{proxy.address[0]}:{proxy.address[1]}'
    host=subprocess.Popen([binpath/'myhost','serve',directory],stdout=log,stderr=log)
    observed={};resource_roots=set();watch_stop=threading.Event()
    def observe():
        while not watch_stop.is_set():
            for process in children(host.pid):
                observed[(process['pid'],process['birth'])]=process
                args=command(process['pid'])
                if b'--resource-root' in args:
                    index=args.index(b'--resource-root')
                    if index+1<len(args):resource_roots.add(os.fsdecode(args[index+1]))
            watch_stop.wait(.2)
    watch=threading.Thread(target=observe,daemon=True);watch.start()
    def client(*args,timeout=35):
        return run(binpath/'myclient',address,*args,timeout=timeout,input=profile_keys(directory).decode())
    try:
        for i in range(30):
            try:
                status=client('status',timeout=3);break
            except (subprocess.SubprocessError,OSError):time.sleep(.1)
        else:raise RuntimeError('host did not start')
        for session_index in range(options.sessions):
            print(f'Persistent host session cycle{session_index+1}/{options.sessions}',flush=True)
            listed=json.loads(client('list').stdout)
            assert listed['games'][0]['id']=='fixture'
            destination=['--play','--headless-playback'] if options.headless_playback else ['--record',directory/f'recording-{session_index}']
            output=client('launch','fixture','--hold',str(options.duration),'--close-on-exit','--codec',options.codec,*destination,timeout=options.duration+45)
            print(output.stdout)
            print(output.stderr)
            assert json.loads(client('status').stdout)['running'] is None
            if options.headless_playback:
                rendered=re.search(r'MyGS live player: video_frames=(\d+)',output.stderr)
                received=re.search(r'Received (\d+) video bytes and (\d+) audio bytes',output.stdout)
                assert rendered and received,('missing actual player/receive counters',output.stdout,output.stderr)
                frames=int(rendered[1]);video_bytes=int(received[1]);audio_bytes=int(received[2])
                assert frames>=max(20,int(max(0,options.duration-2)*min(options.fps,60)*.8)),frames
                assert video_bytes>10000 and audio_bytes>=max(10000,int(max(0,options.duration-2)*192000*.8)),(video_bytes,audio_bytes)
                print('Live player video frames without a window:',frames,'decoded PCM bytes:',audio_bytes)
                print('This run exercises live decode/scheduling, not independent recording-content or physical output proof.')
            else:
                video=directory/f'recording-{session_index}/video.ts';audio=directory/f'recording-{session_index}/audio.pcm'
                assert video.stat().st_size>10000,video.stat().st_size
                assert audio.stat().st_size>10000,audio.stat().st_size
                import array, math
                energy=0;sample_count=0
                with audio.open('rb') as source:
                    while chunk:=source.read(65536):
                        pcm=array.array('h');pcm.frombytes(chunk)
                        energy+=sum(int(v)*int(v) for v in pcm);sample_count+=len(pcm)
                rms=math.sqrt(energy/max(1,sample_count))
                assert rms>50,('network audio is silent',rms)
                pixels=subprocess.run(['ffmpeg','-v','error','-i',str(video),'-vf','fps=3,scale=32:18','-frames:v','12','-pix_fmt','rgb24','-f','rawvideo','pipe:1'],capture_output=True,check=True,timeout=35).stdout
                frame_bytes=32*18*3
                assert pixels and len(pixels)%frame_bytes==0,('invalid independently decoded RGB samples',len(pixels))
                richness=[len(set(pixels[i:i+frame_bytes])) for i in range(0,len(pixels),frame_bytes)]
                # An app can paint a black first frame while creating its surface. Require
                # actual pattern content across independently sampled recorded playback;
                # an all-black startup capture still fails the same threshold.
                assert any(value>32 for value in richness),('all sampled network frames blank',richness)
                print('Independently decoded sampled frame color counts:',richness)
                print('Decoded synthetic color pattern and nonzero private tone; PCM RMS:',round(rms,1))
                decoded=run('ffprobe','-v','error','-select_streams','v:0','-count_frames','-show_entries','stream=nb_read_frames','-of','json',video)
                frames=[int(s['nb_read_frames']) for s in json.loads(decoded.stdout)['streams'] if s.get('nb_read_frames','N/A')!='N/A']
                assert frames and max(frames)>20,frames
                print('Video independently decoded:',max(frames),'frames; PCM received:',audio.stat().st_size,'bytes')
            # A device that leaves without closing keeps the game for resume, past the grace.
            client('launch','fixture','--hold','1',timeout=35)
            before=json.loads(client('status').stdout)
            assert before['running']=='fixture',before
            time.sleep(3)
            after=json.loads(client('status').stdout)
            assert after['running']=='fixture',after
            client('close')
            assert json.loads(client('status').stdout)['running'] is None
            print('PASS: catalog, launch, encrypted media, explicit close, and kept for resume')
    except Exception as error:
        if isinstance(error,subprocess.CalledProcessError):
            print(error.stdout);print(error.stderr)
        log.flush();log.seek(0);print(log.read());raise
    finally:
        host.send_signal(signal.SIGINT)
        try:host.wait(timeout=20)
        except subprocess.TimeoutExpired:host.kill();host.wait()
        watch_stop.set();watch.join(timeout=2)
        assert not watch.is_alive(), "fixture process observer did not stop"
        remaining=[]
        for (pid,birth),process in observed.items():
            current=stat(pid)
            if current and current['birth']==birth and current['state'] not in ('Z','X'):remaining.append(pid)
        cleanup={'observed_processes':len(observed),'remaining_processes':remaining,
                 'resource_roots':sorted(resource_roots),'remaining_roots':sorted(p for p in resource_roots if pathlib.Path(p).exists())}
        print('Fixture cleanup evidence:',json.dumps(cleanup))
        log.close()
        proxy.__exit__(None,None,None)
        print(f'Proxy forwarded {proxy.sent} datagrams; dropped {proxy.dropped}')
        assert not cleanup['remaining_processes'] and not cleanup['remaining_roots'],cleanup
