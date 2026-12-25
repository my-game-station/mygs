#!/usr/bin/env python3
"""Bounded delayed-first-frame diagnostic; only a private generated game fixture."""
import argparse, json, math, os, pathlib, selectors, signal, socket, subprocess, tempfile, time
from client_keys import popen_with_keys, profile_keys
p=argparse.ArgumentParser();p.add_argument('--delay',type=float,default=8);p.add_argument('--capture-clock',choices=['legacy','common'],default='legacy');p.add_argument('--compositor',default='gamescope');p.add_argument('--close-while-starting',action='store_true');a=p.parse_args()
assert 0<=a.delay<=15
root=pathlib.Path(__file__).resolve().parents[1];binaries=root/'target/debug'
def command(*args,timeout=30,input=None):return subprocess.run([str(x)for x in args],capture_output=True,text=True,timeout=timeout,check=True,input=input)
with tempfile.TemporaryDirectory(prefix='mygs-startup-probe-')as tmp:
 d=pathlib.Path(tmp);command(binaries/'myhost','init',d)
 config=json.loads((d/'host.json').read_text())
 with socket.socket(socket.AF_INET,socket.SOCK_DGRAM)as port:port.bind(('127.0.0.1',0));address=f'127.0.0.1:{port.getsockname()[1]}'
 config['bind']=address;config['disconnect_grace_secs']=20;config['capture_clock']=a.capture_clock;config['compositor_binary']=a.compositor
 config['video']|={'width':320,'height':180,'fps':10,'bitrate_kbps':800,'encoder':{'kind':'software'}}
 marker=d/'game-started'
 fixture='sleep "$1"; printf "game-started\\n" > "$2"; exec /usr/bin/ffplay -hide_banner -loglevel error -f lavfi -i "testsrc2=size=320x180:rate=10[out0];sine=frequency=440:sample_rate=48000[out1]" -t 30 -autoexit'
 config['games']=[{'id':'delayed','name':'Delayed synthetic first frame','executable':'/bin/sh','args':['-c',fixture,'mygs-delayed-fixture',str(a.delay),str(marker)],'cwd':None,'env':{}}]
 (d/'host.json').write_text(json.dumps(config));os.chmod(d/'host.json',0o600)
 log=open(d/'host.log','w+');host=subprocess.Popen([binaries/'myhost','serve',d],stdout=log,stderr=log)
 def client(*args,timeout=30):return command(binaries/'myclient',address,*args,timeout=timeout,input=profile_keys(d).decode())
 playing=None
 try:
  for _ in range(40):
   try:client('status',timeout=2);break
   except(subprocess.SubprocessError,OSError):time.sleep(.1)
  else:raise RuntimeError('host did not become ready')
  started=time.monotonic();playing=popen_with_keys([binaries/'myclient',address,'launch','delayed','--record',d/'recording','--hold',str(math.ceil(a.delay+3)),'--close-on-exit'],profile_keys(d),stdout=subprocess.PIPE,stderr=subprocess.PIPE)
  # The first printed object is Launch acknowledgement, before the Stream request.
  selector=selectors.DefaultSelector();selector.register(playing.stdout,selectors.EVENT_READ)
  launch=None;launch_text=''
  until=time.monotonic()+15
  while time.monotonic()<until:
   if selector.select(.1):
    chunk=os.read(playing.stdout.fileno(),8192)
    if not chunk:break
    launch_text+=chunk.decode()
    try:launch=json.loads(launch_text);break
    except json.JSONDecodeError:pass
  if not launch:raise RuntimeError('missing launch acknowledgement')
  launch_elapsed=time.monotonic()-started
  time.sleep(.8)
  status_started=time.monotonic();status=json.loads(client('status',timeout=15).stdout);status_delay=time.monotonic()-status_started
  close_delay=None
  if a.close_while_starting:
   close_started=time.monotonic();client('close',timeout=5);close_delay=time.monotonic()-close_started
  stdout,stderr=playing.communicate(timeout=25);ended=time.monotonic()-started
  until=time.monotonic() if a.close_while_starting else started+a.delay+3
  while not marker.exists()and time.monotonic()<until:time.sleep(.02)
  result={'capture_clock':a.capture_clock,'fixture_delay_s':a.delay,'launch_ack_s':round(launch_elapsed,3),'concurrent_status_s':round(status_delay,3),'client_exit_s':round(ended,3),'client_exit_code':playing.returncode,'close_while_starting_s':None if close_delay is None else round(close_delay,3),'game_eventually_started':marker.exists(),'running_after_stream_attempt':status.get('running'),'client_error':stderr.decode().strip()}
  print(json.dumps(result,indent=2))
  assert launch.get('ok') is True, result
  assert launch_elapsed < 5 and status_delay < 5, result
  if a.close_while_starting:
   assert close_delay is not None and close_delay < 5 and not marker.exists(), result
   assert json.loads(client('status').stdout).get('running') is None, result
  else:
   assert marker.exists() and playing.returncode == 0, result
   video=d/'recording/video.ts';audio=d/'recording/audio.pcm'
   assert video.exists() and video.stat().st_size > 1000, result
   assert audio.exists() and audio.stat().st_size > 1000, result
 finally:
  if playing and playing.poll()is None:
   playing.terminate()
   try:playing.wait(timeout=3)
   except subprocess.TimeoutExpired:playing.kill();playing.wait()
  host.send_signal(signal.SIGINT)
  try:host.wait(timeout=20)
  except subprocess.TimeoutExpired:host.kill();host.wait()
  log.close()
