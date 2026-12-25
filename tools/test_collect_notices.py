import pathlib,tempfile,unittest
from collect_notices import collect
class NoticeTests(unittest.TestCase):
 def test_only_resolved_third_party_license_files_are_collected(self):
  with tempfile.TemporaryDirectory() as d:
   base=pathlib.Path(d);source=base/'crate';source.mkdir()
   (source/'Cargo.toml').write_text('package fixture');(source/'LICENSE-MIT').write_text('public license fixture')
   (source/'credentials.json').write_text('PRIVATE_DO_NOT_COPY')
   local=base/'workspace';local.mkdir();(local/'LICENSE').write_text('LOCAL_SECRET_FIXTURE')
   metadata={'packages':[{'name':'third','version':'1','source':'registry+fixture','manifest_path':str(source/'Cargo.toml'),'license':'MIT'}, {'name':'local','version':'1','source':None,'manifest_path':str(local/'Cargo.toml'),'license':'MIT'}]}
   output=base/'notices';rows=collect(metadata,output)
   self.assertEqual(len(rows),1);self.assertEqual(len(rows[0]['texts']),1)
   texts=b''.join(p.read_bytes() for p in output.rglob('*') if p.is_file())
   self.assertNotIn(b'PRIVATE_DO_NOT_COPY',texts);self.assertNotIn(b'LOCAL_SECRET_FIXTURE',texts)
 def test_declared_license_cannot_leave_package(self):
  with tempfile.TemporaryDirectory() as d:
   base=pathlib.Path(d);source=base/'crate';source.mkdir();(base/'outside').write_text('private fixture')
   item={'name':'bad','version':'1','source':'registry+fixture','manifest_path':str(source/'Cargo.toml'),'license':'MIT','license_file':'../outside'}
   with self.assertRaises(ValueError):collect({'packages':[item]},base/'out')
if __name__=='__main__':unittest.main()
