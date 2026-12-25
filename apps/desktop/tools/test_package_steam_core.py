"""Package validation fixtures use no accounts, games, SDK, or network."""
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import package_steam_core as package


class SteamCorePackageTests(unittest.TestCase):
    def fixture(self, directory):
        for name in package.REQUIRED | {'package_steam_runtime.py', 'valve-runtime.json'}:
            path = directory / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text('fixture\n')
            path.chmod(0o755)
        for name, source in [('package_steam_runtime.py', package.TOOLS / 'package_steam_runtime.py'),
                             ('valve-runtime.json', package.SOURCE / 'valve-runtime.json')]:
            (directory / name).write_bytes(source.read_bytes())
        (directory / 'notices/provenance.json').write_text(json.dumps({
            'sdk': '10.0.115', 'runtime': package.runtime_name(), 'platform': 'linux-x64',
            'source_sha256': package.source_identity(package.SOURCE)}))
        self.inventory(directory)

    def inventory(self, directory):
        (directory / 'SHA256SUMS.json').write_text(json.dumps({
            str(path.relative_to(directory)): package.digest(path)
            for path in directory.rglob('*') if path.is_file() and path.name != 'SHA256SUMS.json'}))

    def test_validates_notices_source_identity_and_every_file(self):
        for fault in ('changed', 'unlisted', 'missing_notice', 'stale_source', 'old_sdk', 'symlink'):
            with self.subTest(fault=fault), tempfile.TemporaryDirectory() as temporary:
                directory = Path(temporary)
                self.fixture(directory)
                package.validate_bundle(directory)
                if fault == 'changed':
                    (directory / 'mygs-steam-runtime.dll').write_text('changed')
                elif fault == 'unlisted':
                    (directory / 'unexpected.dll').write_text('unexpected')
                elif fault == 'missing_notice':
                    (directory / 'LICENSE').unlink()
                    self.inventory(directory)
                elif fault in ('stale_source', 'old_sdk'):
                    path = directory / 'notices/provenance.json'
                    metadata = json.loads(path.read_text())
                    if fault == 'old_sdk':
                        metadata['sdk'] = '8.0.427'
                    else:
                        metadata['source_sha256'] = '0' * 64
                    path.write_text(json.dumps(metadata))
                    self.inventory(directory)
                else:
                    (directory / 'native/steamserviced').unlink()
                    (directory / 'native/steamserviced').symlink_to(directory / 'mygs-steam-runtime')
                with self.assertRaises(ValueError):
                    package.validate_bundle(directory)

    def test_stages_prebuilt_helper_with_setup_files_without_an_sdk(self):
        with tempfile.TemporaryDirectory() as temporary:
            base = Path(temporary)
            source = base / 'built'
            self.fixture(source)
            with patch.object(package.subprocess, 'run', side_effect=AssertionError('unexpected build')):
                package.prepare(base / 'staged', source)
            package.validate_bundle(base / 'staged')
            self.assertEqual((base / 'staged/mygs-steam-runtime.dll').read_bytes(), (source / 'mygs-steam-runtime.dll').read_bytes())

    def test_rejects_missing_build_dependency_with_actionable_message(self):
        with tempfile.TemporaryDirectory() as temporary, patch.object(package.shutil, 'which', return_value=None):
            with self.assertRaisesRegex(ValueError, r'\.NET 10 SDK.*--runtime-bundle'):
                package.prepare(Path(temporary) / 'bundle')


if __name__ == '__main__':
    unittest.main()
