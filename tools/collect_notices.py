#!/usr/bin/env python3
"""Collect declared third-party license texts from resolved Cargo package sources."""
import argparse,json,pathlib,shutil,subprocess
ROOT=pathlib.Path(__file__).resolve().parents[1]

def collect(metadata,output):
    output=pathlib.Path(output)
    if output.exists():raise FileExistsError(output)
    output.mkdir(parents=True)
    index=[]
    for package in sorted(metadata['packages'],key=lambda p:(p['name'],p['version'])):
        if package.get('source') is None:continue
        source=pathlib.Path(package['manifest_path']).parent.resolve()
        paths=[]
        for path in source.rglob('*'):
            name=path.name.upper()
            if path.is_file() and (name.startswith(('LICENSE','COPYING','NOTICE','COPYRIGHT')) or name in ('AUTHORS','LEGAL')):
                if not path.resolve().is_relative_to(source):raise ValueError(f'license link leaves package: {path}')
                if path.stat().st_size<=1024*1024:paths.append(path)
        declared=package.get('license_file')
        if declared:
            path=(source/declared).resolve()
            if not path.is_relative_to(source):raise ValueError('declared license file leaves package')
            if path.is_file() and path.stat().st_size<=1024*1024:paths.append(path)
        row={'name':package['name'],'version':package['version'],'declared_license':package.get('license'),'source':package['source'],'texts':[]}
        destination=output/'crates'/f"{package['name']}-{package['version']}"
        for path in sorted(set(paths)):
            relative=path.relative_to(source);target=destination/relative
            target.parent.mkdir(parents=True,exist_ok=True);shutil.copyfile(path,target)
            row['texts'].append(str(target.relative_to(output)))
        index.append(row)
    (output/'index.json').write_text(json.dumps(index,indent=2)+'\n')
    (output/'README.txt').write_text('Resolved Cargo package license inventory and available license texts.\nIncludes build/target-specific packages; not a legal compatibility certification.\nNew MyGS code is covered separately by its MIT license. System tools retain their licenses.\n')
    return index

def single_text(metadata,root):
    """The licences of every third-party package that `root` links, in one text."""
    packages={p['id']:p for p in metadata['packages']};nodes={n['id']:n for n in metadata['resolve']['nodes']}
    seen=set();queue=[next(i for i,p in packages.items() if p['name']==root)]
    while queue:
        node=queue.pop()
        if node in seen:continue
        seen.add(node)
        queue+=[d['pkg'] for d in nodes[node]['deps'] if any(k['kind'] is None for k in d['dep_kinds'])]
    parts=[]
    for package in sorted((packages[i] for i in seen),key=lambda p:(p['name'],p['version'])):
        if package.get('source') is None:continue
        source=pathlib.Path(package['manifest_path']).parent
        texts=[p.read_text(errors='replace').strip() for p in sorted(source.glob('*')) if p.is_file() and p.name.upper().startswith(('LICENSE','COPYING','NOTICE','COPYRIGHT'))]
        parts.append(f"{package['name']} {package['version']}: {package.get('license') or 'see its licence file'}\n\n"+'\n\n'.join(texts))
    return ('\n\n'+'-'*80+'\n\n').join(parts)+'\n'

def main():
    p=argparse.ArgumentParser();p.add_argument('--output',type=pathlib.Path,required=True);a=p.parse_args()
    result=subprocess.run(['cargo','metadata','--manifest-path',str(ROOT/'Cargo.toml'),'--format-version','1'],check=True,capture_output=True,text=True)
    rows=collect(json.loads(result.stdout),a.output)
    print(f'Collected {sum(len(r["texts"]) for r in rows)} texts for {len(rows)} resolved third-party packages into {a.output}')
if __name__=='__main__':main()
