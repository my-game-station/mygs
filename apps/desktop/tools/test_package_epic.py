"""Network-free package integrity and atomic staging regressions."""
import hashlib
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import package_epic as package


class PackageTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.destination = Path(self.temp.name) / 'epic'
        self.binary = b'fixture helper'
        self.license = b'fixture license'
        pin = {
            'version': 'fixture', 'source_commit': 'fixture-commit',
            'source_url': 'https://example.test/source',
            'license_url': 'https://example.test/license',
            'license_sha256': hashlib.sha256(self.license).hexdigest(),
            'assets': {'x86_64': {
                'name': 'fixture', 'url': 'https://example.test/helper',
                'sha256': hashlib.sha256(self.binary).hexdigest(),
            }},
        }
        self.pins = patch.object(package, 'release', return_value=pin)
        self.pins.start()
        self.addCleanup(self.pins.stop)

    def download(self, url, destination, maximum):
        destination.write_bytes(self.license if url.endswith('/license') else self.binary)

    def test_verified_package_is_reused_without_network(self):
        with patch.object(package, 'fetch', side_effect=self.download):
            package.prepare(self.destination, 'x86_64')
        with patch.object(package, 'fetch', side_effect=AssertionError('unexpected download')):
            package.prepare(self.destination, 'x86_64')
        self.assertTrue((self.destination / 'legendary').stat().st_mode & 0o111)

    def test_bad_download_never_replaces_an_existing_package(self):
        with patch.object(package, 'fetch', side_effect=self.download):
            package.prepare(self.destination, 'x86_64')
        original = (self.destination / 'legendary').read_bytes()
        package.release()['assets']['x86_64']['sha256'] = 'a' * 64
        with patch.object(package, 'fetch', side_effect=self.download):
            with self.assertRaisesRegex(ValueError, 'checksum mismatch'):
                package.prepare(self.destination, 'x86_64')
        self.assertEqual((self.destination / 'legendary').read_bytes(), original)

    def test_self_declared_digest_cannot_authorize_a_modified_helper(self):
        with patch.object(package, 'fetch', side_effect=self.download):
            package.prepare(self.destination, 'x86_64')
        (self.destination / 'legendary').write_bytes(b'tampered')
        with self.assertRaisesRegex(ValueError, 'checksum mismatch'):
            package.validate_bundle(self.destination, 'x86_64')

    def test_unsupported_architecture_fails_before_download(self):
        with patch.object(package, 'fetch', side_effect=AssertionError('unexpected download')):
            with self.assertRaisesRegex(ValueError, 'No packaged Epic helper'):
                package.prepare(self.destination, 'riscv64')
        self.assertFalse(self.destination.exists())


if __name__ == '__main__':
    unittest.main()
