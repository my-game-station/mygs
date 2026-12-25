"""Validate and stage Streamscope and the game's Vulkan and OpenGL size reporters."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import shutil
import subprocess
import sys

# Keep these build identities available when just apps/desktop/tools is copied to a
# target machine. The package tests compare them with the project's builder.
GAMESCOPE_FORK = 'https://github.com/my-game-station/streamscope.git'
GAMESCOPE_COMMIT = '7ce83c16580ef59b2971e0dfa04b667091ab5ef4'
LAYER_LIBRARY = 'libVkLayer_MYGS_capture.so'
LAYER_MANIFEST = 'VkLayer_MYGS_capture.json'
# The OpenGL size reporter: 64-bit beside the layer, 32-bit (optional build) in i386/.
GL_LIBRARY = 'libmygs_gl_capture.so'
GL_LIBRARY_32 = 'i386/libmygs_gl_capture.so'
LAYER_LIBRARY_32 = 'i386/libVkLayer_MYGS_capture.so'
LAYER_MANIFEST_32 = 'i386/VkLayer_MYGS_capture_32.json'
REPO = Path(__file__).resolve().parents[3]


def require_file(path, executable=False):
    if path.is_symlink() or not path.is_file() or (executable and not os.access(path, os.X_OK)):
        raise ValueError(f'Missing or invalid streaming component: {path}')


def validate_layer(directory):
    if directory.is_symlink() or not directory.is_dir():
        raise ValueError(f'Missing vulkan-layer directory: {directory}')
    for name in (LAYER_LIBRARY, LAYER_MANIFEST, GL_LIBRARY):
        require_file(directory / name)
    if (directory / GL_LIBRARY_32).exists() or (directory / GL_LIBRARY_32).is_symlink():
        require_file(directory / GL_LIBRARY_32)
    layer = json.loads((directory / LAYER_MANIFEST).read_text()).get('layer') or {}
    if layer.get('name') != 'VK_LAYER_MYGS_capture' or layer.get('library_path') != './' + LAYER_LIBRARY:
        raise ValueError('Vulkan capture manifest must reference the bundled MyGS library')


def copy_layer(source, target):
    validate_layer(source)
    target.mkdir()
    for name in (LAYER_LIBRARY, LAYER_MANIFEST, GL_LIBRARY):
        shutil.copy2(source / name, target / name)
    for name in (GL_LIBRARY_32, LAYER_LIBRARY_32, LAYER_MANIFEST_32):
        if (source / name).is_file():
            (target / 'i386').mkdir(exist_ok=True)
            shutil.copy2(source / name, target / name)


def discover_runtime(host, explicit=None):
    if explicit is not None:
        return Path(explicit)
    directory = Path(host).resolve().parent
    candidates = [directory / 'gamescope-pts', directory.parent / 'libexec/gamescope-pts']
    if directory.parent == REPO / 'target':
        candidates.append(REPO / 'local/runtime/gamescope-pts')
    return next((candidate for candidate in candidates if candidate.exists() or candidate.is_symlink()), None)


def validate_runtime(source):
    if source.is_symlink() or not source.is_dir():
        raise ValueError(f'Missing Gamescope runtime: {source}')
    for entry in source.rglob('*'):
        if entry.is_symlink() or not (entry.is_file() or entry.is_dir()):
            raise ValueError(f'Unexpected link or special file in Gamescope runtime: {entry}')
    for name in ('streamscope', 'gamescope-mygs', 'gamescopereaper'):
        require_file(source / 'bin' / name, executable=True)
    require_file(source / 'UPSTREAM_LICENSE')
    require_file(source / 'share/licenses/gamescope-pts/UPSTREAM_LICENSE')
    require_file(source / 'provenance.json')
    provenance = json.loads((source / 'provenance.json').read_text())
    with (source / 'bin/streamscope').open('rb') as binary:
        digest = hashlib.file_digest(binary, 'sha256').hexdigest()
    if (provenance.get('commit') != GAMESCOPE_COMMIT or provenance.get('fork') != GAMESCOPE_FORK
            or provenance.get('binary_sha256') != digest):
        raise ValueError('Gamescope binary or source provenance does not match this MyGS build')
    arch = platform.machine()
    wsi = source / 'share/vulkan/implicit_layer.d'
    manifest = wsi / f'VkLayer_FROG_gamescope_wsi.{arch}.json'
    library = f'libVkLayer_FROG_gamescope_wsi_{arch}.so'
    require_file(manifest)
    require_file(wsi / library)
    layer = json.loads(manifest.read_text()).get('layer') or {}
    if layer.get('name') != f'VK_LAYER_FROG_gamescope_wsi_{arch}' or layer.get('library_path') != './' + library:
        raise ValueError('Gamescope WSI manifest must reference the bundled library')
    for name in ('scripts', 'looks'):
        if not any(p.is_file() for p in (source / 'share/gamescope' / name).rglob('*')):
            raise ValueError(f'Missing Gamescope {name}')


def check_runtime_libraries(runtime):
    binaries = [runtime / 'bin/streamscope', runtime / 'bin/gamescopereaper',
                runtime / f'share/vulkan/implicit_layer.d/libVkLayer_FROG_gamescope_wsi_{platform.machine()}.so']
    for binary in binaries:
        probe = subprocess.run(['ldd', str(binary.resolve())], capture_output=True, text=True, timeout=10)
        missing = [line.strip() for line in (probe.stdout + probe.stderr).splitlines() if 'not found' in line]
        if missing or probe.returncode:
            raise ValueError(f'Cannot load {binary.name}: ' + (', '.join(missing) or 'dynamic loader check failed'))


def copy_runtime(source, target):
    validate_runtime(source)
    target.mkdir()
    for name in ('bin', 'lib', 'share', 'licenses', 'UPSTREAM_LICENSE', 'provenance.json'):
        item = source / name
        if item.is_dir():
            shutil.copytree(item, target / name)
        elif item.is_file():
            shutil.copy2(item, target / name)
    validate_runtime(target)


# Name and icon for the Streamscope window: its Wayland app_id is streamscope, which the
# file name matches. The icon is the MyGS theme icon, which install.py and the packages install.
# No StartupWMClass: KDE Plasma matches it against the process name before the app_id, so
# `streamscope` would claim every game window that wears its own identity.
DESKTOP_ENTRY = '''[Desktop Entry]
Type=Application
Name=Streamscope
Exec=true
Icon=app.mygs.desktop
NoDisplay=true
Terminal=false
'''


def write_desktop_entry(home):
    apps = home / '.local/share/applications'
    apps.mkdir(parents=True, exist_ok=True)
    (apps / 'streamscope.desktop').write_text(DESKTOP_ENTRY)


if __name__ == '__main__':
    # install_host.sh writes the entry only once the install is committed.
    if sys.argv[1:] == ['--desktop-entry']:
        write_desktop_entry(Path.home())
        raise SystemExit
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('host', type=Path)
    parser.add_argument('layer', type=Path)
    parser.add_argument('stage', type=Path)
    parser.add_argument('--gamescope-runtime', type=Path)
    args = parser.parse_args()
    try:
        copy_layer(args.layer, args.stage / 'vulkan-layer')
        selected = discover_runtime(args.host, args.gamescope_runtime)
        if selected is not None:
            copy_runtime(selected, args.stage / 'gamescope-pts')
            check_runtime_libraries(args.stage / 'gamescope-pts')
    except (OSError, ValueError) as error:
        parser.exit(1, str(error) + '\n')
