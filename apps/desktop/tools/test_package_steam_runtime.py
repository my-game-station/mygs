"""Local fixtures for the managed Valve runtime provisioner. No account or game access."""
import hashlib
import io
import json
import os
from pathlib import Path
import shutil
import signal
import select
import stat
import subprocess
import sys
import time
import tarfile
import tempfile
import unittest
from unittest.mock import patch
import zipfile

import package_steam_runtime as package


class SteamRuntimeTests(unittest.TestCase):
    def test_partial_download_resumes_only_after_a_validated_https_range(self):
        data = b'abcdefgh'
        spec = {'file': 'core.zip.' + 'a' * 40, 'size': len(data), 'sha256': hashlib.sha256(data).hexdigest()}
        class Interrupted(io.BytesIO):
            status = 200
            headers = {'Content-Length': '8'}
            def read(self, count=-1):
                if self.tell() >= 4:
                    raise TimeoutError('fixture interruption')
                return super().read(min(count, 4))
        class Ranged(io.BytesIO):
            status = 206
            headers = {'Content-Length': '4', 'Content-Range': 'bytes 4-7/8'}
        with tempfile.TemporaryDirectory() as temporary:
            destination = Path(temporary) / 'archive'
            with patch.object(package, 'open_url', return_value=Interrupted(data)):
                with self.assertRaises(TimeoutError):
                    package.download(spec, destination, resume=True)
            partial = destination.with_name('archive.part')
            self.assertEqual(partial.read_bytes(), data[:4])
            self.assertEqual(stat.S_IMODE(partial.stat().st_mode), 0o600)
            with patch.object(package, 'open_url', return_value=Ranged(data[4:])) as fetch:
                package.download(spec, destination, resume=True)
            fetch.assert_called_once_with(package.CDN + spec['file'], {'Range': 'bytes=4-'})
            self.assertEqual(destination.read_bytes(), data)
            self.assertFalse(partial.exists())

    def test_resume_rejects_wrong_ranges_and_truncates_when_cdn_returns_full_archive(self):
        data = b'abcdefgh'
        spec = {'file': 'core.zip.' + 'a' * 40, 'size': len(data), 'sha256': hashlib.sha256(data).hexdigest()}
        for status, body, headers, success in [
            (206, data[4:], {'Content-Length': '4', 'Content-Range': 'bytes 0-3/8'}, False),
            (206, data[4:], {'Content-Length': '4', 'Content-Range': 'bytes 4-7/9'}, False),
            (200, data, {'Content-Length': '8'}, True),
            (206, b'bad!', {'Content-Length': '4', 'Content-Range': 'bytes 4-7/8'}, False),
        ]:
            with self.subTest(status=status, headers=headers), tempfile.TemporaryDirectory() as temporary:
                destination = Path(temporary) / 'archive'
                partial = destination.with_name('archive.part')
                partial.write_bytes(data[:4])
                partial.chmod(0o600)
                response = io.BytesIO(body)
                response.status, response.headers = status, headers
                with patch.object(package, 'open_url', return_value=response):
                    if success:
                        package.download(spec, destination, resume=True)
                        self.assertEqual(destination.read_bytes(), data)
                    else:
                        with self.assertRaises(ValueError):
                            package.download(spec, destination, resume=True)
                        self.assertFalse(destination.exists())

    def test_clean_early_eof_preserves_partial_for_the_next_range(self):
        spec = {'file': 'core.zip.' + 'a' * 40, 'size': 8, 'sha256': hashlib.sha256(b'abcdefgh').hexdigest()}
        response = io.BytesIO(b'abcd')
        response.status, response.headers = 200, {'Content-Length': '8'}
        with tempfile.TemporaryDirectory() as temporary:
            destination = Path(temporary) / 'archive'
            with patch.object(package, 'open_url', return_value=response):
                with self.assertRaisesRegex(OSError, 'before its pinned size'):
                    package.download(spec, destination, resume=True)
            self.assertEqual(destination.with_name('archive.part').read_bytes(), b'abcd')
            self.assertFalse(destination.exists())

    def test_cache_reuses_only_verified_private_archives_and_refuses_partial_links(self):
        data = b'archive'
        spec = {'file': 'core.zip.' + 'a' * 40, 'size': len(data), 'sha256': hashlib.sha256(data).hexdigest()}
        with tempfile.TemporaryDirectory() as temporary:
            base = Path(temporary)
            cache = base / 'cache'
            response = io.BytesIO(data)
            response.status, response.headers = 200, {'Content-Length': str(len(data))}
            with patch.object(package, 'open_url', return_value=response):
                package.cached_archives({'packages': [spec]}, cache)
            with patch.object(package, 'open_url', side_effect=AssertionError('unexpected network access')):
                package.cached_archives({'packages': [spec]}, cache)
            archive = cache / (spec['sha256'] + '.zip')
            archive.chmod(0o644)
            with self.assertRaisesRegex(ValueError, 'private'):
                package.cached_archives({'packages': [spec]}, cache)
            archive.unlink()
            owner_file = base / 'owner-data'
            owner_file.write_bytes(b'owner original')
            archive.with_name(archive.name + '.part').symlink_to(owner_file)
            with self.assertRaisesRegex(ValueError, 'regular'):
                package.download(spec, archive, resume=True)
            self.assertEqual(owner_file.read_bytes(), b'owner original')

    def test_controlled_setup_stops_before_publication_and_finishes_after_commit(self):
        with tempfile.TemporaryDirectory() as temporary:
            base = Path(temporary)
            pin, archive = self.fixture(base)
            # The CLI installs the build a saved manifest names, through the production paths.
            manifest = base / 'steam_client_ubuntu12'
            manifest.write_text(self.manifest(pin, '1792618285'))
            bundle = base / 'bundle'
            self.native_fixture(bundle)
            (bundle / 'package_steam_runtime.py').write_bytes(Path(package.__file__).read_bytes())
            (bundle / 'valve-runtime.json').write_text(json.dumps(self.layout(pin)))
            (bundle / 'SHA256SUMS.json').write_text(json.dumps({
                str(path.relative_to(bundle)): package.digest(path) for path in bundle.rglob('*')
                if path.is_file() and path.name != 'SHA256SUMS.json'}))
            expected = package.native_inventory(bundle)
            cache = base / 'cache'
            cache.mkdir(mode=0o700)
            cached = cache / (pin['packages'][0]['sha256'] + '.zip')
            cached.write_bytes(archive.read_bytes())
            cached.chmod(0o600)
            root, home = base / 'root', base / 'home'
            command = [sys.executable, str(bundle / 'package_steam_runtime.py'), '--root', str(root), '--home', str(home),
                       '--bundle', str(bundle), '--cache', str(cache), '--manifest', str(manifest), '--controlled']
            pending = {}
            def wait_phase(child, wanted):
                deadline = time.monotonic() + 5
                buffered = pending.get(child.pid, b'')
                while time.monotonic() < deadline:
                    while b'\n' in buffered:
                        line, buffered = buffered.split(b'\n', 1)
                        if json.loads(line)['phase'] == wanted:
                            pending[child.pid] = buffered
                            return
                    readable, _, _ = select.select([child.stdout], [], [], max(0, deadline - time.monotonic()))
                    if not readable:
                        break
                    block = os.read(child.stdout.fileno(), 4096)
                    if not block:
                        break
                    buffered += block
                self.fail('setup did not reach phase ' + wanted)
            child = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
            try:
                wait_phase(child, 'publication_ready')
                child.send_signal(signal.SIGTERM)
                _, error = child.communicate(timeout=10)
                self.assertEqual(child.returncode, 75, error)
            finally:
                if child.poll() is None:
                    child.kill()
                    child.wait()
            self.assertFalse(root.exists())
            self.assertFalse(home.exists())
            self.assertTrue(cached.is_file())
            child = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
            try:
                wait_phase(child, 'publication_ready')
                child.stdin.write('commit\n')
                child.stdin.flush()
                wait_phase(child, 'publishing')
                child.send_signal(signal.SIGTERM)
                _, error = child.communicate(timeout=10)
                self.assertEqual(child.returncode, 0, error)
            finally:
                if child.poll() is None:
                    child.kill()
                    child.wait()
            package.validate_bundle(root, home, pin)
            package.validate_native(root, expected)
            with package.runtime_lock(home):
                refused = subprocess.run(command[:-1], input='', capture_output=True, text=True, timeout=10)
            self.assertEqual(refused.returncode, package.EXIT_BUSY, 'setup ignored the live core lock')
            package.validate_bundle(root, home, pin)
            # A new MyGS build ships other native tools: --check says so with its own status,
            # and --native-only refreshes them without the cache or a download.
            (bundle / 'native/steamserviced').write_text('native fixture of a newer build')
            (bundle / 'SHA256SUMS.json').write_text(json.dumps({
                str(path.relative_to(bundle)): package.digest(path) for path in bundle.rglob('*')
                if path.is_file() and path.name != 'SHA256SUMS.json'}))
            check = [sys.executable, str(bundle / 'package_steam_runtime.py'), '--root', str(root), '--home', str(home),
                     '--bundle', str(bundle), '--check']
            stale = subprocess.run(check, capture_output=True, text=True, timeout=10)
            self.assertEqual(stale.returncode, package.EXIT_NATIVE_STALE, stale.stderr)
            repair = check[:-1] + ['--native-only', '--cache', str(base / 'no-cache')]
            with package.runtime_lock(home):
                busy = subprocess.run(repair, capture_output=True, text=True, timeout=10)
            self.assertEqual(busy.returncode, package.EXIT_BUSY, busy.stderr)
            repaired = subprocess.run(repair, capture_output=True, text=True, timeout=10)
            self.assertEqual(repaired.returncode, 0, repaired.stderr)
            self.assertFalse((base / 'no-cache').exists())
            self.assertEqual(subprocess.run(check, capture_output=True, timeout=10).returncode, 0)
            # A home from before the shim: --check asks for the native repair, which moves the link.
            (home / '.steam/sdk64').unlink()
            (home / '.steam/sdk64').symlink_to(root / 'linux64')
            self.assertEqual(subprocess.run(check, capture_output=True, timeout=10).returncode, package.EXIT_NATIVE_STALE)
            self.assertEqual(subprocess.run(repair, capture_output=True, timeout=10).returncode, 0)
            self.assertEqual(os.readlink(home / '.steam/sdk64'), str(root / 'native/sdk64'))
            self.assertEqual(subprocess.run(check, capture_output=True, timeout=10).returncode, 0)
            missing = subprocess.run([sys.executable, str(bundle / 'package_steam_runtime.py'), '--root', str(base / 'none'),
                                      '--home', str(base / 'none-home'), '--bundle', str(bundle), '--native-only'],
                                     capture_output=True, text=True, timeout=10)
            self.assertEqual(missing.returncode, 1, missing.stderr)
            self.assertFalse((base / 'none').exists())

    def native_fixture(self, bundle, glyphs=()):
        (bundle / 'native').mkdir(parents=True)
        (bundle / 'native/sdk64').mkdir()
        for name in ('steamserviced', 'libmygs-steam-bootstrap64.so', 'libmygs-steam-bootstrap32.so', 'sdk64/steamclient.so'):
            (bundle / 'native' / name).write_text('native fixture ' + name)
            (bundle / 'native' / name).chmod(0o755)
        for name in glyphs:
            (bundle / 'native/glyphs' / name).parent.mkdir(parents=True, exist_ok=True)
            (bundle / 'native/glyphs' / name).write_text('glyph ' + name)
        for name in ('package_steam_runtime.py', 'valve-runtime.json'):
            (bundle / name).write_text('fixture')
        (bundle / 'SHA256SUMS.json').write_text(json.dumps({
            str(path.relative_to(bundle)): package.digest(path) for path in bundle.rglob('*') if path.is_file()}))
        return package.native_inventory(bundle)

    def test_native_tools_are_verified_and_never_adopt_existing_files(self):
        with tempfile.TemporaryDirectory() as temporary:
            base = Path(temporary)
            bundle, root = base / 'bundle', base / 'root'
            expected = self.native_fixture(bundle)
            root.mkdir(mode=0o700)
            package.prepare_native(root, bundle, expected)
            package.validate_native(root, expected)
            (bundle / 'native/steamserviced').write_text('corrupt')
            with self.assertRaisesRegex(ValueError, 'checksum'):
                package.native_inventory(bundle)
            (root / 'native/steamserviced').write_text('owner file')
            with self.assertRaisesRegex(ValueError, 'checksum'):
                package.prepare_native(root, bundle, expected)
            self.assertEqual((root / 'native/steamserviced').read_text(), 'owner file')

    def test_validate_native_accepts_sdk64_and_glyphs(self):
        with tempfile.TemporaryDirectory() as temporary:
            base = Path(temporary)
            bundle, root = base / 'bundle', base / 'root'
            expected = self.native_fixture(bundle, glyphs=('dualsense/a.png', 'xbox/b.png'))
            self.assertIn('sdk64/steamclient.so', expected)
            self.assertIn('glyphs/dualsense/a.png', expected)
            root.mkdir(mode=0o700)
            package.prepare_native(root, bundle, expected)
            package.validate_native(root, expected)
            for directory in ('sdk64', 'glyphs', 'glyphs/dualsense', 'glyphs/xbox'):
                self.assertEqual(stat.S_IMODE((root / 'native' / directory).stat().st_mode), 0o700)
            self.assertEqual(stat.S_IMODE((root / 'native/glyphs/dualsense/a.png').stat().st_mode), 0o600)
            # An update copies the nested tree as it is.
            copy = base / 'copy'
            shutil.copytree(root / 'native', copy / 'native', symlinks=True)
            shutil.copy2(root / '.mygs-steam-native.json', copy / '.mygs-steam-native.json')
            package.validate_native(copy, expected)
            (root / 'native/glyphs/dualsense/a.png').write_text('altered')
            with self.assertRaisesRegex(ValueError, 'checksum'):
                package.validate_native(root, expected)
            (root / 'native/glyphs/dualsense/a.png').write_text('glyph dualsense/a.png')
            self.assertEqual((root / 'native/sdk64/steamclient.so').read_text(), 'native fixture sdk64/steamclient.so')
            # A bundle without glyphs is valid too, and an earlier flat install is replaced.
            flat = self.native_fixture(base / 'flat')
            package.prepare_native(root, base / 'flat', flat)
            package.validate_native(root, flat)
            self.assertFalse((root / 'native/glyphs').exists())

    def test_validate_native_rejects_altered_shim(self):
        with tempfile.TemporaryDirectory() as temporary:
            base = Path(temporary)
            bundle, root = base / 'bundle', base / 'root'
            expected = self.native_fixture(bundle)
            root.mkdir(mode=0o700)
            package.prepare_native(root, bundle, expected)
            (root / 'native/sdk64/steamclient.so').write_text('altered')
            with self.assertRaisesRegex(ValueError, 'checksum'):
                package.validate_native(root, expected)
            (root / 'native/sdk64/steamclient.so').write_text('native fixture sdk64/steamclient.so')
            (root / 'native/sdk64/extra.so').write_text('extra')
            with self.assertRaisesRegex(ValueError, 'inventory'):
                package.validate_native(root, expected)
            (bundle / 'native/sdk64/steamclient.so').unlink()
            with self.assertRaises((OSError, ValueError)):
                package.native_inventory(bundle)

    def test_an_old_managed_sdk64_link_moves_to_the_shim(self):
        with tempfile.TemporaryDirectory() as directory:
            base = Path(directory)
            pin, archive = self.fixture(base)
            root, home = self.installed(base, pin, archive)
            # Link migration before the native refresh: sdk64 stays at Valve's library.
            self.assertEqual(os.readlink(home / '.steam/sdk64'), str(root / 'linux64'))
            self.assertFalse(package.stale_sdk_link(root, home))
            (home / '.steam/sdk64').unlink()
            (home / '.steam/sdk64').symlink_to(root / 'native/sdk64')
            package.prepare(root, home, pin)
            self.assertEqual(os.readlink(home / '.steam/sdk64'), str(root / 'linux64'))
            # Native refresh before link migration: the link moves to the shim.
            (root / 'native/sdk64').mkdir(mode=0o700)
            (root / 'native/sdk64/steamclient.so').write_bytes(b'shim')
            self.assertTrue(package.stale_sdk_link(root, home))
            package.prepare(root, home, pin)
            self.assertEqual(os.readlink(home / '.steam/sdk64'), str(root / 'native/sdk64'))
            self.assertFalse(package.stale_sdk_link(root, home))
            (home / '.steam/sdk64').unlink()
            (home / '.steam/sdk64').symlink_to(base / 'elsewhere')
            with self.assertRaisesRegex(ValueError, 'symlink mismatch'):
                package.prepare(root, home, pin)
            self.assertEqual(os.readlink(home / '.steam/sdk64'), str(base / 'elsewhere'))

    def test_native_setup_rejects_a_missing_marker_or_symlink(self):
        with tempfile.TemporaryDirectory() as temporary:
            base = Path(temporary)
            expected = self.native_fixture(base / 'bundle')
            root = base / 'root'
            (root / 'native').mkdir(parents=True)
            (root / 'native/steamserviced').write_text('owner executable')
            with self.assertRaisesRegex(ValueError, 'marker'):
                package.prepare_native(root, base / 'bundle', expected)
            (base / 'bundle/native/steamserviced').unlink()
            (base / 'bundle/native/steamserviced').symlink_to(root / 'native/steamserviced')
            with self.assertRaisesRegex(ValueError, 'checksum'):
                package.native_inventory(base / 'bundle')

    def layout(self, build):
        return {'schema_version': 2, 'manifest': 'steam_client_ubuntu12',
                'packages': [{'name': spec['name'], 'members': spec['members']} for spec in build['packages']]}

    def manifest(self, build, version):
        entries = ''.join('\t"{}"\n\t{{\n\t\t"file"\t\t"{}"\n\t\t"size"\t\t"{}"\n\t\t"sha2"\t\t"{}"\n\t}}\n'.format(
            spec['name'], spec['file'], spec['size'], spec['sha256']) for spec in build['packages'])
        return '"ubuntu12"\n{\n\t"version"\t\t"' + version + '"\n' + entries + '}\n'

    def fixture(self, base, content=b'core fixture'):
        archive = base / 'core.zip'
        with zipfile.ZipFile(archive, 'w') as output:
            output.writestr('linux64/steamclient.so', content)
        pin = {
            'manifest_version': 1745623383,
            'manifest': '"ubuntu12" { "version" "1745623383" }\n',
            'packages': [{
                'name': 'bins_sdk_ubuntu12',
                'file': 'core.zip.' + 'a' * 40,
                'size': archive.stat().st_size,
                'sha256': package.digest(archive),
                'members': ['linux64/steamclient.so'],
            }],
        }
        return pin, archive

    def test_installs_only_into_new_private_directories_and_checks_corruption(self):
        with tempfile.TemporaryDirectory() as directory:
            base = Path(directory)
            pin, archive = self.fixture(base)
            root, home = base / 'root', base / 'home'
            with patch.object(package, 'download', side_effect=lambda spec, destination: destination.write_bytes(archive.read_bytes())):
                package.prepare(root, home, pin)
            package.validate_bundle(root, home, pin)
            self.assertEqual((home / '.steam/steam').resolve(), root)
            self.assertEqual((home / '.steam/sdk64').resolve(), root / 'linux64')  # No stand-in yet.
            self.assertEqual((home / '.steam/sdk32').resolve(), root / 'linux32')
            self.assertFalse((home / '.steam/steam.pid').exists())
            self.assertEqual(stat.S_IMODE(home.stat().st_mode), 0o700)
            self.assertEqual(stat.S_IMODE(root.stat().st_mode), 0o700)
            self.assertFalse((root / 'steam').exists())
            (root / 'linux64/steamclient.so').write_bytes(b'corrupt')
            with self.assertRaisesRegex(ValueError, 'checksum'):
                package.validate_bundle(root, home, pin)

    def test_first_setup_preserves_a_valid_account_only_home_skeleton(self):
        with tempfile.TemporaryDirectory() as directory:
            base = Path(directory)
            pin, archive = self.fixture(base)
            root, home = base / 'root', base / 'home'
            account = home / 'accounts/76561198000000000'
            (account / '.steam').mkdir(parents=True, mode=0o700)
            for path in [home, home / 'accounts', account]: path.chmod(0o700)
            marker = account / '.mygs-steam-account.json'
            marker.write_text(json.dumps({'version': 1, 'steamId': account.name}))
            marker.chmod(0o600)
            for name, suffix in package.LINKS.items():
                (account / '.steam' / name).symlink_to(root / suffix)
            save = account / 'newer-progress'
            save.write_bytes(b'owner newer progress')
            before = {path.relative_to(account): (path.lstat().st_ino, path.lstat().st_mtime_ns) for path in account.rglob('*')}
            with patch.object(package, 'download', side_effect=lambda spec, destination: destination.write_bytes(archive.read_bytes())):
                with package.runtime_lock(home):
                    package.prepare(root, home, pin)
            package.validate_bundle(root, home, pin)
            self.assertEqual(save.read_bytes(), b'owner newer progress')
            after = {path.relative_to(account): (path.lstat().st_ino, path.lstat().st_mtime_ns) for path in account.rglob('*')}
            self.assertEqual(before, after)

    def test_account_home_skeleton_rejects_unbound_or_unexpected_existing_data(self):
        with tempfile.TemporaryDirectory() as directory:
            home = Path(directory) / 'home'
            account = home / 'accounts/76561198000000000'
            account.mkdir(parents=True)
            for path in [home, home / 'accounts', account]: path.chmod(0o700)
            marker = account / '.mygs-steam-account.json'
            marker.write_text(json.dumps({'version': 1, 'steamId': '76561198000000001'}))
            marker.chmod(0o600)
            self.assertFalse(package.account_home_skeleton(home))
            marker.write_text(json.dumps({'version': 1, 'steamId': account.name}))
            (home / 'owner-data').write_bytes(b'keep owner data')
            self.assertFalse(package.account_home_skeleton(home))
            self.assertEqual((home / 'owner-data').read_bytes(), b'keep owner data')
            (home / 'owner-data').unlink()
            self.assertTrue(package.account_home_skeleton(home))
            marker.chmod(0o644)
            self.assertFalse(package.account_home_skeleton(home))

    def test_download_corruption_never_publishes_root_or_home(self):
        with tempfile.TemporaryDirectory() as directory:
            base = Path(directory)
            pin, _ = self.fixture(base)
            with patch.object(package, 'download', side_effect=lambda spec, destination: destination.write_bytes(b'bad download')):
                with self.assertRaisesRegex(ValueError, 'checksum|size'):
                    package.prepare(base / 'root', base / 'home', pin)
            self.assertFalse((base / 'root').exists())
            self.assertFalse((base / 'home').exists())

    def test_inventory_must_cover_the_layout_and_pinned_era_installs_stay_valid(self):
        with tempfile.TemporaryDirectory() as directory:
            base = Path(directory)
            pin, archive = self.fixture(base)
            root, home = base / 'root', base / 'home'
            with patch.object(package, 'download', side_effect=lambda spec, destination: destination.write_bytes(archive.read_bytes())):
                package.prepare(root, home, pin)
            # Markers written while MyGS pinned build 1745623383 also name the pin: no migration is needed.
            marker = json.loads((root / package.ROOT_MARKER).read_text())
            (root / package.ROOT_MARKER).write_text(json.dumps(marker | {'pin': 'f' * 64}))
            (home / package.HOME_MARKER).write_text(json.dumps({'root': str(root), 'pin': 'f' * 64}))
            package.validate_bundle(root, home, self.layout(pin))
            del marker['files']['linux64/steamclient.so']
            (root / package.ROOT_MARKER).write_text(json.dumps(marker))
            with self.assertRaisesRegex(ValueError, 'inventory'):
                package.validate_bundle(root, home, self.layout(pin))

    def test_release_takes_each_archive_from_valves_manifest(self):
        with tempfile.TemporaryDirectory() as directory:
            pin, _ = self.fixture(Path(directory))
            build = package.release(self.layout(pin), self.manifest(pin, '1792618285'))
            self.assertEqual(build['manifest_version'], 1792618285)
            self.assertEqual(build['packages'][0]['sha256'], pin['packages'][0]['sha256'])
            signed = self.manifest(pin, '1792618285') + '\n"kvsign2" { "ubuntu12" "ab" }\n"kvsignatures" { "ubuntu12" "cd" }\n'
            self.assertEqual(package.release(self.layout(pin), signed)['manifest_version'], 1792618285)
            for text in [self.manifest(pin, '0'), self.manifest(pin, '1792618285').replace('bins_sdk_ubuntu12', 'other'),
                         self.manifest(pin, '1792618285').replace(pin['packages'][0]['sha256'], 'bad'),
                         '"ubuntu12" { "version" "1" "version" ', '"other" { "version" "1" }']:
                with self.assertRaises(ValueError):
                    package.release(self.layout(pin), text)

    def installed(self, base, pin, archive):
        root, home = base / 'data/runtime', base / 'home'
        with patch.object(package, 'download', side_effect=lambda spec, destination: destination.write_bytes(archive.read_bytes())):
            package.prepare(root, home, pin)
        (root / 'native').mkdir(mode=0o700)
        (root / 'native/steamserviced').write_bytes(b'helper')
        (root / '.mygs-steam-native.json').write_text('{}')
        return root, home

    def core(self, base, passed):
        core = base / 'mygs-steam-runtime'
        reply = {'ok': passed, 'result': {'passed': passed, 'interface': None if passed else 'IClientCompat',
                                         'method': None if passed else 'SpecifyCompatTool', 'found': None if passed else 'slot 1',
                                         'steam_client_versions': ['SteamClient022', 'SteamClient023']}}
        core.write_text('#!/bin/sh\necho \'' + json.dumps(reply) + '\'\nexit ' + ('0' if passed else '1') + '\n')
        core.chmod(0o700)
        return core

    def test_update_stages_and_probes_the_latest_build_then_switches_and_rolls_back(self):
        with tempfile.TemporaryDirectory() as directory:
            base = Path(directory)
            pin, archive = self.fixture(base)
            root, home = self.installed(base, pin, archive)
            layout = self.layout(pin)
            (base / 'newer').mkdir()
            newer, newer_archive = self.fixture(base / 'newer', b'newer core')
            cache = base / 'data/runtime-downloads'
            fetch = lambda spec, destination, **_: destination.write_bytes(newer_archive.read_bytes())
            with patch.object(package, 'latest_manifest', return_value=self.manifest(pin, '1745623383')):
                self.assertEqual(package.update(root, home, layout, self.core(base, True), cache), 'current')
            # A stopped download of a build that was replaced since.
            cache.mkdir(mode=0o700, parents=True, exist_ok=True)
            (cache / ('e' * 64 + '.zip.part')).write_bytes(b'partial')
            with patch.object(package, 'latest_manifest', return_value=self.manifest(newer, '1792618285')), \
                    patch.object(package, 'download', side_effect=fetch):
                self.assertEqual(package.update(root, home, layout, self.core(base, True), cache), 'staged')
            self.assertEqual([p.name for p in cache.iterdir()], [newer['packages'][0]['sha256'] + '.zip'])
            staged = package.sibling(root, '.next')
            with patch.object(package, 'latest_manifest', return_value=self.manifest(newer, '1792618285')), \
                    patch.object(package, 'download', side_effect=AssertionError('staged build fetched again')):
                self.assertEqual(package.update(root, home, layout, self.core(base, True), cache), 'staged')
            self.assertEqual(json.loads((staged / package.ROOT_MARKER).read_text())['steam_client_versions'][-1], 'SteamClient023')
            self.assertEqual((staged / 'native/steamserviced').read_bytes(), b'helper')
            self.assertEqual((root / 'linux64/steamclient.so').read_bytes(), b'core fixture')
            package.switch(root, home, layout)
            self.assertEqual((home / '.steam/root/linux64/steamclient.so').read_bytes(), b'newer core')
            self.assertEqual(json.loads((root / package.ROOT_MARKER).read_text())['manifest_version'], 1792618285)
            package.rollback(root, home, layout)
            self.assertEqual((home / '.steam/root/linux64/steamclient.so').read_bytes(), b'core fixture')
            self.assertEqual(package.refused_versions(root), {1792618285})
            self.assertFalse(package.sibling(root, '.previous').exists())
            # A refused build is not fetched again.
            with patch.object(package, 'latest_manifest', return_value=self.manifest(newer, '1792618285')), \
                    patch.object(package, 'download', side_effect=AssertionError('refused build fetched')):
                self.assertEqual(package.update(root, home, layout, self.core(base, True), cache), 'refused')

    def test_an_optional_package_added_to_the_layout_restages_the_same_build(self):
        with tempfile.TemporaryDirectory() as directory:
            base = Path(directory)
            pin, archive = self.fixture(base)
            root, home = self.installed(base, pin, archive)
            video = base / 'video.zip'
            with zipfile.ZipFile(video, 'w') as output:
                output.writestr('steamrt64/libvideo.so', b'video fixture')
            extra = {'name': 'bins_steamrt_ubuntu12', 'file': 'video.zip.' + 'b' * 40, 'size': video.stat().st_size,
                     'sha256': package.digest(video), 'members': ['steamrt64/libvideo.so']}
            layout = self.layout(pin)
            layout['packages'].append({'name': extra['name'], 'members': extra['members'], 'optional': True})
            # An install from before the package was added stays valid, and a build without it installs.
            package.validate_bundle(root, home, layout)
            self.assertEqual(len(package.release(layout, self.manifest(pin, '1745623383'))['packages']), 1)
            cache = base / 'data/runtime-downloads'
            with patch.object(package, 'latest_manifest', return_value=self.manifest(pin, '1745623383')):
                self.assertEqual(package.update(root, home, layout, self.core(base, True), cache), 'current')
            both = pin | {'packages': pin['packages'] + [extra]}
            archives = {spec['sha256']: path for spec, path in [(pin['packages'][0], archive), (extra, video)]}
            fetch = lambda spec, destination, **_: destination.write_bytes(archives[spec['sha256']].read_bytes())
            with patch.object(package, 'latest_manifest', return_value=self.manifest(both, '1745623383')), \
                    patch.object(package, 'download', side_effect=fetch):
                self.assertEqual(package.update(root, home, layout, self.core(base, True), cache), 'staged')
                package.switch(root, home, layout)
                self.assertEqual((root / 'steamrt64/libvideo.so').read_bytes(), b'video fixture')
                self.assertEqual(package.update(root, home, layout, self.core(base, True), cache), 'current')

    def test_a_build_that_fails_the_probe_is_refused_and_never_staged(self):
        with tempfile.TemporaryDirectory() as directory:
            base = Path(directory)
            pin, archive = self.fixture(base)
            root, home = self.installed(base, pin, archive)
            (base / 'newer').mkdir()
            newer, newer_archive = self.fixture(base / 'newer', b'newer core')
            with patch.object(package, 'latest_manifest', return_value=self.manifest(newer, '1792618285')), \
                    patch.object(package, 'download', side_effect=lambda spec, destination, **_: destination.write_bytes(newer_archive.read_bytes())):
                self.assertEqual(package.update(root, home, self.layout(pin), self.core(base, False), base / 'data/cache'), 'refused')
            self.assertFalse(package.sibling(root, '.next').exists())
            self.assertEqual(package.refused_versions(root), {1792618285})
            package.validate_bundle(root, home, self.layout(pin))

    def test_an_interrupted_switch_restores_the_previous_build(self):
        with tempfile.TemporaryDirectory() as directory:
            base = Path(directory)
            pin, archive = self.fixture(base)
            root, home = self.installed(base, pin, archive)
            os.replace(root, package.sibling(root, '.previous'))
            package.recover(root)
            package.validate_bundle(root, home, self.layout(pin))

    def test_existing_owner_files_and_symlink_ancestors_are_untouched(self):
        with tempfile.TemporaryDirectory() as directory:
            base = Path(directory)
            pin, _ = self.fixture(base)
            root = base / 'root'
            root.mkdir()
            (root / 'loginusers.vdf').write_text('owner state')
            with self.assertRaises(ValueError):
                package.prepare(root, base / 'home', pin)
            self.assertEqual((root / 'loginusers.vdf').read_text(), 'owner state')
            (base / 'alias').symlink_to(base, target_is_directory=True)
            with self.assertRaisesRegex(ValueError, 'symlink'):
                package.prepare(base / 'alias/runtime', base / 'home', pin)

    def test_zip_rejects_traversal_duplicate_selected_paths_and_selected_symlinks(self):
        for name, mode in [('../escape', 0o100644), ('/absolute', 0o100644), ('linux64/steamclient.so', 0o120777)]:
            with self.subTest(name=name), tempfile.TemporaryDirectory() as directory:
                base = Path(directory)
                archive = base / 'bad.zip'
                with zipfile.ZipFile(archive, 'w') as output:
                    info = zipfile.ZipInfo(name)
                    info.external_attr = mode << 16
                    output.writestr(info, b'../../escape')
                with self.assertRaises(ValueError):
                    package.extract_zip(archive, base / 'output', [name])
                self.assertFalse((base / 'escape').exists())
        with tempfile.TemporaryDirectory() as directory:
            base = Path(directory)
            with zipfile.ZipFile(base / 'duplicate.zip', 'w') as output:
                output.writestr('core', b'one')
                with self.assertWarns(UserWarning):
                    output.writestr('core', b'two')
            with self.assertRaisesRegex(ValueError, 'duplicate'):
                package.extract_zip(base / 'duplicate.zip', base / 'output', ['core'])

    def test_tar_accepts_contained_runtime_links_but_refuses_escape_and_link_parents(self):
        for target, child in [('library.so.1', False), ('../../outside', False), ('lib', True)]:
            with self.subTest(target=target, child=child), tempfile.TemporaryDirectory() as directory:
                base = Path(directory)
                archive = base / 'runtime.tar.xz'
                with tarfile.open(archive, 'w:xz') as output:
                    entry = tarfile.TarInfo('steam-runtime/library.so.1')
                    entry.size = 3
                    output.addfile(entry, io.BytesIO(b'lib'))
                    link = tarfile.TarInfo('steam-runtime/alias')
                    link.type, link.linkname = tarfile.SYMTYPE, target
                    output.addfile(link)
                    if child:
                        entry = tarfile.TarInfo('steam-runtime/alias/child')
                        output.addfile(entry, io.BytesIO(b''))
                if target == 'library.so.1':
                    package.extract_runtime_tar(archive, base / 'output')
                    self.assertEqual((base / 'output/steam-runtime/alias').read_bytes(), b'lib')
                else:
                    with self.assertRaises(ValueError):
                        package.extract_runtime_tar(archive, base / 'output')

    def test_archive_size_caps_apply_before_extracting(self):
        with tempfile.TemporaryDirectory() as directory:
            base = Path(directory)
            _, archive = self.fixture(base)
            with patch.object(package, 'MAX_UNPACKED_BYTES', 1):
                with self.assertRaisesRegex(ValueError, 'size'):
                    package.extract_zip(archive, base / 'output', ['linux64/steamclient.so'])

    def test_driver_queries_get_execute_permission_without_making_libraries_public(self):
        with tempfile.TemporaryDirectory() as directory:
            base = Path(directory)
            with zipfile.ZipFile(base / 'query.zip', 'w') as output:
                output.writestr('ubuntu12_64/gldriverquery', b'query fixture')
                output.writestr('linux64/steamclient.so', b'library fixture')
            package.extract_zip(base / 'query.zip', base / 'output',
                                ['ubuntu12_64/gldriverquery', 'linux64/steamclient.so'],
                                executables=['ubuntu12_64/gldriverquery'])
            self.assertEqual(stat.S_IMODE((base / 'output/ubuntu12_64/gldriverquery').stat().st_mode), 0o700)
            self.assertEqual(stat.S_IMODE((base / 'output/linux64/steamclient.so').stat().st_mode), 0o600)

    def test_explicit_legacy_alias_becomes_verified_copy_and_other_links_are_not_followed(self):
        for target, checksum in [('../steamclient.dll', hashlib.sha256(b'genuine fixture').hexdigest()),
                                 ('../../outside', hashlib.sha256(b'genuine fixture').hexdigest()),
                                 ('../steamclient.dll', '0' * 64)]:
            with self.subTest(target=target, checksum=checksum), tempfile.TemporaryDirectory() as directory:
                base = Path(directory)
                archive = base / 'legacy.zip'
                with zipfile.ZipFile(archive, 'w') as output:
                    output.writestr('steamclient.dll', b'genuine fixture')
                    entry = zipfile.ZipInfo('legacycompat\\steamclient.dll')
                    entry.external_attr = 0o120755 << 16
                    output.writestr(entry, target.encode())
                    entry = zipfile.ZipInfo('legacycompat/unrequested.dll')
                    entry.external_attr = 0o120755 << 16
                    output.writestr(entry, b'../../outside')
                alias = {'member': 'legacycompat\\steamclient.dll', 'destination': 'legacycompat/steamclient.dll',
                         'link_target': '../steamclient.dll', 'source': 'steamclient.dll',
                         'size': len(b'genuine fixture'), 'sha256': checksum}
                if target == '../steamclient.dll' and checksum != '0' * 64:
                    package.extract_zip(archive, base / 'output', ['steamclient.dll'], aliases=[alias])
                    copied = base / 'output/legacycompat/steamclient.dll'
                    self.assertFalse(copied.is_symlink())
                    self.assertEqual(copied.read_bytes(), b'genuine fixture')
                    self.assertFalse((base / 'output/legacycompat/unrequested.dll').exists())
                else:
                    with self.assertRaises(ValueError):
                        package.extract_zip(archive, base / 'output', ['steamclient.dll'], aliases=[alias])
                self.assertFalse((base / 'outside').exists())

    def test_download_requires_valve_https_and_exact_size_and_hash(self):
        spec = {'file': 'core.zip.' + 'a' * 40, 'size': 4, 'sha256': hashlib.sha256(b'good').hexdigest()}
        class Response(io.BytesIO):
            headers = {'Content-Length': '4'}
        with tempfile.TemporaryDirectory() as directory:
            destination = Path(directory) / 'archive'
            with patch.object(package, 'open_url', return_value=Response(b'good')):
                package.download(spec, destination)
            self.assertEqual(destination.read_bytes(), b'good')
            with patch.object(package, 'open_url', return_value=Response(b'baad')):
                with self.assertRaisesRegex(ValueError, 'checksum'):
                    package.download(spec, destination)
            self.assertEqual(destination.read_bytes(), b'good')
            for filename in ['../../secret', 'https://example.org/archive', 'core.zip?query']:
                with self.assertRaises(ValueError):
                    package.download(spec | {'file': filename}, destination)


if __name__ == '__main__':
    unittest.main()
