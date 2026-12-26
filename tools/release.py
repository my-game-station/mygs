#!/usr/bin/env python3
"""Build the MyGS release files for the version in this tree: an RPM, a deb, an Arch package,
an AppImage, a tar and the phone and TV APKs, with SHA256SUMS, in local/dist/release-<version>/, and the AUR package
that downloads the Arch package in its aur/ folder. --publish attaches the files to a
new draft GitHub release (no tag is made until the draft is published)."""
import argparse
import base64
import hashlib
import io
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import tomllib
import urllib.request
import zipfile

ROOT = Path(__file__).resolve().parents[1]
PACKAGING = ROOT / 'packaging'
sys.path.insert(0, str(ROOT / 'tools'))
sys.path.insert(0, str(ROOT / 'apps/desktop/tools'))
import client_updates  # noqa: E402
import collect_notices  # noqa: E402
import package_tool  # noqa: E402
import package_steam  # noqa: E402
import package_steam_core  # noqa: E402
import streaming_bundle  # noqa: E402

REPOSITORY = 'my-game-station/mygs'
HOST_PROGRAMS = ('myhost', 'capture-station', 'myguardian', 'myclient', 'myinputv-guard')
STORE_TOOLS = {'epic': 'legendary', 'gog': 'gogdl', 'amazon': 'nile'}
NATIVE = 'apps/desktop-native/Cargo.toml'
SIGN_IN = 'apps/sign-in/Cargo.toml'


# The names install.py gives these files, so both layouts look alike.
def tool_files(tool):
    return {tool: tool, 'LICENSE': f'{tool}.LICENSE', 'provenance.json': f'{tool}.provenance.json'}


STEAM_FILES = {'mygs-steam-helper': 'mygs-steam-helper', 'THIRD_PARTY_NOTICES.txt': 'steam.THIRD_PARTY_NOTICES.txt',
               'BUN_LICENSE.md': 'steam.BUN_LICENSE.md', 'source.tar.gz': 'steam.source.tar.gz',
               'provenance.json': 'steam.provenance.json'}
APPIMAGE_RUNTIME = ('https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-x86_64',
                    '2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d')
TOOLS_IMAGE = 'mygs-release-tools:fedora45'
TOOLS_DOCKERFILE = 'FROM fedora:45\nRUN dnf -y install rpm-build squashfs-tools && dnf clean all\n'
ARCH_IMAGE = 'archlinux:base-devel'
# Where every package puts the staged tree; mygs.spec and PKGBUILD use the same path.
PREFIX = 'usr/lib/mygs'
# Debian has no automatic library requirements without dpkg-shlibdeps, so they are named here.
# Streaming also needs the GStreamer plugins (capture, encode, decode), pactl for the game's
# private audio sink, and libseat and LuaJIT for the bundled Gamescope.
# shortcut: the glibc of the build machine's libm, by hand; read it from the programs when builds move to a container.
DEB_DEPENDS = ('libc6 (>= 2.44)', 'python3', 'util-linux', 'coreutils', 'hicolor-icon-theme',
               # WebKitGTK is used by mygs-sign-in.
               'libwebkit2gtk-4.1-0', 'libvulkan1', 'libegl1', 'libgl1', 'libxkbcommon0',
               'libxkbcommon-x11-0', 'libwayland-client0', 'libx11-6', 'libx11-xcb1',
               'libxcb1', 'libxcursor1', 'libxi6', 'libxrandr2',
               'libgstreamer1.0-0', 'libgstreamer-plugins-base1.0-0', 'libgstreamer-plugins-bad1.0-0',
               'gstreamer1.0-plugins-base', 'gstreamer1.0-plugins-good', 'gstreamer1.0-plugins-bad',
               'gstreamer1.0-libav', 'gstreamer1.0-pipewire', 'pulseaudio-utils', 'libseat1', 'libluajit-5.1-2',
               'libsdl3-0', 'libei1', 'libudev1', 'liblzma5', 'libxmu6',
               # The host runs these; the other systems always have them.
               'curl', 'gstreamer1.0-tools',
               # Emulator add-ons draw with it.
               'libopengl0')
# 32-bit Windows games: what Proton's 32-bit Wine loads from the system and does not
# bundle, as (Arch, Fedora provide, Debian) names. Printing, ODBC, smart cards, USB, V4L2 and pcap are
# left out. The packages also need a 32-bit Vulkan and OpenGL driver.
WINE32_LIBRARIES = (
    ('lib32-libx11', 'libX11', 'libx11-6'),
    ('lib32-libxext', 'libXext', 'libxext6'),
    ('lib32-libxfixes', 'libXfixes', 'libxfixes3'),
    ('lib32-libxi', 'libXi', 'libxi6'),
    ('lib32-libxrandr', 'libXrandr', 'libxrandr2'),
    ('lib32-libxcursor', 'libXcursor', 'libxcursor1'),
    ('lib32-libxcomposite', 'libXcomposite', 'libxcomposite1'),
    ('lib32-libxrender', 'libXrender', 'libxrender1'),
    ('lib32-libxinerama', 'libXinerama', 'libxinerama1'),
    ('lib32-libxxf86vm', 'libXxf86vm', 'libxxf86vm1'),
    ('lib32-libpulse', 'pulseaudio-libs', 'libpulse0'),
    ('lib32-freetype2', 'freetype', 'libfreetype6'),
    ('lib32-fontconfig', 'fontconfig', 'libfontconfig1'),
    ('lib32-gnutls', 'gnutls', 'libgnutls30t64'),
    ('lib32-libglvnd', 'libglvnd-glx', 'libgl1'),
    ('lib32-libglvnd', 'libglvnd-egl', 'libegl1'),
    ('lib32-vulkan-icd-loader', 'vulkan-loader', 'libvulkan1'),
)
DEB_DEPENDS += tuple(f'{deb}:i386' for _, _, deb in WINE32_LIBRARIES) + ('mesa-vulkan-drivers:i386', 'libgl1-mesa-dri:i386')
# Controller access for the person at the machine; every package installs it and reloads udev.
UDEV_RULE = '70-mygs-controllers.rules'
DEB_POSTINST = ('#!/bin/sh\nset -e\nif [ "$1" = configure ] && command -v udevadm >/dev/null; then\n'
                '  udevadm control --reload-rules || true\n'
                '  udevadm trigger --subsystem-match=hidraw --subsystem-match=misc || true\nfi\n')


def source_version(root=ROOT):
    """The one version every part carries; a tree where they differ is refused."""
    versions = {
        'Cargo.toml': tomllib.loads((root / 'Cargo.toml').read_text())['workspace']['package']['version'],
        NATIVE: tomllib.loads((root / NATIVE).read_text())['package']['version'],
        'apps/android/build.gradle':
            re.search(r"mygsVersionName = '([^']+)'", (root / 'apps/android/build.gradle').read_text()).group(1),
    }
    if len(set(versions.values())) != 1:
        raise SystemExit(f'The version differs between files: {versions}')
    return versions['Cargo.toml']


def rpm_version(version):
    """RPM forbids '-' in Version; '~' also sorts a pre-release before its release."""
    return version.replace('-', '~')


def deb_version(version):
    """Debian sorts '~' before the empty string too, so a pre-release reads as in RPM."""
    return rpm_version(version)


def arch_version(version):
    """pkgver forbids '-'; with it removed, vercmp sorts 0.28.0testing.1 before 0.28.0."""
    return version.replace('-', '')


def package_lists():
    """What each package asks for, by system: check-system compares it with what is installed. glibc it looks at itself."""
    depends = re.search(r'^depends=\((.*?)\)$', re.sub(r'(?m)^\s*#.*\n', '', (PACKAGING / 'PKGBUILD').read_text()), re.S | re.M)
    # Without the choices between drivers, which are more than one word.
    requires = re.findall(r'^Requires: +(\S+)$', (PACKAGING / 'mygs.spec').read_text(), re.M)
    return {'arch': re.findall(r"'([^']+)'", depends.group(1)),
            'fedora': [name.replace('%{?_isa}', '(x86-64)') for name in requires],
            'debian': [name for name in DEB_DEPENDS if not name.startswith('libc6 ')]}


def build_id(root, version):
    head = subprocess.run(['git', '-C', str(root), 'rev-parse', '--short=12', 'HEAD'],
                          check=True, capture_output=True, text=True).stdout.strip()
    dirty = subprocess.run(['git', '-C', str(root), 'status', '--porcelain', '--untracked-files=no'],
                           check=True, capture_output=True, text=True).stdout.strip()
    return f'{version}-{head}' + ('-dirty' if dirty else '')


def run(command, cwd, env=None):
    print('+', ' '.join(map(str, command)), flush=True)
    subprocess.run(list(map(str, command)), cwd=cwd, env=env, check=True)


def android_env(env, rustup):
    """Toolchain variables for a private rustup: DIR/rustup and DIR/cargo, or the older single DIR."""
    rustup = Path(rustup)
    home, cargo = (rustup / 'rustup', rustup / 'cargo') if (rustup / 'rustup').is_dir() else (rustup, rustup)
    return dict(env, RUSTUP_HOME=str(home), CARGO_HOME=str(cargo), PATH=f'{cargo}/bin:{env["PATH"]}')


MYNAV = 'mynav.exe'


def build_mynav(root, env):
    target = 'x86_64-pc-windows-gnullvm'
    sdk = subprocess.check_output([sys.executable, 'dependencies/llvm-mingw/fetch.py'],
                                  cwd=root, text=True).strip()
    run(['cargo', 'build', '--release', '--locked', '-p', 'mss-mynav', '--target', target],
        root, dict(env, PATH=f'{sdk}:{env["PATH"]}'))
    release = release_dir(root)
    shutil.copy2(release.parent / target / 'release' / MYNAV, release / MYNAV)


def neutral_paths(root, home=None):
    """Compiler settings that keep this machine's folders out of the programs. The last match counts."""
    names = ((home or Path.home(), '/build'), (root, '/build/mygs'))
    prefix_map = ' '.join(f'-ffile-prefix-map={folder}={name}' for folder, name in names)
    return {'RUSTFLAGS': ' '.join(f'--remap-path-prefix={folder}={name}' for folder, name in names),
            'CFLAGS': prefix_map, 'CXXFLAGS': prefix_map}


def refuse_home_paths(files, home=None):
    """A published program names no folder of the person who built it."""
    home = f'{home or Path.home()}/'.encode()
    named = []
    for path in files:
        data = path.read_bytes()
        if path.suffix == '.apk':
            with zipfile.ZipFile(path) as apk:
                data = b''.join(apk.read(name) for name in apk.namelist())
        if home in data:
            named.append(path.name)
    if named:
        raise SystemExit(f'These files name the home folder of this machine: {", ".join(sorted(named))}')


SIGNING = Path.home() / '.config/mygs-signing/android-signing.env'


def signing_env(folder, source=None):
    """The Android signing key for Gradle: from the environment, else from the key file, put into `folder`."""
    if os.environ.get('MYGS_ANDROID_KEYSTORE'):
        return {}
    source = source or SIGNING
    if not source.is_file():
        raise SystemExit(f'The Android signing key is missing: {source}')
    values = dict(line.split('=', 1) for line in source.read_text().splitlines() if '=' in line)
    names = ('MYGS_ANDROID_KEY_ALIAS', 'MYGS_ANDROID_KEYSTORE_PASSWORD', 'MYGS_ANDROID_KEYSTORE_BASE64')
    if missing := [name for name in names if not values.get(name)]:
        raise SystemExit(f'{source} has no {", ".join(missing)}')
    store = Path(folder) / 'mygs-android.p12'
    with os.fdopen(os.open(store, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600), 'wb') as out:
        out.write(base64.b64decode(values['MYGS_ANDROID_KEYSTORE_BASE64']))
    return {'MYGS_ANDROID_KEYSTORE': str(store), 'MYGS_ANDROID_KEY_ALIAS': values['MYGS_ANDROID_KEY_ALIAS'],
            'MYGS_ANDROID_KEYSTORE_PASSWORD': values['MYGS_ANDROID_KEYSTORE_PASSWORD']}


def android_notices(root):
    """The licence texts of the Rust libraries inside the Android apps, as one asset of the receiver."""
    metadata = json.loads(subprocess.run(
        ['cargo', 'metadata', '--locked', '--format-version', '1', '--filter-platform', 'aarch64-linux-android',
         '--manifest-path', str(root / 'Cargo.toml')], check=True, capture_output=True, text=True).stdout)
    target = root / 'apps/android/receiver/src/main/assets/licenses/rust.txt'
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_text(collect_notices.single_text(metadata, 'mygs-android'))


def build(root, android_rustup=None):
    # The packaging steps below start compilers of their own, so the whole process gets these.
    os.environ.update(neutral_paths(root))
    # The invoking build slot covers all children, including the Steam helper's Bun build.
    env = dict(os.environ)
    run(['cargo', 'build', '--release', '--locked', '-p', 'mygs-host', '--bins'], root, env)
    build_mynav(root, android_env(env, android_rustup) if android_rustup else env)
    for manifest in (NATIVE, SIGN_IN):
        run(['cargo', 'build', '--release', '--locked', '--manifest-path', manifest,
             '--target-dir', str(release_dir(root).parent)], root, env)
    resources = root / 'local/desktop-resources'
    for folder, tool in STORE_TOOLS.items():
        package_tool.prepare(tool, resources / folder)
    package_steam.prepare(resources / 'steam')
    package_steam_core.prepare(resources / 'steam-runtime')
    android = android_env(env, android_rustup) if android_rustup else dict(env)
    android_notices(root)
    with tempfile.TemporaryDirectory(prefix='.signing-') as folder:
        android.update(signing_env(folder))
        run(['./gradlew', '--no-daemon', ':phone:assembleRelease', ':tv:assembleTvRelease', ':tv:assembleLauncherRelease'],
            root / 'apps/android', android)


def collect_cargo_notices(manifest, output):
    metadata = subprocess.run(['cargo', 'metadata', '--locked', '--format-version', '1', '--manifest-path', str(manifest)],
                              check=True, capture_output=True, text=True).stdout
    collect_notices.collect(json.loads(metadata), output)


def normalize(tree):
    """Packages install for every user: readable files, and links that stay inside the tree."""
    for path in [tree, *tree.rglob('*')]:
        if path.is_symlink():
            if not path.resolve().is_relative_to(tree.resolve()):
                raise SystemExit(f'A link leaves the package: {path}')
            continue
        executable = path.is_dir() or path.stat().st_mode & 0o111
        path.chmod(0o755 if executable else 0o644)


def refuse_test_hooks(runtime):
    """A release has no diagnostic hooks."""
    if json.loads((runtime / 'provenance.json').read_text()).get('test_hooks'):
        raise ValueError('This Streamscope build has test hooks')


def release_dir(root):
    return root / os.environ.get('CARGO_TARGET_DIR', 'target') / 'release'


def stage(root, output, build, gamescope_runtime=None, notices=True):
    # Stage the native app, its sign-in helper, and host and store support.
    release = release_dir(root)
    app, sign_in = (release / name for name in ('mygs', 'mygs-sign-in'))
    host = {name: release / name for name in HOST_PROGRAMS}
    resources = root / 'local/desktop-resources'
    for path in (app, sign_in, *host.values()):
        if not path.is_file() or not os.access(path, os.X_OK):
            raise SystemExit(f'Build executable {path.name} first: {path}')
    for folder, tool in STORE_TOOLS.items():
        package_tool.validate_bundle(tool, resources / folder)
    package_steam.validate_bundle(resources / 'steam', check_bun=False)
    package_steam_core.validate_bundle(resources / 'steam-runtime')
    libexec = output / 'libexec'
    libexec.mkdir(parents=True)
    for executable in (app, sign_in):
        shutil.copy2(executable, output / executable.name)
    shutil.copy2(root / 'assets/brand/png/app-icon-color.png', output / 'icon.png')
    shutil.copy2(release / MYNAV, libexec / MYNAV)
    for name, executable in host.items():
        shutil.copy2(executable, libexec / name)
    # Keep the size reporters beside the host for Follow the game.
    streaming_bundle.copy_layer(release / 'vulkan-layer', libexec / 'vulkan-layer')
    runtime = streaming_bundle.discover_runtime(host['myhost'], gamescope_runtime)
    if runtime is None:
        print('No Gamescope runtime found: Gamescope capture will use the system gamescope.', file=sys.stderr)
    else:
        streaming_bundle.copy_runtime(runtime, libexec / 'gamescope-pts')
        streaming_bundle.check_runtime_libraries(libexec / 'gamescope-pts')
    for folder, tool in STORE_TOOLS.items():
        for source, name in tool_files(tool).items():
            shutil.copy2(resources / folder / source, libexec / name)
    for source, name in STEAM_FILES.items():
        shutil.copy2(resources / 'steam' / source, libexec / name)
    shutil.copytree(resources / 'steam-runtime', libexec / 'steam-runtime', symlinks=True)
    (output / 'bin').mkdir()
    for name in ('mygs-desktop', 'check-system', 'install-update'):
        shutil.copy2(PACKAGING / name, output / 'bin' / name)
    (output / 'share/packages').mkdir(parents=True)
    for system, names in package_lists().items():
        (output / 'share/packages' / system).write_text('\n'.join(names) + '\n')
    shutil.copy2(PACKAGING / 'app.mygs.desktop.desktop', output / 'share/app.mygs.desktop.desktop')
    (output / 'share/streamscope.desktop').write_text(streaming_bundle.DESKTOP_ENTRY)
    shutil.copy2(root / 'packaging/udev' / UDEV_RULE, output / 'share' / UDEV_RULE)
    licenses = output / 'licenses'
    licenses.mkdir()
    shutil.copy2(root / "mss/mynav/LICENSE-Xalia", licenses)
    # The crate ships no licence text for collect_notices to find.
    shutil.copy2(root / "platform/extension/LICENSE-backhand", licenses)
    shutil.copy2(root / 'LICENSE', licenses / 'MyGS-MIT.txt')
    shutil.copy2(root / 'LICENSES.md', licenses / 'LICENSES.md')
    if notices:
        collect_cargo_notices(root / 'Cargo.toml', licenses / 'third-party/host')
        collect_cargo_notices(root / NATIVE, licenses / 'third-party/desktop')
        collect_cargo_notices(root / SIGN_IN, licenses / 'third-party/sign-in')
    (output / 'BUILD_ID').write_text(build + '\n')
    refuse_home_paths(p for p in output.rglob('*') if p.is_file())
    normalize(output)
    return output


def tools_image():
    if subprocess.run(['docker', 'image', 'inspect', TOOLS_IMAGE], capture_output=True).returncode:
        subprocess.run(['docker', 'build', '-t', TOOLS_IMAGE, '-'], input=TOOLS_DOCKERFILE.encode(), check=True)


def in_container(mounts, script, image=TOOLS_IMAGE):
    """Run a shell script in a tools image (Fedora by default), offline, as this user."""
    command = ['docker', 'run', '--rm', '--network=none', '--user', f'{os.getuid()}:{os.getgid()}', '-e', 'HOME=/work', '-e', 'TMPDIR=/work']
    for source, target, mode in mounts:
        command += ['-v', f'{source}:{target}:{mode}']
    subprocess.run(command + [image, 'sh', '-euc', script], check=True)


def build_rpm(tree, version, dist):
    with tempfile.TemporaryDirectory(prefix='.rpm-', dir=dist) as work:
        in_container([(tree, '/payload', 'ro'), (PACKAGING, '/packaging', 'ro'),
                      (work, '/work', 'rw'), (dist, '/out', 'rw')],
                     'rpmbuild -bb --quiet --define "_topdir /work/rpm" --define "_tmppath /work" --define "payload /payload" '
                     f'--define "mygs_version {rpm_version(version)}" /packaging/mygs.spec\n'
                     'cp /work/rpm/RPMS/x86_64/*.rpm /out/')


def install_root(tree, root):
    """The system layout the deb installs, the same as mygs.spec and PKGBUILD. No
    systemd unit: the app writes ~/.config/systemd/user/mygs-host.service per user."""
    shutil.copytree(tree, root / PREFIX, symlinks=True)
    (root / 'usr/bin').mkdir(parents=True)
    (root / 'usr/bin/mygs').symlink_to('../lib/mygs/bin/mygs-desktop')
    for source, target in ((tree / 'share/app.mygs.desktop.desktop', 'usr/share/applications/app.mygs.desktop.desktop'),
                           (tree / 'share/streamscope.desktop', 'usr/share/applications/streamscope.desktop'),
                           (tree / 'icon.png', 'usr/share/icons/hicolor/256x256/apps/app.mygs.desktop.png'),
                           (PACKAGING / 'mygs.firewalld.xml', 'usr/lib/firewalld/services/mygs.xml'),
                           (tree / 'share' / UDEV_RULE, f'usr/lib/udev/rules.d/{UDEV_RULE}')):
        (root / target).parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(source, root / target)
    normalize(root)
    return root


def deb_control(version, installed_kib):
    return (f'Package: mygs\nVersion: {deb_version(version)}-1\nArchitecture: amd64\n'
            f'Maintainer: MyGS <https://github.com/{REPOSITORY}/issues>\nInstalled-Size: {installed_kib}\n'
            f'Depends: {", ".join(DEB_DEPENDS)}\nSection: games\nPriority: optional\n'
            f'Homepage: https://github.com/{REPOSITORY}\n'
            'Description: MyGS game launcher and game streaming host\n'
            ' MyGS is one place for every game: a launcher for Steam, Epic, emulators and local\n'
            ' games, plus game streaming between your devices.\n')


def tar_bytes(entries, mode):
    """A tar of (name, path or bytes) owned by root, as dpkg expects."""
    def owned(info):
        info.uid = info.gid = 0
        info.uname = info.gname = 'root'
        return info
    buffer = io.BytesIO()
    # dpkg refuses the headers of Python's default format.
    with tarfile.open(fileobj=buffer, mode=mode, format=tarfile.GNU_FORMAT) as archive:
        for name, value, *file_mode in entries:
            if isinstance(value, bytes):
                info = owned(tarfile.TarInfo(name))
                info.size, info.mode = len(value), file_mode[0] if file_mode else 0o644
                archive.addfile(info, io.BytesIO(value))
            else:
                archive.add(value, arcname=name, filter=owned)
    return buffer.getvalue()


def build_deb(tree, version, dist):
    """dpkg-deb's format (an ar of debian-binary, control and data tars), written directly so the
    deb needs no Debian tools image."""
    with tempfile.TemporaryDirectory(prefix='.deb-', dir=dist) as work:
        root = install_root(tree, Path(work) / 'root')
        files = sorted(p for p in root.rglob('*') if p.is_file() and not p.is_symlink())
        sums = ''.join(f'{hashlib.md5(p.read_bytes()).hexdigest()}  {p.relative_to(root)}\n' for p in files)
        size = -(-sum(p.stat().st_size for p in files) // 1024)
        control = tar_bytes([('./control', deb_control(version, size).encode()), ('./md5sums', sums.encode()),
                             ('./postinst', DEB_POSTINST.encode(), 0o755)], 'w:gz')
        members = [('debian-binary', b'2.0\n'), ('control.tar.gz', control), ('data.tar.xz', tar_bytes([('.', root)], 'w:xz'))]
    target = dist / f'mygs_{deb_version(version)}-1_amd64.deb'
    with target.open('wb') as stream:
        stream.write(b'!<arch>\n')
        for name, data in members:
            stream.write(f'{name:<16}{0:<12}{0:<6}{0:<6}{"100644":<8}{len(data):<10}`\n'.encode())
            stream.write(data + (b'\n' if len(data) % 2 else b''))
    return target


def pkgbuild(version):
    return (PACKAGING / 'PKGBUILD').read_text().replace('@PKGVER@', arch_version(version))


def build_arch(tree, version, dist):
    with tempfile.TemporaryDirectory(prefix='.arch-', dir=dist) as work:
        (Path(work) / 'PKGBUILD').write_text(pkgbuild(version))
        shutil.copy2(PACKAGING / 'mygs.firewalld.xml', work)
        shutil.copy2(PACKAGING / 'mygs.install', work)
        in_container([(tree, '/payload', 'ro'), (work, '/work', 'rw'), (dist, '/out', 'rw')],
                     'cd /work && MYGS_PAYLOAD=/payload PKGDEST=/out BUILDDIR=/work/makepkg SRCDEST=/work/src '
                     'makepkg --nodeps --noconfirm', image=ARCH_IMAGE)


def aur_pkgbuild(version, package):
    """The AUR's mygs-bin: the published Arch package under its own name, with the same dependencies."""
    text = pkgbuild(version)
    fields = text[text.index('pkgver='):text.index('package() {')].replace('install=mygs.install', 'install=mygs-bin.install').rstrip()
    with package.open('rb') as stream:
        digest = hashlib.file_digest(stream, 'sha256').hexdigest()
    return (f'# Maintainer: MyGS <https://github.com/{REPOSITORY}/issues>\n'
            'pkgname=mygs-bin\n' + fields +
            "\nprovides=('mygs')\nconflicts=('mygs')\n"
            f"source=('https://github.com/{REPOSITORY}/releases/download/v{version}/{package.name}')\n"
            f"sha256sums=('{digest}')\n\n"
            'package() {\n  cp -a "$srcdir/usr" "$pkgdir/"\n}\n')


def build_aur(version, dist):
    """dist/aur/ holds the files of the AUR repository mygs-bin."""
    aur = dist / 'aur'
    aur.mkdir()
    (aur / 'PKGBUILD').write_text(aur_pkgbuild(version, next(dist.glob('*.pkg.tar.*'))))
    shutil.copy2(PACKAGING / 'mygs.install', aur / 'mygs-bin.install')
    in_container([(aur, '/work', 'rw')], 'cd /work && makepkg --printsrcinfo >.SRCINFO', image=ARCH_IMAGE)


def build_tar(tree, version, dist):
    name = f'mygs-{version}'
    with tempfile.TemporaryDirectory(prefix='.tar-', dir=dist) as work:
        shutil.copytree(tree, Path(work) / name, symlinks=True)
        shutil.copy2(PACKAGING / 'install.sh', Path(work) / name / 'install.sh')
        in_container([(work, '/work', 'ro'), (dist, '/out', 'rw')],
                     f'cd /work && tar --sort=name --owner=0 --group=0 --numeric-owner -cf - {name} '
                     f'| zstd -q -T0 -15 -o /out/{name}-linux-x86_64.tar.zst', image=ARCH_IMAGE)


def appimage_runtime():
    url, digest = APPIMAGE_RUNTIME
    cache = Path(os.environ.get('XDG_CACHE_HOME') or Path.home() / '.cache') / 'mygs-release'
    path = cache / f'appimage-runtime-{digest[:16]}'
    if not path.is_file():
        cache.mkdir(parents=True, exist_ok=True)
        with urllib.request.urlopen(url, timeout=120) as response:
            data = response.read()
        if hashlib.sha256(data).hexdigest() != digest:
            raise SystemExit(f'The AppImage runtime from {url} does not match its pinned checksum')
        staged = path.with_suffix('.part')
        staged.write_bytes(data)
        staged.replace(path)
    data = path.read_bytes()
    if hashlib.sha256(data).hexdigest() != digest:
        raise SystemExit(f'The cached AppImage runtime is damaged; delete {path}')
    return data


def build_appimage(tree, version, dist):
    runtime = appimage_runtime()
    with tempfile.TemporaryDirectory(prefix='.appimage-', dir=dist) as work:
        appdir = Path(work) / 'AppDir'
        shutil.copytree(tree, appdir / 'mygs', symlinks=True)
        shutil.copy2(PACKAGING / 'AppRun', appdir / 'AppRun')
        shutil.copy2(PACKAGING / 'app.mygs.desktop.desktop', appdir / 'app.mygs.desktop.desktop')
        shutil.copy2(tree / 'icon.png', appdir / 'app.mygs.desktop.png')
        (appdir / '.DirIcon').symlink_to('app.mygs.desktop.png')
        normalize(appdir)
        in_container([(work, '/work', 'rw')],
                     'mksquashfs /work/AppDir /work/image.squashfs -all-root -noappend -comp zstd -quiet -no-progress')
        target = dist / f'MyGS-{version}-x86_64.AppImage'
        with target.open('wb') as stream:
            stream.write(runtime)
            with (Path(work) / 'image.squashfs').open('rb') as image:
                shutil.copyfileobj(image, stream)
    target.chmod(0o755)
    return target


def launcher_apk(root):
    return root / 'apps/android/tv/build/outputs/apk/launcher/release/tv-launcher-release.apk'


def copy_apks(root, version, dist):
    # Validate and copy into dist only; install_host.sh / client_updates.py fill the live update directory.
    try:
        with tempfile.TemporaryDirectory(prefix='.apks-', dir=dist) as scratch:
            client_updates.publish(root, client_updates.built_apks(root, 'release'), version, dist, Path(scratch))
        # MyGS Launcher is not on the update channel (hosts serve only MyGS TV and the phone app): a release file only.
        launcher = dist / f'mygs-tv-launcher-{version}.apk'
        shutil.copyfile(launcher_apk(root), launcher)
        client_updates.metadata(launcher, 'app.mygs.launcher', version, client_updates.sdk_tools(root))
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        raise SystemExit(f'Android APKs: {error}')
    refuse_home_paths(dist.glob('*.apk'))


def write_sums(dist):
    files = sorted(p for p in dist.iterdir() if p.is_file() and p.name not in ('SHA256SUMS', 'RELEASE_NOTES.md'))
    lines = []
    for path in files:
        value = hashlib.sha256()
        with path.open('rb') as stream:
            for chunk in iter(lambda: stream.read(1024 * 1024), b''):
                value.update(chunk)
        lines.append(f'{value.hexdigest()}  {path.name}\n')
    (dist / 'SHA256SUMS').write_text(''.join(lines))


def release_notes(version, dist):
    rpm = next(dist.glob('*.rpm')).name
    deb = next(dist.glob('*.deb')).name
    arch = next(dist.glob('*.pkg.tar.*')).name
    return f'''MyGS {version}

Install one file:

- Fedora and other RPM systems: `sudo dnf install ./{rpm}`, then open MyGS from the menu
  (or run `mygs`).
- Arch, CachyOS and other pacman systems: enable `[multilib]` in `/etc/pacman.conf` and run
  `sudo pacman -Sy`, then `sudo pacman -U ./{arch}`.
- Ubuntu 26.10 or newer (not Debian 13 or Ubuntu 26.04, their glibc is older): `sudo dpkg --add-architecture i386 && sudo apt update`,
  then `sudo apt install ./{deb}`.
- Any other Linux: `chmod +x MyGS-{version}-x86_64.AppImage` and run it. The first run copies
  MyGS to `~/.local/opt/mygs-appimage/`, because the host keeps running after the window closes.
- Without a package or an AppImage: `tar xf mygs-{version}-linux-x86_64.tar.zst`, then
  `./mygs-{version}/install.sh`. It installs for your user only, into `~/.local/opt/mygs-desktop/`.
  Do the same with a newer download to update, or press Update in MyGS. `install.sh --uninstall` removes it.
- Android phone: `mygs-phone-{version}.apk`. Android TV: `mygs-tv-{version}.apk`,
  or `mygs-tv-launcher-{version}.apk` to make MyGS the TV's home screen.

MyGS tells you about a new version and installs it when you say so; the system asks for your password for a package.
Quit MyGS from the tray before installing an update by hand. The desktop uses the system's Vulkan and
OpenGL loaders, xkbcommon, Wayland and X11. Its sign-in helper uses WebKitGTK. The packages
also depend on GStreamer and its plugins, pactl, SDL3 and libei.
They also install the controller rule for DualSense and joined players, and the 32-bit
libraries Proton needs for 32-bit Windows games. The AppImage and the tar need all of those from
the system: on their first start or installation they name what is missing and the command that
installs it. Check downloads against `SHA256SUMS`.

MyGS needs glibc 2.44 or newer: Fedora 45, Ubuntu 26.10, or a current Arch or CachyOS. Playing and streaming
also need a processor with AVX2.
'''


def releases_json(releases):
    """What the app reads at updates/releases.json: the published releases of GitHub's list, without the rest."""
    keep = [{'tag_name': r['tag_name'], 'prerelease': r['prerelease'], 'html_url': r['html_url'],
             'assets': [{key: a[key] for key in ('name', 'browser_download_url', 'digest')} for a in r['assets']]}
            for r in releases if not r['draft']]
    return json.dumps(keep, indent=1) + '\n'


def publish(root, version, dist, notes):
    head = subprocess.run(['git', '-C', str(root), 'rev-parse', 'HEAD'], check=True, capture_output=True, text=True).stdout.strip()
    files = sorted(p for p in dist.iterdir() if p.is_file() and p.name != 'RELEASE_NOTES.md')
    command = ['gh', 'release', 'create', f'v{version}', '--repo', REPOSITORY, '--draft', '--target', head,
               '--title', f'MyGS {version}', '--notes-file', notes, *files]
    if '-' in version:
        command.append('--prerelease')
    run(command, root)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--build', action='store_true', help='Build the host, the app and the APKs first')
    parser.add_argument('--android-rustup', type=Path, help='RUSTUP_HOME and CARGO_HOME with the Android targets')
    parser.add_argument('--gamescope-runtime', type=Path, help='Gamescope runtime to include (default: local/runtime/gamescope-pts)')
    parser.add_argument('--output', type=Path, help='Default: local/dist/release-<version>')
    parser.add_argument('--publish', action='store_true', help='Create a draft GitHub release with the files')
    parser.add_argument('--notes', type=Path, help='Release notes for --publish (default: the generated RELEASE_NOTES.md)')
    parser.add_argument('--update-list', action='store_true',
                        help='Print updates/releases.json for the website from the published releases, and stop')
    args = parser.parse_args()
    if args.update_list:
        listed = subprocess.run(['gh', 'api', f'repos/{REPOSITORY}/releases?per_page=30'], check=True, capture_output=True, text=True)
        print(releases_json(json.loads(listed.stdout)), end='')
        return
    version = source_version()
    build_name = build_id(ROOT, version)
    if args.publish and build_name.endswith('-dirty'):
        parser.error('Commit the tree before publishing: the release must match a commit')
    dist = args.output or ROOT / f'local/dist/release-{version}'
    if dist.exists():
        parser.error(f'{dist} already exists')
    # Check the Gamescope runtime before the long build, with the path stage() will pick.
    runtime = streaming_bundle.discover_runtime(release_dir(ROOT) / 'myhost', args.gamescope_runtime)
    if runtime is not None:
        try:
            streaming_bundle.validate_runtime(runtime)
            refuse_test_hooks(runtime)
        except ValueError as error:
            parser.error(f'{runtime}: {error}. Pass --gamescope-runtime with the pinned Streamscope build')
    if args.build:
        build(ROOT, args.android_rustup)
    for tool in ('docker', 'git'):
        if not shutil.which(tool):
            parser.error(f'{tool} is required')
    try:
        client_updates.sdk_tools(ROOT)
    except ValueError as error:
        parser.error(str(error))
    for module, apk in client_updates.built_apks(ROOT, 'release').items():
        if not apk.is_file():
            parser.error(f'Build the {module} APK first: {apk}')
    if not launcher_apk(ROOT).is_file():
        parser.error(f'Build the launcher APK first: {launcher_apk(ROOT)}')
    tools_image()
    dist.mkdir(parents=True)
    try:
        with tempfile.TemporaryDirectory(prefix='.stage-', dir=dist) as work:
            tree = stage(ROOT, Path(work) / 'mygs', build_name, args.gamescope_runtime)
            build_rpm(tree, version, dist)
            build_deb(tree, version, dist)
            build_arch(tree, version, dist)
            build_appimage(tree, version, dist)
            build_tar(tree, version, dist)
        build_aur(version, dist)
        copy_apks(ROOT, version, dist)
        write_sums(dist)
        (dist / 'RELEASE_NOTES.md').write_text(release_notes(version, dist))
    except BaseException:
        # A half-written release folder would block the next run.
        shutil.rmtree(dist, ignore_errors=True)
        raise
    print(f'Release files for {build_name} in {dist}')
    if args.publish:
        publish(ROOT, version, dist, args.notes or dist / 'RELEASE_NOTES.md')


if __name__ == '__main__':
    main()
