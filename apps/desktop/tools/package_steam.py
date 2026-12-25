#!/usr/bin/env python3
"""Build/stage MyGS Steam support with its locked dependencies and rebuild inputs."""
import argparse,hashlib,json,os,platform,shutil,subprocess,tarfile,tempfile
from pathlib import Path
TOOLS=Path(__file__).resolve().parent
ROOT=TOOLS.parents[2]
HELPER=ROOT/'stores/steam/helper'
DEFAULT_DESTINATION=TOOLS.parents[2]/'local/desktop-resources/steam'
PACKAGE_FILES=('mygs-steam-helper','THIRD_PARTY_NOTICES.txt','BUN_LICENSE.md','source.tar.gz','provenance.json')
def digest(path):
 with path.open('rb') as stream:return hashlib.file_digest(stream,'sha256').hexdigest()
def source_files():
 files=[HELPER/name for name in ('package.json','bun.lock','build.ts','tsconfig.json','README.md','THIRD_PARTY_NOTICES.txt')]
 for folder in ('src','scripts','test'):
  files.extend(sorted((HELPER/folder).rglob('*.ts')))
 return [p for p in files if p.is_file()]
def build_identity(check_bun=True):
 pin=json.loads((TOOLS/'steam-package.json').read_text())
 if digest(TOOLS/'steam-bun-LICENSE.md')!=pin['license_sha256']:raise ValueError('Steam Bun runtime notices do not match their pin')
 hasher=hashlib.sha256()
 for path in source_files():hasher.update(str(path.relative_to(HELPER)).encode());hasher.update(path.read_bytes())
 hasher.update((TOOLS/'steam-package.json').read_bytes())
 identity={'inputs':hasher.hexdigest(),'architecture':platform.machine()}
 # The installed Bun builds the helper; a new Bun rebuilds it because the revision is part of the identity.
 # The built helper is self-contained, so only the build machine checks Bun; an install target needs none.
 if check_bun:identity['bun_revision']=subprocess.check_output(['bun','--revision'],text=True).strip()
 return identity
def validate_bundle(directory,*,check_bun=True):
 expected=build_identity(check_bun)
 for name in PACKAGE_FILES:
  path=directory/name
  if path.is_symlink() or not path.is_file():raise ValueError('Packaged Steam support is missing; run apps/desktop/tools/package_steam.py')
 if (directory/'provenance.json').stat().st_size>32768:raise ValueError('Invalid Steam support provenance')
 manifest=json.loads((directory/'provenance.json').read_text())
 if any(manifest.get(key)!=value for key,value in expected.items()):raise ValueError('Steam support does not match this MyGS build')
 for name in PACKAGE_FILES:
  if name!='provenance.json' and digest(directory/name)!=manifest.get('files',{}).get(name):raise ValueError('Packaged Steam support checksum mismatch')
 return manifest
def prepare(destination=DEFAULT_DESTINATION):
 try:
  validate_bundle(destination);(destination/'mygs-steam-helper').chmod(0o755);return
 except (OSError,ValueError):pass
 expected=build_identity()
 subprocess.run(['bun','install','--frozen-lockfile'],cwd=HELPER,check=True)
 subprocess.run(['bun','run','build'],cwd=HELPER,check=True)
 if expected!=build_identity():raise ValueError('Steam helper source changed during packaging; retry once changes finish')
 destination.parent.mkdir(parents=True,exist_ok=True)
 with tempfile.TemporaryDirectory(dir=destination.parent,prefix='.steam-package-') as d:
  staged=Path(d)
  shutil.copy2(HELPER/'dist/mygs-steam-helper',staged/'mygs-steam-helper');(staged/'mygs-steam-helper').chmod(0o755)
  shutil.copy2(HELPER/'THIRD_PARTY_NOTICES.txt',staged/'THIRD_PARTY_NOTICES.txt')
  shutil.copy2(TOOLS/'steam-bun-LICENSE.md',staged/'BUN_LICENSE.md')
  with tarfile.open(staged/'source.tar.gz','w:gz') as archive:
   for path in source_files():archive.add(path,arcname='steam-helper/'+str(path.relative_to(HELPER)),recursive=False)
   archive.add(ROOT/'LICENSE',arcname='steam-helper/LICENSE',recursive=False)
  identity=expected|{'files':{name:digest(staged/name) for name in PACKAGE_FILES if name!='provenance.json'}}
  (staged/'provenance.json').write_text(json.dumps(identity,indent=2)+'\n')
  validate_bundle(staged)
  destination.mkdir(parents=True,exist_ok=True)
  for name in PACKAGE_FILES:os.replace(staged/name,destination/name)
if __name__=='__main__':
 parser=argparse.ArgumentParser();parser.add_argument('--destination',type=Path,default=DEFAULT_DESTINATION);args=parser.parse_args();prepare(args.destination)
