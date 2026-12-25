"""Network-free pin checks for the pinned store tool package (Legendary)."""
import hashlib
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import package_tool


class ToolPackageTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.binary = b'fixture tool'
        self.license = b'fixture license'
        self.pin = {
            'version': 'fixture', 'source_commit': 'fixture-commit',
            'source_url': 'https://example.test/source',
            'license_url': 'https://example.test/license',
            'license_sha256': hashlib.sha256(self.license).hexdigest(),
            'assets': {'x86_64': {
                'name': 'fixture', 'url': 'https://example.test/tool',
                'sha256': hashlib.sha256(self.binary).hexdigest(),
            }},
        }

    def download(self, url, destination, maximum):
        destination.write_bytes(self.license if url.endswith('/license') else self.binary)

    def test_each_tool_is_pinned_for_both_architectures(self):
        for tool in ('legendary',):
            pin = package_tool.release(tool)
            self.assertEqual(sorted(pin['assets']), ['aarch64', 'x86_64'])
            self.assertEqual(len(pin['source_commit']), 40)
            self.assertIn(pin['source_commit'], pin['license_url'])
            for value in [pin['license_sha256'], *(a['sha256'] for a in pin['assets'].values())]:
                self.assertRegex(value, '^[0-9a-f]{64}$')

    def test_staged_tool_carries_provenance_and_is_reused(self):
        for tool in ('legendary',):
            destination = Path(self.temp.name) / tool
            with patch.object(package_tool, 'fetch', side_effect=self.download):
                package_tool.prepare(tool, destination, 'x86_64', self.pin)
            written = json.loads((destination / 'provenance.json').read_text())
            self.assertEqual(written, package_tool.provenance(tool, 'x86_64', self.pin))
            self.assertEqual(written['source_commit'], 'fixture-commit')
            self.assertTrue((destination / tool).stat().st_mode & 0o111)
            with patch.object(package_tool, 'fetch', side_effect=AssertionError('unexpected download')):
                package_tool.prepare(tool, destination, 'x86_64', self.pin)

    def test_download_not_matching_the_pin_is_refused(self):
        self.pin['assets']['x86_64']['sha256'] = 'a' * 64
        destination = Path(self.temp.name) / 'epic'
        with patch.object(package_tool, 'fetch', side_effect=self.download):
            with self.assertRaisesRegex(ValueError, 'Epic helper checksum mismatch'):
                package_tool.prepare('legendary', destination, 'x86_64', self.pin)
        self.assertFalse((destination / 'legendary').exists())

    def test_repository_pin_wins_over_the_package_provenance(self):
        destination = Path(self.temp.name) / 'epic'
        with patch.object(package_tool, 'fetch', side_effect=self.download):
            package_tool.prepare('legendary', destination, 'x86_64', self.pin)
        # A swapped tool whose own provenance vouches for it is still refused.
        (destination / 'legendary').write_bytes(b'tampered')
        forged = json.loads((destination / 'provenance.json').read_text())
        forged['sha256'] = hashlib.sha256(b'tampered').hexdigest()
        (destination / 'provenance.json').write_text(json.dumps(forged))
        with self.assertRaisesRegex(ValueError, 'Epic helper does not match'):
            package_tool.validate_bundle('legendary', destination, 'x86_64', self.pin)

    def test_missing_package_names_its_prepare_script(self):
        with self.assertRaisesRegex(ValueError, 'stage legendary'):
            package_tool.validate_bundle('legendary', Path(self.temp.name) / 'none', 'x86_64', self.pin)


if __name__ == '__main__':
    unittest.main()
