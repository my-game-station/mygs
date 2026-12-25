#!/usr/bin/env python3
"""client_updates publishing checks with fake aapt2/apksigner; no SDK or real update directory."""
import json
import os
from pathlib import Path
import tempfile
import unittest
from unittest import mock

import client_updates

DIGEST = 'AB' * 32


class Publish(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        tools = self.root / 'sdk/build-tools/1.0'
        tools.mkdir(parents=True)
        (tools / 'aapt2').write_text("#!/bin/bash\necho \"package: name='$FAKE_PKG' versionCode='7' versionName='1.2.3'\"\n"
                                         "echo \"native-code: ${FAKE_ABIS-'arm64-v8a' 'armeabi-v7a'}\"\n")
        (tools / 'apksigner').write_text(f'#!/bin/bash\necho "Signer #1 certificate SHA-256 digest: {DIGEST}"\n')
        for tool in tools.iterdir():
            tool.chmod(0o755)
        self.apks = {}
        for module in client_updates.APK_PACKAGES:
            apk = self.root / f'{module}.apk'
            apk.write_bytes(module.encode())
            self.apks[module] = apk
        self.dist = self.root / 'dist'
        self.dist.mkdir()
        self.dest = self.root / 'dest'

    def run_publish(self, version, **env):
        # Both modules share one fake package name, so publish one module at a time.
        env = {'ANDROID_HOME': str(self.root / 'sdk'), 'FAKE_PKG': 'app.mygs.phone', **env}
        with mock.patch.dict(os.environ, env):
            apks = {'phone': self.apks['phone']}
            client_updates.publish(self.root / 'norepo', apks, version, self.dist, self.dest)

    def test_publishes_hashed_files_and_copies_to_dist(self):
        self.run_publish('1.2.3')
        sidecars = list(self.dest.glob('*.json'))
        self.assertEqual(len(sidecars), 1)
        info = json.loads(sidecars[0].read_text())
        self.assertEqual(set(info), {'package', 'versionCode', 'versionName', 'signerSha256', 'sha256', 'size'})
        self.assertEqual(info['signerSha256'], DIGEST.lower())
        for path in (sidecars[0], self.dest / f"{info['sha256']}.apk"):
            self.assertEqual(path.stat().st_mode & 0o777, 0o600)
        self.assertTrue((self.dist / 'mygs-phone-1.2.3.apk').is_file())

    def test_prune_keeps_the_served_entry_and_removes_superseded_ones_after_a_day(self):
        self.dest.mkdir()
        now = 1_000_000_000

        def entry(code, signer='s', package='app.mygs.phone', age=2 * client_updates.KEEP_SUPERSEDED):
            digest = f'{package}-{signer}-{code}'
            (self.dest / f'{digest}.json').write_text(json.dumps(
                {'package': package, 'signerSha256': signer, 'versionCode': code, 'sha256': digest}))
            apk = self.dest / f'{digest}.apk'
            apk.write_bytes(b'apk')
            os.utime(apk, (now - age, now - age))
            return digest

        old, served = entry(1), entry(3)
        fresh = entry(2, age=60)
        kept = [served, fresh, entry(1, signer='other'), entry(1, package='app.mygs.tv')]
        (self.dest / 'damaged.json').write_text('{')
        client_updates.prune(self.dest, now)
        self.assertEqual(list(self.dest.glob(f'{old}.*')), [])
        for digest in kept:
            self.assertEqual(len(list(self.dest.glob(f'{digest}.*'))), 2, digest)
        self.assertTrue((self.dest / 'damaged.json').is_file())

    def test_wrong_version_publishes_nothing(self):
        with self.assertRaises(ValueError):
            self.run_publish('9.9.9')
        self.assertEqual(list(self.dest.glob('*.json')), [])
        self.assertEqual(list(self.dist.iterdir()), [])

    def test_a_test_abi_build_publishes_nothing(self):
        for abis in ("'arm64-v8a'", "'x86_64'"):
            with self.assertRaises(ValueError):
                self.run_publish('1.2.3', FAKE_ABIS=abis)
        self.assertEqual(list(self.dest.glob('*.json')), [])
        self.assertEqual(list(self.dist.iterdir()), [])


if __name__ == '__main__':
    unittest.main()
