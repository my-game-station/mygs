import hashlib,json,tempfile,unittest
from pathlib import Path
from unittest.mock import patch
import package_steam as package
class SteamPackageTests(unittest.TestCase):
 def bundle(self,root):
  for name in package.PACKAGE_FILES:
   if name!='provenance.json':(root/name).write_bytes(b'fixture-'+name.encode())
  manifest={'inputs':'test','bun_revision':'1.4.0+34cbb9a40','architecture':'fixture','files':{name:package.digest(root/name) for name in package.PACKAGE_FILES if name!='provenance.json'}}
  (root/'provenance.json').write_text(json.dumps(manifest));return manifest
 def test_validates_all_artifacts_and_rejects_tampering(self):
  with tempfile.TemporaryDirectory() as d:
   root=Path(d);manifest=self.bundle(root)
   with patch.object(package,'build_identity',return_value={key:manifest[key] for key in ('inputs','bun_revision','architecture')}):
    self.assertEqual(package.validate_bundle(root),manifest)
    (root/'mygs-steam-helper').write_bytes(b'tampered')
    with self.assertRaises(ValueError):package.validate_bundle(root)
 def test_missing_notices_and_symlink_helpers_are_refused(self):
  with tempfile.TemporaryDirectory() as d:
   root=Path(d);manifest=self.bundle(root)
   with patch.object(package,'build_identity',return_value={key:manifest[key] for key in ('inputs','bun_revision','architecture')}):
    (root/'BUN_LICENSE.md').unlink()
    with self.assertRaises(ValueError):package.validate_bundle(root)
    (root/'BUN_LICENSE.md').write_bytes(b'fixture-BUN_LICENSE.md')
    (root/'mygs-steam-helper').unlink();(root/'mygs-steam-helper').symlink_to(root/'BUN_LICENSE.md')
    with self.assertRaises(ValueError):package.validate_bundle(root)
 def test_install_target_needs_no_bun(self):
  with tempfile.TemporaryDirectory() as d:
   root=Path(d);manifest=self.bundle(root)
   with patch.object(package,'source_files',return_value=[]),patch.object(package.platform,'machine',return_value='fixture'),\
        patch.object(package.subprocess,'check_output',side_effect=FileNotFoundError('bun')):
    manifest['inputs']=package.build_identity(check_bun=False)['inputs'];(root/'provenance.json').write_text(json.dumps(manifest))
    self.assertEqual(package.validate_bundle(root,check_bun=False),manifest)
    with self.assertRaises(FileNotFoundError):package.validate_bundle(root)
if __name__=='__main__':unittest.main()
