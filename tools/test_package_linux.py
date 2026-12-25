import contextlib
import hashlib
import io
import json
from pathlib import Path
import platform
import runpy
import tempfile
import unittest

from package_linux import BINARIES, CLIENT_BINARIES, ROOT, package
import streaming_bundle as bundle


def layer_fixture(layer):
    layer.mkdir(parents=True)
    (layer / bundle.LAYER_LIBRARY).write_bytes(b'fixture layer')
    (layer / bundle.GL_LIBRARY).write_bytes(b'fixture gl library')
    (layer / 'i386').mkdir()
    (layer / bundle.GL_LIBRARY_32).write_bytes(b'fixture 32-bit gl library')
    (layer / bundle.LAYER_MANIFEST).write_text(json.dumps({'layer': {
        'name': 'VK_LAYER_MYGS_capture', 'library_path': './' + bundle.LAYER_LIBRARY}}))


def runtime_fixture(runtime):
    # Use the host's existing ELF so installer loader checks exercise a real file.
    elf = Path('/bin/true').read_bytes()
    arch = platform.machine()
    wsi = runtime / 'share/vulkan/implicit_layer.d'
    wsi.mkdir(parents=True)
    lib = f'libVkLayer_FROG_gamescope_wsi_{arch}.so'
    (wsi / lib).write_bytes(elf)
    (wsi / f'VkLayer_FROG_gamescope_wsi.{arch}.json').write_text(json.dumps({'layer': {
        'name': f'VK_LAYER_FROG_gamescope_wsi_{arch}', 'library_path': './' + lib}}))
    (runtime / 'bin').mkdir()
    for name in ('streamscope', 'gamescope-mygs', 'gamescopereaper'):
        path = runtime / 'bin' / name
        path.write_bytes(elf)
        path.chmod(0o755)
    (runtime / 'lib').mkdir()
    (runtime / 'lib/libavif.so.16').write_bytes(elf)
    for name in ('UPSTREAM_LICENSE', 'share/licenses/gamescope-pts/UPSTREAM_LICENSE',
                 'share/gamescope/scripts/test.lua', 'share/gamescope/looks/test.cube'):
        path = runtime / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(name)
    (runtime / 'provenance.json').write_text(json.dumps({
        'fork': bundle.GAMESCOPE_FORK, 'commit': bundle.GAMESCOPE_COMMIT,
        'binary_sha256': hashlib.sha256(elf).hexdigest()}))


class PackageTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name) / 'source'
        self.bins = self.root / 'target/debug'
        layer_fixture(self.bins / 'vulkan-layer')
        for name in BINARIES:
            (self.bins / name).write_bytes(b'owned binary fixture')
        (self.bins / 'mynav.exe').write_bytes(b'launcher navigation fixture')
        (self.root / 'mss/mynav').mkdir(parents=True)
        (self.root / 'mss/mynav/LICENSE-Xalia').write_text('Xalia fixture')
        (self.root / 'LICENSE').write_text('MIT fixture')
        self.output = Path(temp.name) / 'package'

    def test_minimal_archive_ships_layer_beside_host_and_excludes_profiles(self):
        (self.root / 'local').mkdir()
        (self.root / 'local/host.json').write_text('SECRET_TOKEN')
        package(self.root, 'debug', self.output)
        self.assertEqual({p.name for p in (self.output / 'bin').iterdir()}, set(BINARIES) | {'vulkan-layer', 'mynav.exe'})
        self.assertEqual((self.output / 'licenses/LICENSE-Xalia').read_text(), 'Xalia fixture')
        bundle.validate_layer(self.output / 'bin/vulkan-layer')
        self.assertIsNone(bundle.discover_runtime(self.output / 'bin/myhost'))
        self.assertFalse(any(b'SECRET_TOKEN' in p.read_bytes() for p in self.output.rglob('*') if p.is_file()))
        with self.assertRaises(FileExistsError):
            package(self.root, 'debug', self.output)

    def test_a_build_without_mynav_is_packaged_with_a_note(self):
        (self.bins / 'mynav.exe').unlink()
        with contextlib.redirect_stderr(io.StringIO()) as notes:
            package(self.root, 'debug', self.output)
        self.assertIn('mynav.exe', notes.getvalue())
        self.assertFalse((self.output / 'bin/mynav.exe').exists())
        self.assertFalse((self.output / 'licenses/LICENSE-Xalia').exists())

    def test_bundled_compositor_is_relocatable_and_discovered_from_host(self):
        runtime = self.root / 'local/runtime/gamescope-pts'
        runtime_fixture(runtime)
        package(self.root, 'debug', self.output)
        moved = self.output.with_name('relocated')
        self.output.rename(moved)
        selected = bundle.discover_runtime(moved / 'bin/myhost')
        self.assertEqual(selected, moved / 'libexec/gamescope-pts')
        bundle.validate_runtime(selected)
        files = json.loads((moved / 'manifest.json').read_text())['files']
        self.assertIn('libexec/gamescope-pts/provenance.json', files)
        self.assertIn('libexec/gamescope-pts/lib/libavif.so.16', files)
        self.assertIn('bin/vulkan-layer/' + bundle.LAYER_LIBRARY, files)

    def test_rejects_missing_layer_invalid_provenance_and_linked_payload(self):
        runtime = self.root / 'local/runtime/gamescope-pts'
        runtime_fixture(runtime)
        manifest = runtime / 'provenance.json'
        provenance = json.loads(manifest.read_text())
        for field, value in [('fork', 'https://example.invalid/fork.git'), ('commit', '0' * 40)]:
            with self.subTest(field=field):
                manifest.write_text(json.dumps(provenance | {field: value}))
                with self.assertRaisesRegex(ValueError, 'provenance'):
                    package(self.root, 'debug', self.output)
        manifest.write_text(json.dumps(provenance))
        (runtime / 'bin/streamscope').write_bytes(b'changed after build')
        with self.assertRaisesRegex(ValueError, 'provenance'):
            package(self.root, 'debug', self.output)
        (runtime / 'bin/escaped').symlink_to(self.root / 'LICENSE')
        with self.assertRaisesRegex(ValueError, 'link'):
            package(self.root, 'debug', self.output)
        (self.bins / 'vulkan-layer' / bundle.LAYER_LIBRARY).unlink()
        with self.assertRaisesRegex(ValueError, 'component'):
            package(self.root, 'debug', self.output)
        self.assertFalse(self.output.exists())

    def test_other_architecture_packages_the_client_only(self):
        other = 'aarch64' if platform.machine() != 'aarch64' else 'x86_64'
        with self.assertRaises(FileNotFoundError):
            package(self.root, 'debug', self.output, arch=other)
        cross = self.root / f'target/{other}-unknown-linux-gnu/debug'
        cross.mkdir(parents=True)
        for name in CLIENT_BINARIES:
            (cross / name).write_bytes(b'cross binary fixture')
        (cross / 'mynav.exe').write_bytes(b'not for a receiver')
        runtime_fixture(self.root / 'local/runtime/gamescope-pts')
        package(self.root, 'debug', self.output, arch=other)
        self.assertEqual({p.name for p in (self.output / 'bin').iterdir()}, set(CLIENT_BINARIES))
        self.assertEqual((self.output / 'bin/myclient').read_bytes(), b'cross binary fixture')
        self.assertFalse((self.output / 'libexec').exists())
        self.assertFalse((self.output / 'licenses/LICENSE-Xalia').exists())
        manifest = json.loads((self.output / 'manifest.json').read_text())
        self.assertEqual((manifest['architecture'], manifest['contents']), (other, 'client'))
        with self.assertRaisesRegex(ValueError, 'unsupported'):
            package(self.root, 'debug', self.output.with_name('riscv'), arch='riscv64')

    def test_packager_identity_matches_pinned_builder(self):
        build = runpy.run_path(str(ROOT / 'dependencies/gamescope-pts/build.py'))
        self.assertEqual(bundle.GAMESCOPE_FORK, build['STREAMSCOPE_URL'])
        self.assertEqual(bundle.GAMESCOPE_COMMIT, build['STREAMSCOPE_COMMIT'])


if __name__ == '__main__':
    unittest.main()
