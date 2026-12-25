#!/usr/bin/env python3
"""Install the desktop shell and explicitly supplied native components for this user."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import shlex
import socket
import subprocess
import sys
import tempfile
import time
from package_epic import DEFAULT_DESTINATION, validate_bundle
import package_steam
import package_tool
import package_steam_core
import streaming_bundle

from install_layout import (
    APP_ID, DESKTOP_ENTRY, HOST_UNIT, WRAPPERS, autostart_path, control_socket,
    desktop_root, host_cache, host_libexec,
)


def unique_backup_dir(backups: Path) -> Path:
    """A fresh backup directory even on same-second reruns."""
    stamp = time.strftime('%Y%m%d-%H%M%S')
    candidate = backups / stamp
    n = 1
    while True:
        try:
            candidate.mkdir(parents=True)
            return candidate
        except FileExistsError:
            candidate = backups / f'{stamp}-{n}'
            n += 1


def prune_backups(backups: Path, current: Path, keep=2):
    """Delete all but the newest `keep` backups. The current one and unknown entries stay."""
    dated = []
    for path in backups.iterdir():
        try:
            if path != current and not path.is_symlink() and path.is_dir():
                dated.append((json.loads((path / 'manifest.json').read_text())['created'], path))
        except (OSError, ValueError, KeyError, TypeError):
            continue
    for _, old in sorted(dated, reverse=True)[keep - 1:]:
        shutil.rmtree(old)


def _running_game(control: Path):
    """The game the host runs, or None when there is none or no host answers."""
    try:
        with socket.socket(socket.AF_UNIX) as client:
            client.settimeout(2)
            client.connect(str(control))
            client.sendall(b'{"type":"status"}\n')
            reply = b''
            while chunk := client.recv(65536):
                reply += chunk
        return json.loads(reply.split(b'\n', 1)[1])['running_game_id']
    except (FileNotFoundError, ConnectionRefusedError):
        return None
    except (OSError, ValueError, IndexError, KeyError, TypeError):
        raise SystemExit('Could not check whether a game is running. No files were replaced.') from None


def digest(path: Path) -> str:
    value = hashlib.sha256()
    with path.open('rb') as source:
        for chunk in iter(lambda: source.read(1024 * 1024), b''):
            value.update(chunk)
    return value.hexdigest()


def _refuse_running_components(install_roots, proc_root: Path = Path('/proc'), uid=None):
    """Refuse replacement of live installed components; never signal processes."""
    installed = [root.resolve() for root in install_roots]
    owner = os.geteuid() if uid is None else uid
    running = []
    for process in proc_root.iterdir():
        if not process.name.isdecimal():
            continue
        try:
            if process.stat().st_uid != owner:
                continue
            # A replaced executable retains its old installed path in procfs.
            executable = Path(os.readlink(process / 'exe').removesuffix(' (deleted)'))
        except (FileNotFoundError, ProcessLookupError, PermissionError):
            continue
        if executable.is_absolute() and any(executable.is_relative_to(root) for root in installed):
            running.append(int(process.name))
    if running:
        raise SystemExit(
            'MyGS installed components are still running (PIDs: '
            + ', '.join(map(str, sorted(running)))
            + '). Finish any pending progress decision and exit MyGS. '
            'Stop any remaining host, then rerun installation. '
            'No files were replaced.'
        )


LOG_DIR = Path.home() / '.local/share/mygs-desktop'


def host_spawn_env(home: Path):
    """The host's GPU and cache variables; `host_spawn_env` in the desktop bridge."""
    cache = host_cache(home)
    return [
        ('__NV_PRIME_RENDER_OFFLOAD', '1'),
        ('__VK_LAYER_NV_optimus', 'NVIDIA_only'),
        ('XDG_CACHE_HOME', str(cache)),
        ('__GL_SHADER_DISK_CACHE_PATH', str(cache / 'nvidia/GLCache')),
        ('CUDA_CACHE_PATH', str(cache / 'ComputeCache')),
        ('MESA_SHADER_CACHE_DIR', str(cache)),
    ]


def host_unit_text(host: Path, env) -> str:
    """The same bytes as `host_service::unit_text` in the desktop app."""
    def quoted(value: str, dollar: bool) -> str:
        value = value.replace('\\', '\\\\').replace('"', '\\"').replace('%', '%%').replace('\n', '\\n')
        return '"' + (value.replace('$', '$$') if dollar else value) + '"'
    text = ('[Unit]\nDescription=MyGS host\nStartLimitIntervalSec=60\nStartLimitBurst=5\n\n'
            '[Service]\nType=simple\n'
            f'ExecStart={quoted(str(host), True)} host\n'
            f'WorkingDirectory={str(host.parent).replace("%", "%%")}\n')
    for name, value in env:
        if name not in ('MYGS_HOST_SYSTEMCTL', 'MYGS_HOST_NO_AUTOSTART', 'TMPDIR'):
            text += f'Environment={quoted(f"{name}={value}", False)}\n'
    return text + ('Environment="TMPDIR=/tmp"\n'
                   f'StandardOutput=append:%h/.local/share/mygs-desktop/host.log\n'
                   f'StandardError=append:%h/.local/share/mygs-desktop/host.log\nRestart=on-failure\nRestartSec=2\n'
                   'CPUWeight=200\n')


def _systemctl(systemctl, *args) -> bool:
    """Run `systemctl --user`; False when it is missing, fails or hangs."""
    if not systemctl:
        return False
    try:
        return subprocess.run([systemctl, '--user', *args], stdin=subprocess.DEVNULL,
                              stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=120).returncode == 0
    except (OSError, subprocess.TimeoutExpired):
        return False


def _user_systemctl(systemctl=None):
    """The systemctl that reaches a user manager, or None (the installer then skips it)."""
    systemctl = systemctl or os.environ.get('MYGS_SYSTEMCTL', shutil.which('systemctl'))
    return systemctl if _systemctl(systemctl, 'show-environment') else None


def _stop_host_unit(systemctl) -> bool:
    """Stop the host unit when active, so its binaries can be replaced. True if stopped."""
    if not _systemctl(systemctl, 'is-active', '--quiet', HOST_UNIT):
        return False
    if not _systemctl(systemctl, 'stop', HOST_UNIT):
        raise SystemExit(f'Could not stop {HOST_UNIT}; no files were replaced.')
    return True


def _stop_tray(app: Path, timeout=120, env=None):
    """Ask a running tray to exit through Exit MyGS; the refusal check stays the last guard."""
    if not app.is_file():
        return False
    try:
        # "No running MyGS instance." with exit 0 means there was nothing to stop.
        result = subprocess.run([str(app), '--tray', '--quit'], stdin=subprocess.DEVNULL,
                                capture_output=True, text=True, timeout=timeout, env=env)
        failure = f'exit {result.returncode}' if result.returncode else ''
    except (OSError, subprocess.TimeoutExpired) as error:
        failure = str(error) or 'timed out'
    if failure:
        raise SystemExit(f'Could not exit MyGS ({failure}). No files were replaced.')
    return 'MyGS shutdown confirmed.' in result.stdout


def _stop_running_installation(root, proc_root: Path = Path('/proc'), systemctl=None, control: Path = None):
    """Stop the installed components and report whether the native app should restart."""
    # Stopping the host ends its game; never close a game someone is playing.
    if control and _running_game(control):
        raise SystemExit('A game is running; finish it before installing.')
    systemctl = _user_systemctl(systemctl)
    env = session_environment(systemctl, os.environ)
    restart_app = _stop_tray(root / 'mygs', env=env)
    if _stop_host_unit(systemctl):
        print(f'Stopped {HOST_UNIT}; MyGS starts it again when it opens.')
    _refuse_running_components([root], proc_root)
    return systemctl, restart_app, env


def _write_host_unit(unit_dir: Path, text: str, systemctl) -> bool:
    """Write the unit only when it changed and reload the user manager. True if written."""
    path = unit_dir / HOST_UNIT
    # The unit appends to this log; systemd refuses to start it while the folder is missing.
    LOG_DIR.mkdir(mode=0o700, parents=True, exist_ok=True)
    try:
        if path.read_text() == text:
            return False
    except (OSError, UnicodeDecodeError):
        pass
    unit_dir.mkdir(parents=True, exist_ok=True)
    staged = unit_dir / f'.{HOST_UNIT}.new'
    staged.write_text(text)
    staged.chmod(0o644)
    os.replace(staged, path)
    _systemctl(systemctl, 'daemon-reload')
    return True


def session_environment(systemctl, environ):
    """Use the desktop session's display and bus when invoked over SSH."""
    env = dict(environ)
    if not systemctl or env.get('DISPLAY') or env.get('WAYLAND_DISPLAY'):
        return env
    try:
        manager = subprocess.run([systemctl, '--user', 'show-environment'], capture_output=True,
                                 text=True, check=True, timeout=2)
    except (OSError, subprocess.SubprocessError):
        return env
    keys = {'DISPLAY', 'WAYLAND_DISPLAY', 'XAUTHORITY', 'DBUS_SESSION_BUS_ADDRESS',
            'XDG_SESSION_TYPE', 'XDG_CURRENT_DESKTOP', 'XDG_SESSION_DESKTOP'}
    for line in manager.stdout.splitlines():
        name, _, value = line.partition('=')
        if name in keys:
            try:
                words = shlex.split(value)
            except ValueError:
                continue
            if len(words) == 1:
                env[name] = words[0]
    return env


def start_installed_app(wrapper: Path, env=None, timeout=20):
    """Wait for the new process to own the iced app's session bus name."""
    with open(os.devnull, 'r+b') as devnull:
        child = subprocess.Popen([wrapper], stdin=devnull, stdout=devnull, stderr=devnull,
                                 start_new_session=True, env=env)
    deadline = time.monotonic() + timeout
    while child.poll() is None and time.monotonic() < deadline:
        try:
            owner = subprocess.run([
                'gdbus', 'call', '--session', '--dest', 'org.freedesktop.DBus',
                '--object-path', '/org/freedesktop/DBus', '--method',
                'org.freedesktop.DBus.GetConnectionUnixProcessID', f'{APP_ID}.Instance',
            ], capture_output=True, text=True, timeout=2, env=env)
            if owner.returncode == 0 and owner.stdout.strip() == f'(uint32 {child.pid},)':
                if child.poll() is None:
                    return
        except (OSError, subprocess.TimeoutExpired):
            pass
        time.sleep(0.2)
    raise SystemExit('Could not confirm MyGS startup. The rollback backup was retained.')


def desktop_exec(path: Path) -> str:
    # Quote the Exec argument, including % (field codes) and desktop-entry backslash escapes.
    escaped = str(path).replace('%', '%%')
    for char in ('\\', '"', '`', '$'):
        escaped = escaped.replace(char, '\\' + char)
    return '"' + escaped.replace('\\', '\\\\') + '"'


parser = argparse.ArgumentParser()
parser.add_argument('--binary', type=Path, required=True)
parser.add_argument('--sign-in-helper', type=Path, help='Default: mygs-sign-in beside --binary')
parser.add_argument('--icon', type=Path, required=True)
parser.add_argument('--host-binary', type=Path, help='myhost, installed to the host libexec directory')
parser.add_argument('--capture-worker', type=Path, help='capture-station, installed beside myhost')
parser.add_argument('--guardian', type=Path, help='myguardian, installed beside myhost (default: beside --host-binary)')
parser.add_argument('--vulkan-layer', type=Path, help='Vulkan and OpenGL size reporters (default: vulkan-layer beside --host-binary)')
parser.add_argument('--client-binary', type=Path, help='myclient; installs it and the executable myinputv-guard beside it')
parser.add_argument('--gamescope-runtime', type=Path, help='Optional private Gamescope runtime (default: discover beside the host or in the build tree)')
parser.add_argument('--epic-helper-dir', type=Path, default=DEFAULT_DESTINATION, help='Verified build-time Epic support package')
parser.add_argument('--steam-helper-dir', type=Path, default=package_steam.DEFAULT_DESTINATION, help='Verified build-time Steam support package')
parser.add_argument('--runtime-bundle', type=Path, default=package_steam_core.DEFAULT_DESTINATION, help='Verified self-contained Steam core helper package')
parser.add_argument('--store-tools-dir', type=Path, default=package_tool.RESOURCES,
                    help='Verified GOG and Amazon helper packages')
args = parser.parse_args()
sign_in = args.sign_in_helper or args.binary.parent / 'mygs-sign-in'
if not sign_in.is_file() or not os.access(sign_in, os.X_OK):
    parser.error('An executable mygs-sign-in must be supplied beside --binary or with --sign-in-helper')
store_packages = {'legendary': args.epic_helper_dir,
                  'gogdl': args.store_tools_dir / 'gog', 'nile': args.store_tools_dir / 'amazon'}
try:
    for tool in ('gogdl', 'nile'):
        package_tool.validate_bundle(tool, store_packages[tool])
except (OSError, ValueError) as error:
    parser.error(str(error))
if not args.binary.is_file() or not args.icon.is_file():
    parser.error('Binary and icon must exist')
client_guard = None
if args.client_binary:
    if not args.client_binary.is_file() or not os.access(args.client_binary, os.X_OK):
        parser.error('Native client must be an executable file')
    client_guard = args.client_binary.resolve().with_name('myinputv-guard')
    if not client_guard.is_file() or not os.access(client_guard, os.X_OK):
        parser.error('Matching executable myinputv-guard must be beside --client-binary')
try:
    package_steam_core.validate_bundle(args.runtime_bundle)
except (OSError, ValueError) as error:
    parser.error(str(error))
try:
    epic_package = validate_bundle(args.epic_helper_dir)
except (OSError, ValueError) as error:
    parser.error(str(error))
try:
    package_steam.validate_bundle(args.steam_helper_dir, check_bun=False)
    for dependency in ('flock','cat'):
        if not shutil.which(dependency):
            parser.error('Steam support requires util-linux and coreutils')
    probe = subprocess.run([str((args.steam_helper_dir / 'mygs-steam-helper').resolve()), '--playing-account'], stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=10)
    if probe.returncode:
        parser.error('Packaged Steam support cannot start; rebuild the package')
    json.loads(probe.stdout)
except (OSError,ValueError,subprocess.TimeoutExpired) as error:
    parser.error('Packaged Steam support is unavailable: ' + str(error))
# Not an error: the app still receives streams and plays local games without it.
if not shutil.which('pactl'):
    print('Warning: pactl is not installed. This device cannot host a stream until pulseaudio-utils (Fedora) or libpulse (Arch) is installed.', file=sys.stderr)
# The pinned upstream helper uses Python 3. Check it before replacing any files.
try:
    helper_check = subprocess.run([str((args.epic_helper_dir / 'legendary').resolve()), '--version'], capture_output=True, text=True, timeout=15)
    if helper_check.returncode or epic_package['version'] not in helper_check.stdout:
        parser.error('Packaged Epic support cannot start; check Python 3 and rebuild the package')
except (OSError, subprocess.TimeoutExpired):
    parser.error('Packaged Epic support cannot start; check Python 3 and rebuild the package')
# The pair and the Vulkan layer are installed together; the app starts myhost from there.
if not args.host_binary or not args.capture_worker:
    parser.error('--host-binary and --capture-worker are required')
if not args.host_binary.is_file() or not args.capture_worker.is_file():
    parser.error('myhost and capture-station must exist')
if not args.guardian:
    args.guardian = args.host_binary.resolve().with_name('myguardian')
if not args.guardian.is_file():
    parser.error(f'myguardian must exist: {args.guardian}')
if not args.vulkan_layer:
    args.vulkan_layer = args.host_binary.resolve().parent / 'vulkan-layer'
runtime_source = streaming_bundle.discover_runtime(args.host_binary, args.gamescope_runtime)
# Stage complete, checked inputs before stopping the installed app or host.
bundle_stage = tempfile.TemporaryDirectory(prefix='mygs-stream-bundles-')
stage = Path(bundle_stage.name)
try:
    streaming_bundle.copy_layer(args.vulkan_layer, stage / 'vulkan-layer')
    if runtime_source is not None:
        streaming_bundle.copy_runtime(runtime_source, stage / 'gamescope-pts')
        streaming_bundle.check_runtime_libraries(stage / 'gamescope-pts')
except (OSError, ValueError) as error:
    parser.error(str(error))
# Refuse deployment when the dynamic loader identifies missing libraries.
for executable in (args.binary, sign_in):
    check = subprocess.run(['ldd', str(executable.resolve())], capture_output=True, text=True)
    if check.returncode or 'not found' in check.stdout:
        raise SystemExit(f'Missing runtime libraries for {executable.name}; installation canceled:\n'
                         + check.stdout + check.stderr)
home = Path.home()
root = desktop_root(home)
bindir = home / '.local/bin'
libexec = host_libexec(home)
existing_desktop = (root / 'mygs').is_file()
for bundle in stage.iterdir():
    installed = libexec / bundle.name
    if installed.is_symlink() or any(item.is_symlink() for item in installed.rglob('*')):
        parser.error(f'Refusing linked installed streaming bundle: {installed}')
runtime = Path(os.environ.get('XDG_RUNTIME_DIR') or f'/run/user/{os.getuid()}')
control = control_socket(runtime)
systemctl, restart_app, session_env = _stop_running_installation(root, control=control)
config = Path(os.environ.get('XDG_CONFIG_HOME') or home / '.config')
unit_dir = config / 'systemd/user'
apps = home / '.local/share/applications'
desktop = apps / DESKTOP_ENTRY
autostart = autostart_path(config)
icon_path = home / '.local/share/icons/hicolor/256x256/apps' / f'{APP_ID}.png'
programs = {'myhost': args.host_binary, 'capture-station': args.capture_worker, 'myguardian': args.guardian}
if args.client_binary:
    programs.update({'myclient': args.client_binary, 'myinputv-guard': client_guard})


def add_mynav(host_binary, programs):
    mynav = host_binary.resolve().with_name('mynav.exe')
    if mynav.is_file():
        programs[mynav.name] = mynav


add_mynav(args.host_binary, programs)
helper_env = [('MYGS_LEGENDARY_BINARY', str(root / 'libexec/legendary')),
              ('MYGS_GOGDL_BINARY', str(root / 'libexec/gogdl')),
              ('MYGS_NILE_BINARY', str(root / 'libexec/nile')),
              ('MYGS_STEAM_HELPER_BINARY', str(root / 'libexec/mygs-steam-helper'))]
unit = host_unit_text(libexec / 'myhost', host_spawn_env(home) + helper_env)
wrapper = ('#!/bin/sh\nset -eu\nexport TMPDIR=/tmp\nexport MYGS_LAUNCHER_WRAPPER='
           + shlex.quote(str(bindir / 'mygs-desktop')) + '\n')
if args.client_binary:
    wrapper += 'export MYGS_CLIENT_BINARY=' + shlex.quote(str(libexec / 'myclient')) + '\n'
wrapper += 'exec ' + shlex.quote(str(root / 'mygs')) + ' "$@"\n'
exec_path = desktop_exec(bindir / 'mygs-desktop')
desktop_text = f"""[Desktop Entry]
Type=Application
Name=MyGS
Comment=Your games. Every screen.
Exec={exec_path}
Icon={root / 'icon.png'}
Categories=Game;
Terminal=false
StartupWMClass={APP_ID}
"""
autostart_text = ('[Desktop Entry]\nType=Application\nName=MyGS\nTerminal=false\n'
                  'X-GNOME-Autostart-enabled=true\n')
write_autostart = autostart.is_file() or not existing_desktop
if autostart.is_file():
    autostart_text = autostart.read_text()
# Preserve a previous choice to disable autostart and any desktop-specific settings.
autostart_lines = autostart_text.splitlines()
exec_line = f'Exec={exec_path} --tray'
if any(line.startswith('Exec=') for line in autostart_lines):
    autostart_lines = [exec_line if line.startswith('Exec=') else line for line in autostart_lines]
else:
    autostart_lines.insert(1, exec_line)
autostart_text = '\n'.join(autostart_lines) + '\n'

root.mkdir(parents=True, exist_ok=True)
bindir.mkdir(parents=True, exist_ok=True)
backups = root / 'backups'
backup = unique_backup_dir(backups)
manifest = []
created_files = []


def record(destination: Path, source: Path | bytes | None = None, label: str = ''):
    name = Path(label) / destination.name
    if destination.is_file():
        (backup / name).parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(destination, backup / name)
        manifest.append({'name': str(name), 'original': str(destination)})
    elif source is not None:
        checksum = digest(source) if isinstance(source, Path) else hashlib.sha256(source).hexdigest()
        created_files.append({'original': str(destination), 'sha256': checksum})


record(root / 'mygs', args.binary)
record(root / 'mygs-sign-in', sign_in)
record(root / 'icon.png', args.icon)
record(icon_path, args.icon, 'theme')
record(desktop, desktop_text.encode())
if write_autostart:
    record(autostart, autostart_text.encode(), 'autostart')
record(unit_dir / HOST_UNIT, unit.encode())
for name in WRAPPERS:
    record(bindir / name, wrapper.encode(), 'wrappers')
for name, source in programs.items():
    record(libexec / name, source, 'client' if name in ('myclient', 'myinputv-guard') else '')
if runtime_source is not None:
    record(apps / 'streamscope.desktop', streaming_bundle.DESKTOP_ENTRY.encode())
# Preserve removed/replaced files and record exact new files for guarded restore.
for bundle in stage.iterdir():
    installed = libexec / bundle.name
    for source in sorted(installed.rglob('*')):
        if source.is_file():
            name = Path(bundle.name) / source.relative_to(installed)
            (backup / name).parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(source, backup / name)
            manifest.append({'name': str(name), 'original': str(source)})
    for source in bundle.rglob('*'):
        destination = installed / source.relative_to(bundle)
        if source.is_file() and not destination.exists():
            created_files.append({'original': str(destination), 'sha256': digest(source)})
# Pinned store tools: (package directory, backup label, installed names).
store_tools = {
    tool: (directory, {tool: tool, 'LICENSE': f'{tool}.LICENSE', 'provenance.json': f'{tool}.provenance.json'})
    for tool, directory in store_packages.items()
}
steam_files = {'mygs-steam-helper': 'mygs-steam-helper', 'THIRD_PARTY_NOTICES.txt': 'steam.THIRD_PARTY_NOTICES.txt',
               'BUN_LICENSE.md': 'steam.BUN_LICENSE.md', 'source.tar.gz': 'steam.source.tar.gz',
               'provenance.json': 'steam.provenance.json'}
for tool, (package, files) in store_tools.items():
    for source, name in files.items():
        record(libexec / name, package / source, f'desktop-{tool}')
for source, name in steam_files.items():
    record(libexec / name, args.steam_helper_dir / source, 'desktop-steam')
installed = libexec / 'steam-runtime'
for source in sorted(installed.rglob('*')):
    if source.is_file():
        record(source, label=str(Path('desktop-steam-core') / source.parent.relative_to(installed)))
for source in args.runtime_bundle.rglob('*'):
    destination = installed / source.relative_to(args.runtime_bundle)
    if source.is_file() and not destination.exists():
        record(destination, source)

(backup / 'manifest.json').write_text(json.dumps({
    'created': time.time(), 'files': manifest, 'created_files': created_files,
}, indent=2))


def install_binary(source: Path, name: str, directory: Path = root, mode=0o755):
    directory.mkdir(parents=True, exist_ok=True)
    staged = directory / f'.{name}.new'
    shutil.copy2(source, staged)
    staged.chmod(mode)
    os.replace(staged, directory / name)


def install_directory(source: Path, directory: Path):
    """Swap a directory in: copy beside it, move the old one aside, rename, drop the old."""
    staged, old = directory.with_name(f'.{directory.name}.new'), directory.with_name(f'.{directory.name}.old')
    for leftover in (staged, old):
        shutil.rmtree(leftover, ignore_errors=True)
    directory.parent.mkdir(parents=True, exist_ok=True)
    shutil.copytree(source, staged)
    if directory.exists():
        os.replace(directory, old)
    try:
        os.replace(staged, directory)
    except OSError:
        if old.exists():
            os.replace(old, directory)
        raise
    shutil.rmtree(old, ignore_errors=True)


def install_client_pair():
    # Stage both supplied executables before publishing either one.
    libexec.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix='.client-pair-', dir=libexec) as staged:
        names = ('myclient', 'myinputv-guard')
        for name in names:
            install_binary(programs[name], name, Path(staged))
        for name in names:
            os.replace(Path(staged) / name, libexec / name)


install_binary(sign_in, 'mygs-sign-in')
install_binary(args.binary, 'mygs')
install_directory(args.runtime_bundle, libexec / 'steam-runtime')
for tool, (package, files) in store_tools.items():
    for source, name in files.items():
        install_binary(package / source, name, libexec, 0o755 if source == tool else 0o644)
for source, name in steam_files.items():
    install_binary(args.steam_helper_dir / source, name, libexec,
                   0o755 if source == 'mygs-steam-helper' else 0o644)


def copy_host_programs(programs, libexec):
    for name in programs.keys() - {'myclient', 'myinputv-guard'}:
        install_binary(programs[name], name, libexec)


copy_host_programs(programs, libexec)
for bundle in stage.iterdir():
    install_directory(bundle, libexec / bundle.name)
bundle_stage.cleanup()
if args.client_binary:
    install_client_pair()
_write_host_unit(unit_dir, unit, systemctl)
install_binary(args.icon, 'icon.png', mode=0o644)
install_binary(args.icon, icon_path.name, icon_path.parent, 0o644)


def write_entry(path, text, mode=0o644):
    path.parent.mkdir(parents=True, exist_ok=True)
    staged = path.with_name(f'.{path.name}.new')
    staged.write_text(text)
    staged.chmod(mode)
    os.replace(staged, path)


for name in WRAPPERS:
    write_entry(bindir / name, wrapper, 0o755)
write_entry(desktop, desktop_text)
if write_autostart:
    write_entry(autostart, autostart_text)
if runtime_source is not None:
    streaming_bundle.write_desktop_entry(home)
print(f'Installed MyGS at {root} (host in {libexec}); rollback copies: {backup}', flush=True)
if restart_app:
    start_installed_app(bindir / 'mygs-desktop', session_env)
prune_backups(backups, backup)
