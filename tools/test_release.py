#!/usr/bin/env python3
"""Release packaging checks without builds, Docker or network."""
import hashlib
import io
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tarfile
import tempfile
import time
import unittest
import zipfile
from unittest.mock import patch
import xml.etree.ElementTree as ElementTree

import release


class AndroidToolchain(unittest.TestCase):
    def test_split_layout_uses_rustup_and_cargo_folders(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / 'rustup').mkdir()
            env = release.android_env({'PATH': '/usr/bin'}, root)
            self.assertEqual(env['RUSTUP_HOME'], str(root / 'rustup'))
            self.assertEqual(env['CARGO_HOME'], str(root / 'cargo'))
            self.assertEqual(env['PATH'], f'{root / "cargo"}/bin:/usr/bin')

    def test_single_folder_layout_still_works(self):
        with tempfile.TemporaryDirectory() as directory:
            env = release.android_env({'PATH': '/usr/bin'}, Path(directory))
            self.assertEqual(env['RUSTUP_HOME'], directory)
            self.assertEqual(env['CARGO_HOME'], directory)
            self.assertEqual(env['PATH'], f'{directory}/bin:/usr/bin')


class Versions(unittest.TestCase):
    def test_every_part_carries_one_version(self):
        self.assertRegex(release.source_version(), r'^\d+\.\d+\.\d+')

    def test_a_differing_part_is_refused(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for name in ('Cargo.toml', release.NATIVE, 'apps/android/build.gradle'):
                (root / name).parent.mkdir(parents=True, exist_ok=True)
                shutil.copy2(release.ROOT / name, root / name)
            gradle = root / 'apps/android/build.gradle'
            gradle.write_text(gradle.read_text().replace("mygsVersionName = '", "mygsVersionName = '9"))
            with self.assertRaises(SystemExit):
                release.source_version(root)

    def test_rpm_pre_release_sorts_before_the_release(self):
        self.assertEqual(release.rpm_version('0.28.0-testing.1'), '0.28.0~testing.1')
        self.assertEqual(release.rpm_version('0.27.3'), '0.27.3')


    def test_deb_and_arch_pre_releases_sort_before_the_release(self):
        self.assertEqual(release.deb_version('0.28.0-testing.1'), '0.28.0~testing.1')
        self.assertEqual(release.arch_version('0.28.0-testing.1'), '0.28.0testing.1')
        self.assertEqual(release.arch_version('0.29.0'), '0.29.0')
        if shutil.which('vercmp'):
            out = subprocess.run(['vercmp', '0.28.0testing.1', '0.28.0'], check=True, capture_output=True, text=True)
            self.assertEqual(out.stdout.strip(), '-1')
        if shutil.which('dpkg'):
            subprocess.run(['dpkg', '--compare-versions', '0.28.0~testing.1-1', 'lt', '0.28.0-1'], check=True)


def staged_tree(directory):
    """The shape release.stage writes, with fixture bytes."""
    tree = Path(directory) / 'mygs'
    for name in ('libexec/mynav.exe', 'libexec/myhost', 'bin/mygs-desktop', 'mygs', 'mygs-sign-in'):
        (tree / name).parent.mkdir(parents=True, exist_ok=True)
        (tree / name).write_text('#!/bin/sh\n')
        (tree / name).chmod(0o755)
    (tree / 'share').mkdir()
    (tree / 'share/app.mygs.desktop.desktop').write_text('[Desktop Entry]\n')
    (tree / 'share/streamscope.desktop').write_text('[Desktop Entry]\n')
    shutil.copy2(release.ROOT / 'packaging/udev' / release.UDEV_RULE, tree / 'share' / release.UDEV_RULE)
    (tree / 'icon.png').write_bytes(b'png')
    (tree / 'libexec/steam-runtime').mkdir()
    (tree / 'libexec/steam-runtime/core.so').write_bytes(b'core')
    (tree / 'libexec/steam-runtime/link.so').symlink_to('core.so')
    return tree


SYSTEM_FILES = {'usr/bin/mygs', 'usr/share/applications/app.mygs.desktop.desktop',
                'usr/share/applications/streamscope.desktop',
                'usr/share/icons/hicolor/256x256/apps/app.mygs.desktop.png',
                'usr/lib/firewalld/services/mygs.xml', 'usr/lib/udev/rules.d/70-mygs-controllers.rules'}


def listing(root):
    return {str(p.relative_to(root)) for p in root.rglob('*') if not p.is_dir()}


def ar_members(data):
    assert data.startswith(b'!<arch>\n')
    offset, members = 8, {}
    while offset < len(data):
        header = data[offset:offset + 60]
        size = int(header[48:58])
        members[header[:16].decode().strip()] = data[offset + 60:offset + 60 + size]
        offset += 60 + size + size % 2
    return members


class BuildAndStage(unittest.TestCase):
    def test_release_builds_both_native_manifests(self):
        with patch.object(release, 'run') as run, patch.object(release.components.package_tool, 'prepare') as tools, \
                patch.object(release.build_box, 'run') as box:
            with patch.object(subprocess, 'check_output', return_value='/sdk'), patch.object(shutil, 'copy2'), \
                    patch.dict(os.environ), patch.object(release, 'android_notices') as notices, \
                    patch.object(release, 'signing_env', return_value={'MYGS_ANDROID_KEYSTORE': '/key'}):
                release.build(release.ROOT)
        notices.assert_called_once()
        self.assertEqual(tools.call_count, 3)
        self.assertEqual(run.call_args_list[-1].args[2]['MYGS_ANDROID_KEYSTORE'], '/key')
        # Every Linux program is built in the box. They are optimised as a whole; the Android build keeps its own settings.
        self.assertFalse([c for c in run.call_args_list if c.args[0][0] == 'cargo' and 'mss-mynav' not in c.args[0]])
        self.assertEqual({call.args[2].get('CARGO_PROFILE_RELEASE_LTO') for call in box.call_args_list}, {'fat'})
        self.assertEqual({call.args[2].get('CARGO_PROFILE_RELEASE_LTO') for call in run.call_args_list}, {None})
        commands = [call.args[0] for call in run.call_args_list] + [call.args[1] for call in box.call_args_list]
        self.assertTrue(any('mygs-host' in command for command in commands))
        self.assertTrue(any('mss-mynav' in c and 'x86_64-pc-windows-gnullvm' in c for c in commands))
        for manifest in (release.NATIVE, release.SIGN_IN):
            self.assertTrue(any(manifest in command and '--locked' in command for command in commands))
        # Look at arguments, not whole paths: a checkout or target folder may contain the word.
        self.assertFalse(any(str(part) == 'tauri' or 'src-tauri' in str(part) for command in commands for part in command))

    def test_the_play_bundle_is_built_without_the_updater_and_names_no_home_folder(self):
        with tempfile.TemporaryDirectory() as directory, patch.object(release, 'run') as run, patch.dict(os.environ), \
                patch.object(release, 'android_notices'), patch.object(release, 'signing_env', return_value={'MYGS_ANDROID_KEYSTORE': '/key'}):
            root = Path(directory)
            built = root / 'apps/android/phone/build/outputs/bundle/release/phone-release.aab'
            built.parent.mkdir(parents=True)
            with zipfile.ZipFile(built, 'w', zipfile.ZIP_DEFLATED) as bundle:
                bundle.writestr('base/dex/classes.dex', 'clean')
            release.build_play(root, '1.2.3', root / 'play')
            self.assertEqual(run.call_args.args[0][2:], ['-PmygsUpdates=false', ':phone:testDebugUnitTest', '--tests',
                                                         '*ManifestReadinessTest', ':phone:bundleRelease'])
            self.assertEqual(run.call_args.args[2]['MYGS_ANDROID_KEYSTORE'], '/key')
            self.assertEqual(sorted(p.name for p in (root / 'play').iterdir()), ['SHA256SUMS', 'mygs-phone-1.2.3.aab'])
            with zipfile.ZipFile(built, 'w', zipfile.ZIP_DEFLATED) as bundle:
                bundle.writestr('base/dex/classes.dex', f'{Path.home()}/source')
            with self.assertRaisesRegex(SystemExit, 'phone-release.aab'):
                release.build_play(root, '1.2.3', root / 'again')

    def test_stage_ships_the_app_its_helper_and_the_host_programs(self):
        from test_package_linux import layer_fixture
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with patch.dict(os.environ):
                build = release.release_dir(root)
                build.mkdir(parents=True)
                for name in ('mygs', 'mygs-sign-in', release.MYNAV, *release.HOST_PROGRAMS):
                    executable = build / name
                    executable.write_text(name)
                    executable.chmod(0o755)
                layer_fixture(build / 'vulkan-layer')
                for item in ('assets/brand/png/app-icon-color.png', 'LICENSE', 'LICENSES.md', 'mss/mynav/LICENSE-Xalia',
                             'platform/extension/LICENSE-backhand', 'assets/fonts/OFL.txt',
                             'packaging/udev/70-mygs-controllers.rules'):
                    path = root / item
                    path.parent.mkdir(parents=True, exist_ok=True)
                    shutil.copy2(release.ROOT / item, path)
                listed = root / 'stores/components.json'
                listed.parent.mkdir()
                listed.write_text('{"format": 1, "components": []}')
                with self.assertRaisesRegex(SystemExit, 'steam-helper: not in the list'):
                    release.stage(root, root / 'refused', 'test-build', notices=False)
                with patch.object(release.components, 'problems', return_value=[]):
                    stage = release.stage(root, root / 'stage', 'test-build', notices=False)
                self.assertEqual((stage / 'share/components.json').read_bytes(), listed.read_bytes())
                self.assertLessEqual({p.name for p in (stage / 'libexec').iterdir()},
                                     {*release.HOST_PROGRAMS, release.MYNAV, 'vulkan-layer', 'gamescope-pts'})
                self.assertEqual((stage / 'mygs').read_text(), 'mygs')
                self.assertEqual((stage / 'mygs-sign-in').read_text(), 'mygs-sign-in')
                self.assertEqual((stage / 'libexec/mynav.exe').read_text(), 'mynav.exe')
                self.assertEqual((stage / 'licenses/LICENSE-Xalia').read_bytes(),
                                 (root / 'mss/mynav/LICENSE-Xalia').read_bytes())
                self.assertIn('Permission is hereby granted', (stage / 'licenses/LICENSE-backhand').read_text())
                self.assertIn('SIL Open Font License', (stage / 'licenses/MyGS-fonts-OFL.txt').read_text())
                for name in release.HOST_PROGRAMS:
                    self.assertEqual((stage / 'libexec' / name).read_text(), name)
                self.assertIn('Exec=mygs\n', (stage / 'share/app.mygs.desktop.desktop').read_text())
                self.assertTrue(os.access(stage / 'bin/check-system', os.X_OK))
                self.assertTrue(os.access(stage / 'bin/install-update', os.X_OK))
                self.assertIn('libxres\n', (stage / 'share/packages/arch').read_text())

    def test_function_names_leave_the_programs_and_are_kept_beside_the_release(self):
        with tempfile.TemporaryDirectory() as directory:
            tree, symbols = Path(directory) / 'mygs', Path(directory) / 'symbols'
            (tree / 'libexec').mkdir(parents=True)
            source = tree.parent / 'main.c'
            source.write_text('int named_function(void) { return 3; } int main(void) { return named_function(); }')
            subprocess.run(['cc', '-O0', '-o', tree / 'mygs', source], check=True)
            for name in ('mygs-sign-in', *(f'libexec/{name}' for name in release.HOST_PROGRAMS)):
                shutil.copy2(tree / 'mygs', tree / name)
            release.strip_programs(tree, symbols)
            names = lambda path: subprocess.run(['nm', path], capture_output=True, text=True).stdout
            self.assertNotIn('named_function', names(tree / 'libexec/myhost'))
            self.assertIn('named_function', names(symbols / 'myhost.debug'))
            self.assertEqual(subprocess.run([tree / 'libexec/myhost']).returncode, 3)

    def test_a_program_that_needs_a_newer_glibc_is_refused(self):
        with tempfile.TemporaryDirectory() as directory:
            tree = Path(directory) / 'mygs'
            (tree / 'libexec').mkdir(parents=True)
            (tree / 'libexec/note.txt').write_text('GLIBC_99.0')
            source = tree.parent / 'main.c'
            source.write_text('#include <stdio.h>\nint main(void) { return puts("") < 0; }')
            subprocess.run(['cc', '-o', tree / 'libexec/myhost', source], check=True)
            with patch.object(release, 'MAX_GLIBC', '99.0'):
                release.refuse_new_glibc(tree)
            with patch.object(release, 'MAX_GLIBC', '2.1'), \
                    self.assertRaisesRegex(SystemExit, r'newer glibc than 2\.1: libexec/myhost \(2\.\d+\)\.'):
                release.refuse_new_glibc(tree)

    def test_every_page_names_the_glibc_the_programs_may_need(self):
        self.assertIn(f'libc6 (>= {release.MAX_GLIBC})', release.DEB_DEPENDS)
        for page in ('install.sh', 'README.md', 'docs/install/linux.md', 'docs/install/appimage.md'):
            text = (release.ROOT / page).read_text()
            self.assertEqual(set(re.findall(r'glibc (\d\.\d+)', text)), {release.MAX_GLIBC}, page)
        self.assertIn(f'at_least "$glibc" {release.MAX_GLIBC} ', (release.ROOT / 'install.sh').read_text())

    def test_a_streamscope_build_with_video_encoders_is_refused(self):
        with tempfile.TemporaryDirectory() as directory:
            from test_package_linux import runtime_fixture
            runtime = Path(directory) / 'runtime'
            runtime_fixture(runtime)
            release.streaming_bundle.validate_runtime(runtime)
            (runtime / 'lib/libavif.so.16').write_bytes(b'')
            with self.assertRaisesRegex(ValueError, 'AVIF'):
                release.streaming_bundle.validate_runtime(runtime)

    def test_a_streamscope_build_with_test_hooks_is_refused(self):
        with tempfile.TemporaryDirectory() as directory:
            provenance = Path(directory) / 'provenance.json'
            provenance.write_text('{"test_hooks": false}')
            release.refuse_test_hooks(Path(directory))
            provenance.write_text('{"test_hooks": true}')
            with self.assertRaisesRegex(ValueError, 'test hooks'):
                release.refuse_test_hooks(Path(directory))

    def test_programs_name_no_folder_of_the_build_machine(self):
        env = release.neutral_paths(Path('/home/someone/src/mygs'), Path('/home/someone'))
        self.assertEqual(env['RUSTFLAGS'], '--remap-path-prefix=/home/someone=/build '
                                           '--remap-path-prefix=/home/someone/src/mygs=/build/mygs')
        with tempfile.TemporaryDirectory() as directory:
            home = Path('/home/someone')
            clean, bad, apk = (Path(directory) / name for name in ('clean', 'bad', 'app.apk'))
            clean.write_bytes(b'\0/build/mygs/a.rs\0')
            release.refuse_home_paths([clean], home)
            bad.write_bytes(b'\0/home/someone/.cargo/x.rs\0')
            with zipfile.ZipFile(apk, 'w', zipfile.ZIP_DEFLATED) as archive:
                archive.writestr('lib/arm64-v8a/libmygs_android.so', bad.read_bytes())
            for path in (bad, apk):
                with self.assertRaisesRegex(SystemExit, path.name):
                    release.refuse_home_paths([clean, path], home)

    def test_the_signing_key_comes_from_its_file_and_a_missing_one_stops_the_release(self):
        with tempfile.TemporaryDirectory() as directory, patch.dict(os.environ):
            os.environ.pop('MYGS_ANDROID_KEYSTORE', None)
            source, folder = Path(directory) / 'android-signing.env', Path(directory) / 'key'
            folder.mkdir()
            with self.assertRaisesRegex(SystemExit, 'signing key is missing'):
                release.signing_env(folder, source)
            source.write_text('MYGS_ANDROID_KEY_ALIAS=mygs\nMYGS_ANDROID_KEYSTORE_PASSWORD=x\n')
            with self.assertRaisesRegex(SystemExit, 'has no MYGS_ANDROID_KEYSTORE_BASE64'):
                release.signing_env(folder, source)
            source.write_text('MYGS_ANDROID_KEY_ALIAS=mygs\nMYGS_ANDROID_KEYSTORE_PASSWORD=a=b\nMYGS_ANDROID_KEYSTORE_BASE64=a2V5\n')
            env = release.signing_env(folder, source)
            store = Path(env['MYGS_ANDROID_KEYSTORE'])
            self.assertEqual((store.read_bytes(), store.stat().st_mode & 0o777), (b'key', 0o600))
            self.assertEqual((env['MYGS_ANDROID_KEY_ALIAS'], env['MYGS_ANDROID_KEYSTORE_PASSWORD']), ('mygs', 'a=b'))
            os.environ['MYGS_ANDROID_KEYSTORE'] = '/from/ci.p12'
            self.assertEqual(release.signing_env(folder, source), {})

    def test_android_notices_name_what_the_apps_link_and_nothing_else(self):
        with tempfile.TemporaryDirectory() as directory:
            def package(name, source='registry', deps=()):
                folder = Path(directory) / name
                folder.mkdir()
                (folder / 'LICENSE-MIT').write_text(f'terms of {name}')
                return ({'id': name, 'name': name, 'version': '1.0.0', 'license': 'MIT', 'source': source,
                         'manifest_path': str(folder / 'Cargo.toml')},
                        {'id': name, 'deps': [{'pkg': d, 'dep_kinds': [{'kind': k}]} for d, k in deps]})
            found = [package('mygs-android', None, [('quinn', None), ('cc', 'build')]),
                     package('quinn', deps=[('ring', None)]), package('ring'), package('cc'), package('iced')]
            metadata = {'packages': [p for p, _ in found], 'resolve': {'nodes': [n for _, n in found]}}
            text = release.collect_notices.single_text(metadata, 'mygs-android')
        for name in ('quinn', 'ring'):
            self.assertIn(f'{name} 1.0.0: MIT\n\nterms of {name}', text)
        for name in ('mygs-android', 'cc', 'iced'):
            self.assertNotIn(f'terms of {name}', text)

    def test_the_rpm_asks_for_nothing_the_bundled_libraries_need(self):
        spec = (release.PACKAGING / 'mygs.spec').read_text()
        pattern = re.search(r'__requires_exclude_from (.*)', spec).group(1).replace('%{prefix}', '/usr/lib/mygs')
        self.assertRegex('/usr/lib/mygs/libexec/gamescope-pts/lib/libinput.so.10', pattern)
        self.assertNotRegex('/usr/lib/mygs/libexec/gamescope-pts/bin/streamscope', pattern)

    def test_iced_runtime_dependencies_are_declared(self):
        spec = (release.PACKAGING / 'mygs.spec').read_text()
        arch = (release.PACKAGING / 'PKGBUILD').read_text()
        for rpm, pkg, deb in (
            ('vulkan-loader', 'vulkan-icd-loader', 'libvulkan1'),
            ('libxkbcommon', 'libxkbcommon', 'libxkbcommon0'),
            ('libwayland-client', 'wayland', 'libwayland-client0'),
            ('libX11', 'libx11', 'libx11-6'),
            ('libglvnd-egl', 'libglvnd', 'libegl1'),
        ):
            self.assertIn(f'Requires:       {rpm}%{{?_isa}}', spec)
            self.assertIn(f"'{pkg}'", arch)
            self.assertIn(deb, release.DEB_DEPENDS)


    def test_the_package_lists_are_what_the_packages_ask_for(self):
        lists = release.package_lists()
        self.assertLessEqual({'python', 'webkit2gtk-4.1', 'libxres', 'lib32-opengl-driver'}, set(lists['arch']))
        self.assertLessEqual({'python3', 'libX11(x86-64)', 'libXi(x86-32)', 'libglvnd-opengl(x86-64)'}, set(lists['fedora']))
        self.assertLessEqual({'python3', 'libopengl0', 'libxi6:i386'}, set(lists['debian']))
        for names in lists.values():
            self.assertFalse([name for name in names if re.search(r'[\s%#]|^libc6', name)])


class Packages(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.work = Path(directory.name)
        self.tree = staged_tree(self.work)
        self.expected = SYSTEM_FILES | {f'{release.PREFIX}/{name}' for name in listing(self.tree)}

    def test_deb_holds_the_tree_owned_by_root_with_its_metadata(self):
        dist = self.work / 'dist'
        dist.mkdir()
        deb = release.build_deb(self.tree, '0.29.0-testing.2', dist)
        self.assertEqual(deb.name, 'mygs_0.29.0~testing.2-1_amd64.deb')
        self.assertEqual([p.name for p in dist.iterdir()], [deb.name])
        members = ar_members(deb.read_bytes())
        self.assertEqual(list(members), ['debian-binary', 'control.tar.gz', 'data.tar.xz'])
        self.assertEqual(members['debian-binary'], b'2.0\n')
        with tarfile.open(fileobj=io.BytesIO(members['control.tar.gz'])) as control:
            fields = dict(line.split(': ', 1) for line in control.extractfile('./control').read().decode().splitlines()
                          if not line.startswith(' '))
            sums = control.extractfile('./md5sums').read().decode()
            postinst = control.getmember('./postinst')
            self.assertEqual(postinst.mode, 0o755)
            self.assertIn(b'udevadm trigger', control.extractfile(postinst).read())
        self.assertEqual(fields['Package'], 'mygs')
        self.assertEqual(fields['Version'], '0.29.0~testing.2-1')
        self.assertEqual(fields['Architecture'], 'amd64')
        for name in ('python3', 'libsdl3-0', 'libei1', 'libwebkit2gtk-4.1-0', 'libgstreamer-plugins-bad1.0-0',
                     'gstreamer1.0-pipewire', 'gstreamer1.0-plugins-bad', 'gstreamer1.0-libav', 'pulseaudio-utils',
                     'libseat1', 'libluajit-5.1-2'):
            self.assertIn(name, fields['Depends'].split(', '))
        with tarfile.open(fileobj=io.BytesIO(members['data.tar.xz'])) as data:
            entries = {m.name.removeprefix('./'): m for m in data.getmembers() if not m.isdir()}
            self.assertEqual(set(entries), self.expected)
            self.assertTrue(all(m.uid == 0 and m.gid == 0 and m.uname == 'root' for m in data.getmembers()))
            # dpkg refuses an archive with these headers.
            self.assertFalse(any(m.pax_headers for m in data.getmembers()))
            self.assertEqual(entries['usr/bin/mygs'].linkname, '../lib/mygs/bin/mygs-desktop')
            self.assertEqual(entries[f'{release.PREFIX}/libexec/steam-runtime/link.so'].linkname, 'core.so')
            self.assertEqual(entries[f'{release.PREFIX}/libexec/myhost'].mode, 0o755)
            self.assertEqual(entries['usr/lib/firewalld/services/mygs.xml'].mode, 0o644)
            icon = data.extractfile('./usr/share/icons/hicolor/256x256/apps/app.mygs.desktop.png').read()
        self.assertIn(f'{hashlib.md5(icon).hexdigest()}  usr/share/icons/hicolor/256x256/apps/app.mygs.desktop.png\n', sums)
        self.assertNotIn('link.so', sums)

    def test_pkgbuild_installs_the_same_files_as_the_deb(self):
        if not shutil.which('bash'):
            self.skipTest('bash is required')
        script = self.work / 'PKGBUILD'
        script.write_text(release.pkgbuild('0.29.0-testing.2'))
        pkgdir = self.work / 'pkg'
        out = subprocess.run(['bash', '-euc', 'source "$1"; package; echo "$pkgname|$pkgver|$pkgrel|${arch[*]}|${depends[*]}|${options[*]}"',
                              'bash', script], check=True, capture_output=True, text=True,
                             env=dict(os.environ, pkgdir=str(pkgdir), startdir=str(release.PACKAGING),
                                      MYGS_PAYLOAD=str(self.tree))).stdout
        name, version, rel, arch, depends, options = out.strip().split('|')
        self.assertEqual((name, version, rel, arch), ('mygs', '0.29.0testing.2', '1', 'x86_64'))
        for name in ('sdl3', 'gst-plugin-pipewire', 'gst-plugins-bad', 'gst-libav', 'libpulse', 'seatd', 'luajit'):
            self.assertIn(name, depends.split())
        self.assertIn('!strip', options.split())
        # Arch removes the running kernel's drivers with an update, so only its package loads them at boot.
        drivers = pkgdir / 'usr/lib/modules-load.d/mygs.conf'
        self.assertIn('hid_microsoft', drivers.read_text())
        shutil.rmtree(drivers.parent)
        self.assertEqual(listing(pkgdir), self.expected)
        deb_root = release.install_root(self.tree, self.work / 'deb-root')
        self.assertEqual(listing(deb_root), self.expected)
        self.assertEqual(os.readlink(pkgdir / 'usr/bin/mygs'), '../lib/mygs/bin/mygs-desktop')
        self.assertEqual((pkgdir / 'usr/lib/firewalld/services/mygs.xml').read_bytes(),
                         (release.PACKAGING / 'mygs.firewalld.xml').read_bytes())

    def test_the_aur_package_holds_the_published_arch_package(self):
        package = self.work / 'mygs-0.29.0testing.2-1-x86_64.pkg.tar.zst'
        package.write_bytes(b'package')
        (self.work / 'PKGBUILD').write_text(release.aur_pkgbuild('0.29.0-testing.2', package))
        (self.work / 'src/usr/bin').mkdir(parents=True)
        (self.work / 'src/usr/bin/mygs').touch()
        (self.work / 'aur').mkdir()
        out = subprocess.run(['bash', '-euc', 'source "$1"; package; echo "$pkgname|$pkgver|$install|$source|$sha256sums'
                              '|${conflicts[*]}|${provides[*]}|${depends[*]}"', 'bash', self.work / 'PKGBUILD'],
                             check=True, capture_output=True, text=True,
                             env=dict(os.environ, pkgdir=str(self.work / 'aur'), srcdir=str(self.work / 'src'))).stdout
        name, version, install, source, digest, conflicts, provides, depends = out.strip().split('|')
        self.assertEqual((name, version, install), ('mygs-bin', '0.29.0testing.2', 'mygs-bin.install'))
        self.assertEqual(source, f'https://github.com/{release.REPOSITORY}/releases/download/v0.29.0-testing.2/{package.name}')
        self.assertEqual(digest, hashlib.sha256(b'package').hexdigest())
        self.assertEqual((conflicts, provides), ('mygs',) * 2)
        self.assertEqual(depends.split(), release.package_lists()['arch'])
        self.assertEqual(listing(self.work / 'aur'), {'usr/bin/mygs'})

    def test_every_package_ships_the_firewalld_service_and_no_systemd_unit(self):
        # The app writes ~/.config/systemd/user/mygs-host.service with this user's environment;
        # a packaged unit would sit beside it with none.
        spec = (release.PACKAGING / 'mygs.spec').read_text()
        self.assertIn('/lib/firewalld/services/mygs.xml', spec)
        self.assertIn('usr/lib/firewalld/services/mygs.xml', (release.PACKAGING / 'PKGBUILD').read_text())
        for text in (spec, (release.PACKAGING / 'PKGBUILD').read_text()):
            self.assertNotIn('systemd/user', text)
        root = release.install_root(self.tree, self.work / 'root')
        self.assertFalse(any('systemd/user' in name or name.endswith('.service') for name in listing(root)))

    def test_every_package_ships_the_controller_rule_and_reloads_udev(self):
        rule = (release.ROOT / 'packaging/udev' / release.UDEV_RULE).read_bytes()
        root = release.install_root(self.tree, self.work / 'root')
        self.assertEqual((root / 'usr/lib/udev/rules.d' / release.UDEV_RULE).read_bytes(), rule)
        self.assertIn('udevadm trigger', release.DEB_POSTINST)
        spec = (release.PACKAGING / 'mygs.spec').read_text()
        self.assertIn('%{_prefix}/lib/udev/rules.d/70-mygs-controllers.rules', spec)
        self.assertRegex(spec, r'%post\nudevadm control --reload-rules')
        # The rule reaches /dev/uhid only once its driver runs.
        for script in (spec, release.DEB_POSTINST, (release.PACKAGING / 'mygs.install').read_text()):
            self.assertRegex(script, 'modprobe -qa uhid uinput')
        for name in ('pulseaudio-utils', 'pipewire-gstreamer', 'gstreamer1-plugins-bad-free'):
            self.assertRegex(spec, rf'Requires: +{name}\n')
        # Proton's 32-bit Wine libraries are in every package, the same set in each.
        pkgbuild = release.pkgbuild('0.29.0')
        for arch, fedora, deb in release.WINE32_LIBRARIES:
            self.assertRegex(spec, rf'Requires: +{re.escape(fedora)}\(x86-32\)\n')
            self.assertIn(f"'{arch}'", pkgbuild)
            self.assertIn(f'{deb}:i386', release.DEB_DEPENDS)
        self.assertIn("'lib32-vulkan-driver'", pkgbuild)
        self.assertIn('mesa-vulkan-drivers(x86-32) or', spec)
        self.assertIn('mesa-vulkan-drivers:i386', release.deb_control('0.29.0', 1))
        notes_dist = self.work / 'notes'
        notes_dist.mkdir()
        for name in ('a.rpm', 'a.deb', 'a.pkg.tar.zst'):
            (notes_dist / name).write_bytes(b'')
        notes = release.release_notes('0.29.0', notes_dist)
        self.assertIn('[multilib]', notes)
        self.assertIn('dpkg --add-architecture i386', notes)
        self.assertIn('tar xf mygs-0.29.0-linux-x86_64.tar.zst', notes)
        self.assertIn('install=mygs.install', release.pkgbuild('0.29.0'))
        hook = subprocess.run(['bash', '-euc', 'exec 3>&1; udevadm() { echo "$*" >&3; }; source "$1"; post_upgrade',
                               'bash', release.PACKAGING / 'mygs.install'],
                              check=True, capture_output=True, text=True).stdout
        self.assertIn('trigger --subsystem-match=hidraw', hook)

    def test_firewalld_service_opens_the_default_host_ports(self):
        service = ElementTree.parse(release.PACKAGING / 'mygs.firewalld.xml').getroot()
        ports = {(p.get('protocol'), int(p.get('port'))) for p in service.iter('port')}
        registry = (release.ROOT / 'core/src/settings_registry.rs').read_text()
        defaults = {int(re.search(rf'def\("{key}", "[^"]+", Port, json!\((\d+)\)', registry).group(1))
                    for key in ('hosting.port', 'hosting.media_port')}
        self.assertEqual(ports, {('udp', port) for port in defaults})


class Tree(unittest.TestCase):
    def test_modes_are_for_every_user_and_links_stay_inside(self):
        with tempfile.TemporaryDirectory() as directory:
            tree = Path(directory) / 'tree'
            (tree / 'libexec').mkdir(parents=True, mode=0o700)
            (tree / 'libexec/tool').write_text('')
            (tree / 'libexec/tool').chmod(0o700)
            (tree / 'notes').write_text('')
            (tree / 'notes').chmod(0o600)
            (tree / 'inside').symlink_to('notes')
            release.normalize(tree)
            self.assertEqual((tree / 'libexec').stat().st_mode & 0o777, 0o755)
            self.assertEqual((tree / 'libexec/tool').stat().st_mode & 0o777, 0o755)
            self.assertEqual((tree / 'notes').stat().st_mode & 0o777, 0o644)
            (tree / 'outside').symlink_to('/etc/hostname')
            with self.assertRaises(SystemExit):
                release.normalize(tree)


def script(path, text):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text('#!/bin/sh\n' + text)
    path.chmod(0o755)


class CheckSystem(unittest.TestCase):
    """What the script says, with an ldd and a pacman that answer for another system."""

    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.work = Path(directory.name)
        self.tree = staged_tree(self.work)
        shutil.copy2(release.PACKAGING / 'check-system', self.tree / 'bin')
        (self.tree / 'share/packages').mkdir()
        (self.tree / 'share/packages/arch').write_text('python\nsdl3\n')

    def check(self, ldd, packages=''):
        script(self.work / 'bin/ldd', ldd)
        script(self.work / 'bin/pacman', f'printf "{packages}"\n')
        env = {'PATH': f'{self.work}/bin:/usr/bin:/bin', 'HOME': str(self.work)}
        done = subprocess.run([self.tree / 'bin/check-system'], env=env, capture_output=True, text=True)
        self.assertEqual(done.stdout, '')
        return done.returncode, done.stderr

    def test_a_complete_system_says_nothing(self):
        self.assertEqual(self.check('echo "  libc.so.6 => /usr/lib/libc.so.6 (0x1)"'), (0, ''))

    def test_an_old_glibc_stops_with_both_versions(self):
        code, text = self.check('echo "$1: /lib/libm.so.6: version \\`GLIBC_9.44\' not found (required by $1)"')
        self.assertEqual(code, 1)
        self.assertRegex(text, r'needs glibc 9\.44 or newer, and this system has \d')

    def test_a_library_the_host_needs_stops_and_names_the_packages(self):
        code, text = self.check('case $1 in */myhost) echo "  libSDL3.so.0 => not found" ;; esac', 'sdl3\\n')
        self.assertEqual(code, 1)
        self.assertIn('cannot start yet', text)
        self.assertIn('sudo pacman -Syu --needed sdl3', text)

    def test_a_library_of_another_part_is_only_named(self):
        code, text = self.check('case $1 in */mygs-sign-in) echo "  libgtk-3.so.0 => not found" ;; esac')
        self.assertEqual(code, 0)
        self.assertIn('MyGS can start', text)
        self.assertIn('libgtk-3.so.0', text)


class InstallScript(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.work = Path(directory.name)
        self.tree = staged_tree(self.work)
        shutil.copy2(release.PACKAGING / 'install.sh', self.tree)
        shutil.copy2(release.PACKAGING / 'app.mygs.desktop.desktop', self.tree / 'share')
        script(self.tree / 'bin/check-system', '')
        self.home = self.work / 'a "home" 50%'
        self.home.mkdir()
        self.app = self.home / '.local/opt/mygs-desktop'
        self.wrapper = self.home / '.local/bin/mygs'

    def run_script(self, *args, tree=None, code=0):
        env = {'PATH': '/usr/bin:/bin', 'HOME': str(self.home)}
        done = subprocess.run([(tree or self.tree) / 'install.sh', *args], env=env, capture_output=True, text=True)
        self.assertEqual(done.returncode, code, done.stderr)
        return done.stdout + done.stderr

    def write(self, name, text):
        path = self.home / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)
        return path

    def test_installs_updates_and_removes_only_its_own_files(self):
        self.run_script()
        self.assertEqual(self.wrapper.resolve(), self.app / 'bin/mygs-desktop')
        entry = (self.home / '.local/share/applications/app.mygs.desktop.desktop').read_text()
        quoted = str(self.app).replace('"', '\\\\"').replace('%', '%%')
        self.assertIn(f'\nExec="{quoted}/bin/mygs-desktop"\n', entry)
        (self.app / 'old').touch()
        (self.tree / 'BUILD_ID').write_text('new\n')
        self.run_script()
        self.assertEqual((self.app / 'BUILD_ID').read_text(), 'new\n')
        self.assertEqual([p.name for p in self.app.parent.iterdir()], ['mygs-desktop'])
        self.assertFalse((self.app / 'old').exists())
        autostart = self.write('.config/autostart/mygs.desktop', f'Exec="{self.app}/bin/mygs-desktop" --tray\n')
        other = self.write('.config/systemd/user/mygs-host.service', 'ExecStart=/usr/lib/mygs/libexec/myhost\n')
        settings = self.write('.config/mygs/settings.json', '{}')
        part = self.write('.local/share/mygs/store-content/steam/part', 'downloaded')
        save = self.write('.local/share/mygs/saves/game', 'kept')
        uninstall = self.app / 'install.sh'
        uninstall.write_text(uninstall.read_text().replace('/usr/lib/mygs', str(self.home / 'no-package')))
        self.run_script('--uninstall', tree=self.app)
        self.assertFalse(any(os.path.lexists(p) for p in (self.app, self.wrapper, autostart, part.parents[1])))
        self.assertTrue(save.is_file())
        self.assertTrue(other.is_file() and settings.is_file())

    def test_another_install_is_left_alone(self):
        self.write('.local/bin/mygs', 'other')
        self.assertIn('Another MyGS is installed', self.run_script(code=1))
        self.assertEqual(self.wrapper.read_text(), 'other')
        self.assertFalse(self.app.exists())

    def test_a_system_that_cannot_run_it_gets_no_files(self):
        script(self.tree / 'bin/check-system', 'exit 1')
        self.run_script(code=1)
        self.assertEqual(list(self.home.iterdir()), [])

    def test_a_running_copy_is_not_replaced(self):
        self.run_script()
        shutil.copy2('/usr/bin/sleep', self.app / 'mygs')
        with subprocess.Popen([self.app / 'mygs', '30']) as running:
            try:
                self.assertIn('MyGS is running', self.run_script(code=1))
                self.assertIn('MyGS is running', self.run_script('--uninstall', code=1))
            finally:
                running.kill()
        self.assertTrue((self.app / 'mygs').is_file())


class InstallUpdate(unittest.TestCase):
    """The root helper, with package managers that answer from a file and note what they install."""

    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.work = Path(directory.name)
        (self.work / 'cache').mkdir()
        text = (release.PACKAGING / 'install-update').read_text()
        self.assertEqual((text.count('\nPATH=/usr/sbin:'), text.count('\ncache=/var/cache\n')), (1, 1))
        text = text.replace('\nPATH=/usr/sbin:', f'\nPATH={self.work}/bin:/usr/sbin:')
        self.helper = self.work / 'install-update'
        self.helper.write_text(text.replace('\ncache=/var/cache\n', f'\ncache={self.work}/cache\n'))
        # A package is its name and version in one line. Every other package manager owns nothing.
        script(self.work / 'bin/rpm', 'exit 1')
        script(self.work / 'bin/dpkg-query', 'exit 1')
        script(self.work / 'bin/pacman', f'''case $1 in
            -Qqo) echo "$OWNER" ;;
            -Qp) cat "$2" ;;
            -Q) echo 'mygs 0.60.0-1' ;;
            -U) [ "$2" = --noconfirm ] && [ $# = 3 ] && cp "$3" {self.work}/installed ;;
            esac''')
        script(self.work / 'bin/vercmp', '[ "$1" = "$2" ] && echo 0 && exit\n'
               '[ "$(printf "%s\\n" "$1" "$2" | sort -V | tail -n 1)" = "$1" ] && echo 1 || echo -1')
        self.file = self.work / 'a file; $(touch x)'

    def install(self, package, *more, digest=None, owner='mygs'):
        self.file.write_text(package)
        digest = digest or hashlib.sha256(package.encode()).hexdigest()
        done = subprocess.run(['sh', self.helper, self.file, digest, *more], env={'OWNER': owner}, cwd=self.work,
                              capture_output=True, text=True)
        installed = self.work / 'installed'
        self.assertEqual(done.returncode == 0, installed.exists(), done.stderr)
        self.assertEqual(list((self.work / 'cache').iterdir()), [])
        return done.stderr.strip()

    def test_a_newer_mygs_with_its_checksum_is_installed(self):
        self.assertEqual(self.install('mygs 0.60.1-1'), '')
        self.assertEqual((self.work / 'installed').read_text(), 'mygs 0.60.1-1')

    def test_anything_else_is_refused(self):
        for package, words in (('mygs 0.60.0-1', 'not newer'), ('mygs 0.59.9-1', 'not newer'),
                               ('mygs-bin 0.60.1-1', 'package mygs-bin')):
            self.assertIn(words, self.install(package))
        newer = 'mygs 0.60.1-1'
        self.assertIn('does not match', self.install(newer, digest='0' * 64))
        self.assertIn('not a checksum', self.install(newer, digest='0' * 63 + '*'))
        self.assertIn('not a checksum', self.install(newer, digest='ab'))
        self.assertIn('Usage', self.install(newer, '--force'))
        self.assertIn('No package manager', self.install(newer, owner='mygs-bin'))


class AppRun(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.work = Path(directory.name)
        self.mount = self.work / 'mount'
        (self.mount / 'mygs/bin').mkdir(parents=True)
        (self.mount / 'mygs/libexec').mkdir()
        (self.mount / 'mygs/libexec' / release.MYNAV).touch()
        shutil.copy2(release.PACKAGING / 'AppRun', self.mount / 'AppRun')
        shutil.copy2(release.PACKAGING / 'mygs-desktop', self.mount / 'mygs/bin/mygs-desktop')
        script(self.mount / 'mygs/bin/check-system', '')
        (self.mount / 'mygs/BUILD_ID').write_text('1.2.3-abc\n')
        app = self.mount / 'mygs/mygs'
        app.write_text('#!/bin/sh\necho "$0|$TMPDIR|$MYGS_LAUNCHER_WRAPPER|$*"\n')
        app.chmod(0o755)
        self.home = self.work / 'home'
        self.base = self.home / '.local/opt/mygs-appimage'
        self.copy = self.base / '1.2.3-abc'
        self.bin = self.work / 'bin'
        self.bin.mkdir()
        self.env = dict(os.environ, HOME=str(self.home), TMPDIR='/very/long/tmp', PATH=f'{self.bin}:/usr/bin:/bin')
        self.env.pop('XDG_CONFIG_HOME', None)

    def run_app(self, *args, check=True):
        return subprocess.run([self.mount / 'AppRun', *args], env=self.env, check=check, capture_output=True, text=True)

    def fake(self, name, text):
        (self.bin / name).write_text('#!/bin/sh\n' + text)
        (self.bin / name).chmod(0o755)

    def test_runs_from_one_copy_per_build_outside_the_mount(self):
        first = self.run_app('--start-minimized').stdout
        self.assertEqual(first, f'{self.copy}/mygs|/tmp|{self.copy}/bin/mygs-desktop|--start-minimized\n')
        # A second run reuses the copy even after the mount is gone.
        shutil.rmtree(self.mount / 'mygs')
        (self.mount / 'mygs').mkdir()
        (self.mount / 'mygs/BUILD_ID').write_text('1.2.3-abc\n')
        self.assertEqual(self.run_app().stdout, f'{self.copy}/mygs|/tmp|{self.copy}/bin/mygs-desktop|\n')
        self.assertEqual([p.name for p in self.base.iterdir()], ['1.2.3-abc'])

    def test_the_store_parts_go_where_mygs_keeps_them_and_what_is_there_stays(self):
        self.env.pop('XDG_DATA_HOME', None)
        for part in ('steam/steam-helper-2', 'gog/gogdl-1'):
            (self.mount / 'store-content' / part).mkdir(parents=True)
            (self.mount / 'store-content' / part / 'program').write_text('new')
        content = self.home / '.local/share/mygs/store-content'
        (content / 'gog/gogdl-1').mkdir(parents=True)
        (content / 'gog/gogdl-1/program').write_text('own')
        (content / 'steam/steam-helper-1').mkdir(parents=True)
        self.run_app()
        self.assertEqual((content / 'steam/steam-helper-2/program').read_text(), 'new')
        self.assertEqual((content / 'gog/gogdl-1/program').read_text(), 'own')
        self.assertEqual({p.name for p in (content / 'steam').iterdir()}, {'steam-helper-1', 'steam-helper-2'})
        self.assertFalse((self.copy / 'store-content').exists())
        # Without room the app still starts and nothing half made stays.
        shutil.rmtree(content)
        self.fake('cp', 'exit 1')
        self.assertIn('mygs-desktop', self.run_app().stdout)
        self.assertEqual([p for p in content.glob('*/*')] + [p for p in content.glob('*/.*')], [])

    def test_a_system_that_cannot_run_it_is_told_and_gets_no_copy(self):
        script(self.mount / 'mygs/bin/check-system', 'echo lacks >&2; exit 1')
        started = self.run_app(check=False)
        self.assertEqual((started.returncode, started.stdout, started.stderr), (1, '', 'lacks\n'))
        self.assertFalse(self.base.exists())

    def test_a_failed_or_stopped_first_copy_leaves_nothing(self):
        for name, stop in (('failed', 'exit 1'), ('stopped', 'kill -TERM $PPID')):
            with self.subTest(name):
                self.fake('cp', f'/bin/cp "$@"\n{stop}\n')
                self.assertNotEqual(self.run_app(check=False).returncode, 0)
                self.assertEqual(list(self.base.iterdir()), [])

    def test_only_a_stage_untouched_for_an_hour_is_removed(self):
        outside = self.work / 'outside'
        for folder in (self.base / '.stage.killed', self.base / '.stage.copying', outside):
            (folder / 'bin').mkdir(parents=True)
        (self.base / '.stage.link').symlink_to(outside)
        # A change time cannot be set back, so find answers for the one that is old.
        self.fake('find', 'case $1 in *.killed) ;; *) exec /usr/bin/find "$@" ;; esac\n')
        self.run_app()
        self.assertEqual({p.name for p in self.base.iterdir()}, {'1.2.3-abc', '.stage.copying', '.stage.link'})
        self.assertTrue((outside / 'bin').is_dir())

    def old_builds(self, *names):
        """Copies of other builds, oldest first, and a /proc that only shows harmless processes."""
        for name in names:
            (self.base / name / 'bin').mkdir(parents=True)
            (self.base / name / 'BUILD_ID').write_text(name + '\n')
            time.sleep(0.02)
        self.proc = self.work / 'proc'
        shutil.rmtree(self.proc, ignore_errors=True)
        (self.proc / 'self/ns').mkdir(parents=True)
        (self.proc / 'self/ns/pid').symlink_to('pid:[4026531836]')
        self.process(100)
        text = (release.PACKAGING / 'AppRun').read_text()
        (self.mount / 'AppRun').write_text(text.replace('/proc/', f'{self.proc}/'))

    def process(self, pid, uid=None, exe='/usr/bin/true', **files):
        folder = self.proc / str(pid)
        folder.mkdir()
        uid = os.getuid() if uid is None else uid
        (folder / 'status').write_text(f'Name:\tx\nState:\tS (sleeping)\nUid:\t{uid}\t{uid}\t{uid}\t{uid}\n')
        for name in ('maps', 'cmdline', 'environ'):
            if files.get(name, '') is not None:
                (folder / name).write_text(files.get(name, ''))
        if exe:
            (folder / 'exe').symlink_to(exe)

    def left(self):
        """Starts the app, waits for the pruning it leaves behind, and names what remains."""
        read, write = os.pipe()
        started = subprocess.run([self.mount / 'AppRun'], env=self.env, capture_output=True, text=True, pass_fds=[write])
        os.close(write)
        with os.fdopen(read) as pipe:
            pipe.read()
        self.assertEqual((started.returncode, started.stderr), (0, ''))
        return {p.name for p in self.base.iterdir()} - {'1.2.3-abc'}

    def test_old_builds_go_except_the_newest_previous_one(self):
        self.old_builds('1.0.0-a', '1.1.0-b', '1.2.0-c-dirty')
        self.process(101, uid=os.getuid() + 1, exe=None, maps=None, cmdline=None)
        # A program that never lets itself be read, such as KWin, is judged by its command line.
        self.process(102, exe=None, maps=None, environ=None, cmdline='/usr/bin/kwin_wayland\0--xwayland\0')
        self.assertEqual(self.left(), {'1.2.0-c-dirty'})
        self.assertTrue((self.copy / 'mygs').is_file())

    def test_other_folders_and_links_are_not_builds(self):
        self.old_builds('1.0.0-a', '1.1.0-b', '1.2.0-c')
        (self.base / 'notes').mkdir()
        (self.base / '0.9.0-mine').mkdir()
        outside = self.work / '0.8.0-out'
        outside.mkdir()
        (outside / 'BUILD_ID').write_text('0.8.0-out\n')
        (self.base / '0.8.0-out').symlink_to(outside)
        self.assertEqual(self.left(), {'1.2.0-c', 'notes', '0.9.0-mine', '0.8.0-out'})
        self.assertTrue((outside / 'BUILD_ID').is_file())

    def test_a_linked_folder_is_never_pruned(self):
        names = {'1.0.0-a', '1.1.0-b', '1.2.0-c'}
        self.old_builds(*sorted(names))
        real = self.work / 'real'
        self.base.rename(real)
        self.base.symlink_to(real)
        self.assertEqual(self.left(), names)

    def test_a_build_in_use_or_named_stays(self):
        old = self.base / '1.0.0-a'
        lib = f'7f00-7f01 r-xp 0 00:1 1 {old}/libexec/vulkan-layer/x.so\n'
        cases = {
            'exe': lambda: self.process(7, exe=old / 'libexec/myhost'),
            'maps': lambda: self.process(7, maps=lib),
            'cmdline': lambda: self.process(7, cmdline=f'python3\0{old}/libexec/tool\0'),
            'environ': lambda: self.process(7, environ=f'A=1\0MYGS_LAUNCHER_WRAPPER={old}/bin/mygs-desktop\0'),
            'cmdline of an unreadable process': lambda: self.process(
                7, exe=None, maps=None, environ=None, cmdline=f'{old}/libexec/myguardian\0'),
            'unit': lambda: self.write('.config/systemd/user/mygs-host.service', f'ExecStart={old}/libexec/myhost'),
            'autostart': lambda: self.write('.config/autostart/mygs.desktop', f'Exec="{old}/bin/mygs-desktop" --tray'),
            'wrapper': lambda: self.write('.local/bin/mygs', f'exec {old}/bin/mygs-desktop'),
            'link': lambda: self.link(old / 'mygs'),
            'dangling link': lambda: self.link(old / 'gone'),
        }
        self.check_kept(cases, {'1.0.0-a', '1.2.0-c'})

    def test_any_doubt_keeps_every_build(self):
        def other_namespace():
            (self.proc / 'self/ns/pid').unlink()
            (self.proc / 'self/ns/pid').symlink_to('pid:[4026532000]')

        def unreadable_wrapper():
            self.write('.local/bin/mygs', '').chmod(0)

        self.check_kept({
            'no proc': lambda: shutil.rmtree(self.proc),
            'unreadable cmdline': lambda: self.process(7, cmdline=None),
            'another process namespace': other_namespace,
            'unreadable wrapper': unreadable_wrapper,
        }, {'1.0.0-a', '1.1.0-b', '1.2.0-c'})

    def check_kept(self, cases, expected):
        for name, arrange in cases.items():
            with self.subTest(name):
                shutil.rmtree(self.home, ignore_errors=True)
                self.old_builds('1.0.0-a', '1.1.0-b', '1.2.0-c')
                arrange()
                self.assertEqual(self.left(), expected)

    def write(self, name, text):
        path = self.home / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text + '\n')
        return path

    def link(self, target):
        (self.home / '.local/bin').mkdir(parents=True)
        (self.home / '.local/bin/mygs').symlink_to(target)

    def test_a_build_started_while_the_old_ones_are_checked_stays(self):
        self.old_builds('1.0.0-a', '1.1.0-b', '1.2.0-c')
        self.process(7)
        # The program starts after the process list was read; Linux then shows its new folder name.
        self.fake('mv', f'case "$2" in 1.0.0-a) ln -sfn "{self.base}/$3/libexec/myhost" "{self.proc}/7/exe" ;; esac\n'
                        'exec /usr/bin/mv "$@"\n')
        self.assertEqual(self.left(), {'1.0.0-a', '1.2.0-c'})

    def test_a_failed_pruning_still_starts_the_app(self):
        for command, left in (('rm', {'.stage.1.0.0-a', '.stage.1.1.0-b', '1.2.0-c'}),
                              ('ls', {'1.0.0-a', '1.1.0-b', '1.2.0-c'})):
            with self.subTest(command):
                shutil.rmtree(self.home, ignore_errors=True)
                self.old_builds('1.0.0-a', '1.1.0-b', '1.2.0-c')
                self.fake(command, 'exit 1\n')
                self.assertEqual(self.left(), left)
                (self.bin / command).unlink()


class Flatpak(unittest.TestCase):
    manifest = (release.PACKAGING / 'flatpak' / f'{release.FLATPAK_ID}.yml').read_text()

    def test_its_folder_holds_every_file_the_manifest_names(self):
        with tempfile.TemporaryDirectory() as folder:
            tree, work = Path(folder) / 'tree', Path(folder) / 'work'
            tree.mkdir()
            work.mkdir()
            (tree / 'mygs').write_text('app')
            release.flatpak_sources(tree, '0.60.0-testing.1', work, '2026-01-02')
            for name in re.findall(r'type: (?:file|dir), path: ([^,}]+)', self.manifest):
                self.assertTrue((work / name).exists(), name)
            self.assertTrue(os.access(work / 'mygs', os.X_OK))
            info = ElementTree.parse(work / f'{release.FLATPAK_ID}.metainfo.xml').getroot()
            self.assertEqual(info.findtext('id'), release.FLATPAK_ID)
            self.assertEqual(info.find('releases/release').attrib, {'version': '0.60.0~testing.1', 'date': '2026-01-02'})
            entry = (work / f'{release.FLATPAK_ID}.desktop').read_text()
            self.assertIn(f'Icon={release.FLATPAK_ID}\n', entry)
            self.assertIn(f'StartupWMClass={release.FLATPAK_ID}\n', entry)
            self.assertNotIn('app.mygs.desktop', entry)

    def test_the_app_and_the_package_agree_on_the_id(self):
        self.assertIn(f'APP_ID: &str = "{release.FLATPAK_ID}"', (release.ROOT / 'core/src/flatpak.rs').read_text())
        self.assertIn(f'id: {release.FLATPAK_ID}\n', self.manifest)

    def test_every_download_is_pinned_and_no_module_builds_with_network(self):
        for source in re.split(r'\n      - ', self.manifest)[1:]:
            if 'url:' in source:
                self.assertRegex(source, r'(sha256: [0-9a-f]{64}|commit: [0-9a-f]{40})')
        self.assertNotIn('build-args', self.manifest)

    def test_the_launcher_and_the_host_use_the_folder_the_package_asks_for(self):
        self.assertIn('--filesystem=xdg-run/mygs:create', self.manifest)
        self.assertIn('run=$session/mygs\n', (release.PACKAGING / 'flatpak/mygs').read_text())
        self.assertIn('/run/user/{user}/mygs', (release.ROOT / 'core/src/flatpak.rs').read_text())

    def test_it_never_asks_to_run_commands_outside(self):
        self.assertNotIn('org.freedesktop.Flatpak', self.manifest)


class UpdateList(unittest.TestCase):
    def test_the_update_list_keeps_only_what_the_app_reads(self):
        asset = {'name': 'MyGS-0.60.0-x86_64.AppImage', 'browser_download_url': 'https://github.com/x', 'digest': 'sha256:ab'}
        kept = {'tag_name': 'v0.60.0', 'prerelease': True, 'html_url': 'https://github.com/y', 'assets': [asset]}
        extra = {'author': {'login': 'someone'}, 'body': 'text', 'id': 5}
        listed = [{**kept, **extra, 'draft': False, 'assets': [{**asset, 'uploader': 'someone'}]},
                  {**kept, 'draft': True, 'tag_name': 'v0.61.0'}]
        self.assertEqual(json.loads(release.releases_json(listed)), [kept])


if __name__ == '__main__':
    unittest.main()
