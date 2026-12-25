#!/usr/bin/env python3
"""Stage a local Linux build, never profiles, recordings, credentials or old forks."""
import argparse, datetime, hashlib, json, pathlib, platform, shutil, subprocess, sys, tempfile
from zoneinfo import ZoneInfo
ROOT=pathlib.Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT/'apps/desktop/tools'))
from streaming_bundle import copy_layer, copy_runtime

BINARIES=('myhost','myclient','myguardian','myinputv-guard','capture-station')
# Another architecture (an ARM64 board) gets the receiver only: the client and its HID helper.
CLIENT_BINARIES=('myclient','myinputv-guard')
ARCHES=('x86_64','aarch64')

def sha(path):
    h=hashlib.sha256()
    with path.open('rb') as stream:
        while chunk:=stream.read(1024*1024):h.update(chunk)
    return h.hexdigest()

def package(root,profile,output,gamescope_runtime=None,arch=None):
    root=pathlib.Path(root);output=pathlib.Path(output)
    arch=arch or platform.machine();cross=arch!=platform.machine()
    if cross and arch not in ARCHES:raise ValueError(f'unsupported architecture: {arch}')
    if output.exists():raise FileExistsError(f'output already exists: {output}')
    names=CLIENT_BINARIES if cross else BINARIES
    built=root/'target'/f'{arch}-unknown-linux-gnu'/profile if cross else root/'target'/profile
    for name in names:
        if not (built/name).is_file():raise FileNotFoundError(f'build {name} first')
    output.parent.mkdir(parents=True,exist_ok=True)
    temporary=pathlib.Path(tempfile.mkdtemp(prefix='.mygs-stage-',dir=output.parent))
    try:
        (temporary/'bin').mkdir()
        for name in names:shutil.copy2(built/name,temporary/'bin'/name)
        if not cross:copy_layer(built/'vulkan-layer',temporary/'bin/vulkan-layer')
        (temporary/'licenses').mkdir()
        if not cross:
            # Only the release tool builds the Windows helper; a plain Rust build has none.
            if (built/'mynav.exe').is_file():
                shutil.copy2(built/'mynav.exe',temporary/'bin/mynav.exe')
                shutil.copy2(root/'mss/mynav/LICENSE-Xalia',temporary/'licenses/LICENSE-Xalia')
            else:print('Note: mynav.exe is not built; launchers will need a mouse',file=sys.stderr)
        notices=root/'local/third-party-notices'
        if notices.is_dir():shutil.copytree(notices,temporary/'licenses/third-party')
        shutil.copy2(root/'LICENSE',temporary/'licenses/MyGS-MIT.txt')
        for name in ('README.md','ARCHITECTURE.md','DEPENDENCIES.md'):
            if (root/name).exists():shutil.copy2(root/name,temporary/name)
        runtime=pathlib.Path(gamescope_runtime) if gamescope_runtime else root/'local/runtime/gamescope-pts'
        if not cross and (gamescope_runtime or runtime.exists() or runtime.is_symlink()):
            (temporary/'libexec').mkdir()
            copy_runtime(runtime,temporary/'libexec/gamescope-pts')
        manifest={'created_at':datetime.datetime.now(ZoneInfo('Asia/Kuala_Lumpur')).isoformat(),
                  'architecture':arch,'build_host':platform.platform(),'libc':platform.libc_ver(),
                  'profile':profile,'files':{},
                  'contents':'client' if cross else 'host and client',
                  'scope':'Local host build; incompatible Linux distributions must rebuild from source. System media libraries/drivers are not bundled.',
                  'excluded':'No host/client profiles, credentials, personal game data, recordings, emulator or old launcher binaries.'}
        for path in sorted(temporary.rglob('*')):
            if path.is_file():manifest['files'][str(path.relative_to(temporary))]=sha(path)
        (temporary/'manifest.json').write_text(json.dumps(manifest,indent=2)+'\n')
        (temporary/'README.txt').write_text('''MyGS receiver build

Add this directory's bin to PATH or invoke myclient directly: myclient --help.
Keep myclient and myinputv-guard together. This archive has no host.
SDL3, GStreamer and the hardware decoder plugins come from the system.
''' if cross else '''MyGS streaming local build

Add this directory's bin to PATH or invoke its binaries directly.
Run myhost doctor --verify to inspect actual runtime prerequisites.
Initialize a NEW private profile: myhost init /path/to/profile
Configure its catalog and LAN listen address, then myhost serve /path/to/profile.
New profiles prefer the included clocked producer when present. Certificate trust
is still verified at capture/connection; discovery does not authorize a device.
Keep all five executables together. The guardian, HID output helper, and Streamscope capture worker are required.
This archive contains current-host binaries, not a universal Linux installer.
Read STATUS.md for measured behavior and remaining hardware/product limits.
The temporary old launcher and Android APK are separate builds.
''')
        manifest['files']['README.txt']=sha(temporary/'README.txt')
        (temporary/'manifest.json').write_text(json.dumps(manifest,indent=2)+'\n')
        temporary.rename(output)
        return output
    except BaseException:
        shutil.rmtree(temporary,ignore_errors=True)
        raise

def main():
    p=argparse.ArgumentParser()
    p.add_argument('--profile',choices=('debug','release'),default='release')
    p.add_argument('--build',action='store_true')
    p.add_argument('--output',type=pathlib.Path)
    p.add_argument('--arch',choices=ARCHES,default=platform.machine(),help='Another architecture than this machine packages the client only, from target/<arch>-unknown-linux-gnu')
    p.add_argument('--gamescope-runtime',type=pathlib.Path,help='Verified private runtime to include (default: local/runtime/gamescope-pts when present)')
    a=p.parse_args()
    if a.build:
        args=['cargo','build','--manifest-path',str(ROOT/'Cargo.toml'),'-p','mygs-host']
        if a.arch==platform.machine():args.append('--bins')
        else:
            args+=['--target',f'{a.arch}-unknown-linux-gnu']
            for name in CLIENT_BINARIES:args+=['--bin',name]
        if a.profile=='release':args.append('--release')
        subprocess.run(args,check=True)
    stamp=datetime.datetime.now(ZoneInfo('Asia/Kuala_Lumpur')).strftime('%Y%m%d-%H%M%S')
    output=a.output or ROOT/'local/dist'/f'mygs-linux-{a.arch}-{stamp}'
    print(package(ROOT,a.profile,output,a.gamescope_runtime,a.arch))
if __name__=='__main__':main()
