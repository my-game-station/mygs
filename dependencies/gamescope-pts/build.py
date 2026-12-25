#!/usr/bin/env python3
"""Build a separately licensed private timestamped compositor, never system-install.
Requires system C/C++/Ninja/pkg-config and runtime development libraries. Wayland
protocol data comes from the checked-out MyGS dependency. When the system has the Vulkan
loader but no vulkan/vulkan.h, Khronos Vulkan-Headers at the loader's version are cloned
into the work directory, never installed, and only at a commit listed in VULKAN_HEADERS_COMMITS.
Meson is installed into the work directory from meson-requirements.txt with pinned hashes.
"""
import argparse,hashlib,json,os,pathlib,shutil,subprocess,sys
import tempfile
HERE=pathlib.Path(__file__).resolve().parent
REPO=HERE.parents[1]
STREAMSCOPE_URL = 'https://github.com/my-game-station/streamscope.git'
STREAMSCOPE_COMMIT = '7ce83c16580ef59b2971e0dfa04b667091ab5ef4'
SUBMODULES=['subprojects/wlroots','subprojects/libliftoff','subprojects/vkroots','subprojects/libdisplay-info','src/reshade','thirdparty/SPIRV-Headers']
VULKAN_HEADERS_URL='https://github.com/KhronosGroup/Vulkan-Headers.git'
# Tag -> commit, checked against the clone: a tag can move. Add a loader version after checking its commit.
VULKAN_HEADERS_COMMITS={'v1.4.363':'6802bb4733b63ed5efd3adb308a6c885ef180ea1','v1.4.370':'ca4ece43971296ea761ab4d80425b2bdc142db71'}
# wayland-protocols 1.49, the revision the legacy Sunshine submodule pins.
WAYLAND_PROTOCOLS_URL='https://gitlab.freedesktop.org/wayland/wayland-protocols.git';WAYLAND_PROTOCOLS_TAG='1.49';WAYLAND_PROTOCOLS_COMMIT='ee78491a237eaff9389a0ccf8680521d074407d3'
def rewrite_includedir(text,include):
    """Point a pkg-config file's includedir at a private header directory."""
    out=[f'includedir={include}' if line.startswith('includedir=') else line for line in text.splitlines()]
    if not any(line.startswith('includedir=') for line in out):raise RuntimeError('vulkan.pc has no includedir')
    return '\n'.join(out)+'\n'
def check_vulkan_headers(tag,rev):
    if tag not in VULKAN_HEADERS_COMMITS:raise RuntimeError(f'No pinned Vulkan-Headers commit for {tag}; add it to VULKAN_HEADERS_COMMITS')
    if rev!=VULKAN_HEADERS_COMMITS[tag]:raise RuntimeError(f'Refusing unexpected Vulkan-Headers revision for {tag}; use a fresh work directory')
def run(*args,**kw):return subprocess.run([str(a)for a in args],check=True,**kw)
def output(*args):return subprocess.check_output([str(a)for a in args],text=True).strip()

def prepare_source(source):
    """Fetch the pinned fork commit and refuse unexpected source contents."""
    def verify(checkout):
        if output('git', '-C', checkout, 'rev-parse', 'HEAD') != STREAMSCOPE_COMMIT:
            raise RuntimeError('Refusing unexpected Streamscope revision; use a fresh work directory')
        if output('git', '-C', checkout, 'status', '--porcelain', '--untracked-files=no',
                  '--ignore-submodules=untracked'):
            raise RuntimeError('Refusing Streamscope source with unexpected tracked edits')

    if source.exists():
        verify(source)
        return

    with tempfile.TemporaryDirectory(prefix='streamscope-', dir=source.parent) as temporary:
        checkout = pathlib.Path(temporary) / 'source'
        run('git', 'init', '--quiet', checkout)
        run('git', '-C', checkout, 'fetch', '--depth', '1', '--no-tags',
            STREAMSCOPE_URL, STREAMSCOPE_COMMIT)
        run('git', '-C', checkout, 'checkout', '--quiet', '--detach', 'FETCH_HEAD')
        verify(checkout)
        checkout.rename(source)

def stage_runtime(source, build, prefix):
    """Stage one existing build without rebuilding or changing any other runtime."""
    source,build,prefix=map(pathlib.Path,(source,build,prefix))
    prefix.mkdir(parents=True,exist_ok=True,mode=0o700)
    (prefix/'bin').mkdir(exist_ok=True)
    # The compositor the user sees is Streamscope: its process name comes from this file name.
    for built,staged in [('gamescope','streamscope'),('gamescopereaper','gamescopereaper'),('gamescopectl','gamescopectl')]:shutil.copy2(build/'src'/built,prefix/'bin'/staged)
    (prefix/'bin/gamescope').unlink(missing_ok=True)
    # Keep the WSI manifest's loader path relative to the manifest itself.
    # Proton/native games receive this private data directory from the wrapper.
    wsi=prefix/'share/vulkan/implicit_layer.d'
    wsi.mkdir(parents=True,exist_ok=True)
    manifest_path,=list((build/'layer').glob('VkLayer_FROG_gamescope_wsi.*.json'))
    manifest=json.loads(manifest_path.read_text())
    library=pathlib.Path(manifest['layer']['library_path']).name
    shutil.copy2(build/'layer'/library,wsi/library)
    manifest['layer']['library_path']='./'+library
    (wsi/manifest_path.name).write_text(json.dumps(manifest,indent=2)+'\n')
    for directory in ['scripts','looks']:shutil.copytree(source/directory,prefix/'share/gamescope'/directory,dirs_exist_ok=True)
    notices=prefix/'share/licenses/gamescope-pts';notices.mkdir(parents=True,exist_ok=True);shutil.copy2(source/'LICENSE',notices/'UPSTREAM_LICENSE')
    for directory in SUBMODULES+['subprojects/glm','subprojects/stb']:
        dependency=source/directory
        for name in ['LICENSE','LICENSE.md','LICENSE.txt','COPYING','copying.txt']:
            if(dependency/name).is_file():shutil.copy2(dependency/name,notices/(directory.replace('/','_')+'_'+name))
    # Runtime discovery/package expect this stable entry point. Resolve resources
    # beside the wrapper, so moving the entire prefix never uses a build-host path.
    wrapper=prefix/'bin/gamescope-mygs'
    wrapper.write_text('''#!/bin/sh
set -eu
mygs_compositor_bin="$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)"
export PATH="$mygs_compositor_bin:$PATH"
export XDG_DATA_DIRS="$mygs_compositor_bin/../share:${XDG_DATA_DIRS:-/usr/local/share:/usr/share}"
export GAMESCOPE_SCRIPT_PATH="$mygs_compositor_bin/../share/gamescope/scripts"
exec "$mygs_compositor_bin/streamscope" "$@"
''')
    wrapper.chmod(0o755)
    shutil.copy2(source/'LICENSE',prefix/'UPSTREAM_LICENSE')
    return prefix/'bin/streamscope'

# The base system: glibc, the C++ runtime, GPU drivers and the desktop session's client libraries,
# plus the small libraries those share. They stay the system's so the GPU driver and the session
# see one copy. Every other library is copied into the runtime's lib folder (DT_RPATH
# $ORIGIN/../lib), so a distro soname bump (libdisplay-info 0.3 to 0.4) cannot stop Streamscope starting.
BASE=('linux-vdso','ld-linux','libc.so','libm.so','libdl.so','libpthread.so','librt.so','libresolv.so','libutil.so','libmvec.so',
      'libstdc++.so','libgcc_s.so','libvulkan.so','libGL','libEGL','libOpenGL','libgbm.so','libdrm','libwayland-','libX','libxcb',
      'libxkbcommon','libSM.so','libICE.so','libpipewire-0.3','libspa','libudev.so','libsystemd.so','libdbus-1','libcap.so','libffi.so',
      'libz.so','libzstd.so','liblzma.so','libbz2.so','libexpat.so','libelf.so','liblz4.so','libglib-2.0','libgobject-2.0','libgio-2.0',
      'libgmodule-2.0','libpcre2-8','libuuid.so','libblkid.so','libmount.so','libasound.so','libpulse','libgcrypt','libgpg-error',
      'libcrypto.so','libssl.so')
RPATH_LINK='-Wl,--disable-new-dtags,-rpath,$ORIGIN/../lib'
def is_base(soname):return os.path.basename(soname).startswith(BASE)
def needed(path):
    dynamic=subprocess.run(['readelf','-d',str(path)],capture_output=True,text=True,check=True).stdout
    return [line.split('[',1)[1].rstrip(']') for line in dynamic.splitlines() if '(NEEDED)' in line]
def resolved(path):
    """ldd's soname -> file, with None for a library it cannot find."""
    found={}
    for line in subprocess.run(['ldd',str(path)],capture_output=True,text=True,check=True).stdout.splitlines():
        if '=>' not in line:continue
        name,target=(part.strip() for part in line.split('=>',1))
        found[name]=None if target.startswith('not found') else target.split(' (',1)[0]
    return found

def bundle_libraries(prefix,programs):
    """Copy every library outside BASE that the programs load, and what those load, into prefix/lib."""
    lib=pathlib.Path(prefix)/'lib';shutil.rmtree(lib,ignore_errors=True);lib.mkdir(parents=True,mode=0o755)
    where={};queue=[]
    for program in programs:where.update(resolved(program));queue+=needed(program)
    bundled={}
    while queue:
        soname=queue.pop()
        if soname in bundled or is_base(soname):continue
        source=where.get(soname)
        if source is None:raise RuntimeError(f'Cannot bundle {soname}: the build host cannot find it')
        bundled[soname]=os.path.realpath(source);shutil.copy2(bundled[soname],lib/soname);queue+=needed(source)
    return dict(sorted(bundled.items()))

def bundle_notices(prefix,libraries):
    """Copy each bundled library's licence files from its system package; `libraries` is soname -> system file."""
    notices=pathlib.Path(prefix)/'share/licenses/gamescope-pts';notices.mkdir(parents=True,exist_ok=True);packages={}
    query=['pacman','-Qqo'] if shutil.which('pacman') else ['rpm','-qf','--qf','%{NAME}'] if shutil.which('rpm') else None
    for soname,source in libraries.items():
        owner=subprocess.run(query+[source],capture_output=True,text=True) if query else None
        package=owner.stdout.strip().splitlines()[0] if owner and owner.returncode==0 and owner.stdout.strip() else None
        packages[soname]=package
        licences=pathlib.Path('/usr/share/licenses')/package if package else None
        if licences and licences.is_dir():
            for file in licences.iterdir():
                if file.is_file():shutil.copy2(file,notices/f'lib_{package}_{file.name}')
    return packages

def check_runtime(prefix,paths):
    """Refuse a runtime whose programs miss a library or load one from the system that is not base."""
    lib=str(pathlib.Path(prefix).absolute()/'lib')+'/';problems=[]
    for path in paths:
        for soname,target in resolved(path).items():
            if target is None:problems.append(f'{path.name}: {soname} => not found')
            elif not is_base(soname) and not os.path.realpath(target).startswith(lib):problems.append(f'{path.name}: {soname} => {target}')
    if problems:raise RuntimeError('Refusing a runtime with missing libraries or system copies of libraries it must bundle:\n'+'\n'.join(problems))

def main():
    parser=argparse.ArgumentParser();parser.add_argument('--work-dir',type=pathlib.Path,default=pathlib.Path.home()/'.cache/mygs-gamescope-pts-build');parser.add_argument('--output',type=pathlib.Path,default=REPO/'local/runtime/gamescope-pts');parser.add_argument('--jobs',type=int,default=4);parser.add_argument('--test-hooks',action='store_true',help='diagnostic hooks and logging, for the owner\'s machines only');args=parser.parse_args()
    work=args.work_dir.absolute();prefix=args.output.absolute();work.mkdir(parents=True,exist_ok=True,mode=0o700);prefix.mkdir(parents=True,exist_ok=True,mode=0o700)
    source=work/'source';build=work/'build';deps=work/'sdk';pc=deps/'lib/pkgconfig';pc.mkdir(parents=True,exist_ok=True)
    prepare_source(source)
    run('git','-C',source,'submodule','update','--init','--depth','1',*SUBMODULES)
    tools=work/'tools'
    if not(tools/'bin/meson').exists():run(sys.executable,'-m','venv',tools);run(tools/'bin/pip','install','--require-hashes','-r',HERE/'meson-requirements.txt')
    meson=tools/'bin/meson';env=os.environ.copy();env['PKG_CONFIG_PATH']=f'{pc}:{deps}/share/pkgconfig:'+env.get('PKG_CONFIG_PATH','')
    protocols=work/'wayland-protocols'
    if not(protocols/'meson.build').is_file():run('git','clone','--depth','1','--branch',WAYLAND_PROTOCOLS_TAG,WAYLAND_PROTOCOLS_URL,protocols)
    if output('git','-C',protocols,'rev-parse','HEAD')!=WAYLAND_PROTOCOLS_COMMIT:raise RuntimeError('Refusing unexpected wayland-protocols revision; use a fresh work directory')
    if not(work/'protocols-build/meson-private/coredata.dat').exists():run(meson,'setup',work/'protocols-build',protocols,f'--prefix={deps}','-Dtests=false')
    run(meson,'install','-C',work/'protocols-build')
    vulkan_pc=pathlib.Path(output('pkg-config','--variable=pcfiledir','vulkan'))/'vulkan.pc'
    text=vulkan_pc.read_text()
    vulkan_headers_source='system';vulkan_headers_rev=None
    if not(pathlib.Path(output('pkg-config','--variable=includedir','vulkan'))/'vulkan/vulkan.h').exists():
        headers=work/'vulkan-headers';tag='v'+output('pkg-config','--modversion','vulkan')
        check_vulkan_headers(tag,VULKAN_HEADERS_COMMITS.get(tag))
        if not(headers/'include/vulkan/vulkan.h').is_file():run('git','clone','--depth','1','--branch',tag,VULKAN_HEADERS_URL,headers)
        vulkan_headers_rev=output('git','-C',headers,'rev-parse','HEAD');check_vulkan_headers(tag,vulkan_headers_rev)
        text=rewrite_includedir(text,headers/'include')
        vulkan_headers_source=VULKAN_HEADERS_URL
    (pc/'vulkan.pc').write_text(text)
    if not(build/'meson-private/coredata.dat').exists():
        run(meson,'setup',build,source,f'--prefix={prefix}','--buildtype=release','-Dpipewire=enabled','-Dinput_emulation=enabled','-Denable_openvr_support=false','-Denable_gamescope_wsi_layer=true','-Denable_tests=false','-Ddrm_backend=enabled','-Dbenchmark=disabled','-Dwlroots:werror=false',f'-Dc_args=-I{deps}/include',f'-Dcpp_args=-I{deps}/include',env=env)
    # Reconfigure old private build directories previously built without WSI.
    run(meson,'configure',build,'-Denable_gamescope_wsi_layer=true',f'-Dc_link_args={RPATH_LINK}',f'-Dcpp_link_args={RPATH_LINK}',f"-Dmygs_test_hooks={'true' if args.test_hooks else 'false'}",env=env)
    family=output('uname','-m')
    run('ninja','-C',build,f'-j{args.jobs}','src/gamescope','src/gamescopereaper','src/gamescopectl',f'layer/libVkLayer_FROG_gamescope_wsi_{family}.so',env=env)
    stage_runtime(source,build,prefix)
    programs=[prefix/'bin'/name for name in ['streamscope','gamescopereaper','gamescopectl']]
    bundled=bundle_libraries(prefix,programs);notices=bundle_notices(prefix,bundled)
    check_runtime(prefix,programs+list((prefix/'share/vulkan/implicit_layer.d').glob('*.so')))
    artifact=prefix/'bin/streamscope';manifest={'fork':STREAMSCOPE_URL,'commit':STREAMSCOPE_COMMIT,'binary_sha256':hashlib.sha256(artifact.read_bytes()).hexdigest(),'binary':str(artifact),'features':'PipeWire/EIS/headless/Wayland/SDL+DRM, native WSI layer, no OpenVR','ready_capture_default':True,'test_hooks':args.test_hooks,'ready_capture_compatibility_override':'MYGS_CAPTURE_ON_READY=0','timestamp_origin':'CLOCK_MONOTONIC snapshot-request or GPU-capture-complete (explicit node tag); never physical presentation','submodules':output('git','-C',source,'submodule','status'),'wayland_protocols_source':str(protocols),'vulkan_headers_source':vulkan_headers_source,'vulkan_headers_rev':vulkan_headers_rev,'bundled_libraries':notices}
    (prefix/'provenance.json').write_text(json.dumps(manifest,indent=2));print(json.dumps(manifest,indent=2))
if __name__=='__main__':main()
