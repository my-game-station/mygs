#!/usr/bin/env python3
"""Stage the self-contained Steam core helper; never download or start Valve code."""
import argparse
import hashlib
import json
import os
from pathlib import Path, PurePosixPath
import shutil
import subprocess
import sys
import tempfile

TOOLS = Path(__file__).resolve().parent
SOURCE = TOOLS.parents[2] / 'stores/steam/runtime'
DEFAULT_DESTINATION = TOOLS.parents[2] / 'local/desktop-resources/steam-runtime'
sys.path.insert(0, str(SOURCE))
from package_inputs import DOTNET_MAJOR, runtime_name, runtime_version, sdk_accepted, source_identity


def pinned_sdk() -> Path:
    """The pinned .NET SDK in local/dotnet-sdk, fetched once (dependencies/dotnet/fetch.py)."""
    sys.path.insert(0, str(Path(__file__).resolve().parents[3] / 'dependencies' / 'dotnet'))
    import fetch
    return fetch.sdk()

REQUIRED = {'mygs-steam-runtime', 'mygs-steam-runtime.dll', 'libhostfxr.so',
            'libcoreclr.so', 'LICENSE', 'README.md', 'notices/provenance.json',
            f'notices/dotnet-{runtime_version()}-LICENSE.TXT',
            f'notices/dotnet-{runtime_version()}-THIRD-PARTY-NOTICES.TXT',
            'notices/LICENSE.OpenSteamworks.Native', 'native/steamserviced',
            'native/libmygs-steam-bootstrap64.so', 'native/libmygs-steam-bootstrap32.so',
            'native/sdk64/steamclient.so'}


def digest(path):
    with path.open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def validate_bundle(directory, *, staged=True):
    directory = Path(directory)
    if directory.is_symlink() or not directory.is_dir():
        raise ValueError('Steam runtime package is missing; run package_steam_core.py')
    manifest_path = directory / 'SHA256SUMS.json'
    if manifest_path.is_symlink() or manifest_path.stat().st_size > 1024 * 1024:
        raise ValueError('Invalid Steam runtime package inventory')
    checksums = json.loads(manifest_path.read_text())
    required = REQUIRED | ({'package_steam_runtime.py', 'valve-runtime.json'} if staged else set())
    if not isinstance(checksums, dict) or not required <= checksums.keys():
        raise ValueError('Steam runtime package is incomplete')
    actual = set()
    for path in directory.rglob('*'):
        if path.is_symlink() or not (path.is_file() or path.is_dir()):
            raise ValueError('Steam runtime package contains a link or special file')
        if path.is_file() and path != manifest_path:
            actual.add(str(path.relative_to(directory)))
    if actual != checksums.keys():
        raise ValueError('Steam runtime package inventory differs from its files')
    for name, checksum in checksums.items():
        path = PurePosixPath(name)
        if path.is_absolute() or '..' in path.parts or '\\' in name or not path.parts:
            raise ValueError('Invalid Steam runtime package path')
        if digest(directory / name) != checksum:
            raise ValueError('Steam runtime package checksum mismatch: ' + name)
    provenance = json.loads((directory / 'notices/provenance.json').read_text())
    if (not sdk_accepted(str(provenance.get('sdk', ''))) or provenance.get('runtime') != runtime_name()
            or provenance.get('platform') != 'linux-x64' or provenance.get('source_sha256') != source_identity(SOURCE)):
        raise ValueError('Steam runtime package does not match this MyGS build')
    if staged and (digest(directory / 'package_steam_runtime.py') != digest(TOOLS / 'package_steam_runtime.py')
                   or digest(directory / 'valve-runtime.json') != digest(SOURCE / 'valve-runtime.json')):
        raise ValueError('Steam runtime setup files do not match this MyGS build')
    for name in ('mygs-steam-runtime', 'native/steamserviced', 'native/libmygs-steam-bootstrap64.so',
                 'native/libmygs-steam-bootstrap32.so', 'native/sdk64/steamclient.so'):
        if not os.access(directory / name, os.X_OK):
            raise ValueError('Steam runtime package executable is not executable: ' + name)
    return checksums


def prepare(destination=DEFAULT_DESTINATION, runtime_bundle=None):
    if runtime_bundle is None:
        try:
            validate_bundle(destination)
            return
        except (OSError, ValueError):
            pass
    expected = source_identity(SOURCE)
    destination.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=destination.parent, prefix='.steam-core-package-') as temporary:
        staged = Path(temporary) / 'bundle'
        if runtime_bundle is not None:
            validate_bundle(runtime_bundle, staged=False)
            shutil.copytree(runtime_bundle, staged)
        else:
            dotnet = os.environ.get('DOTNET') or str(pinned_sdk())
            if not shutil.which(dotnet):
                raise ValueError(f'Building MyGS Steam support requires a .NET {DOTNET_MAJOR} SDK and multilib C/C++ compilers. Install build dependencies or pass --runtime-bundle with a verified prebuilt bundle. End users do not need the SDK.')
            environment = {**os.environ, 'DOTNET': dotnet, 'DOTNET_ROOT': str(Path(dotnet).resolve().parent)}
            subprocess.run(['sh', str(SOURCE / 'build-package.sh'), str(staged.resolve())], check=True, env=environment)
            validate_bundle(staged, staged=False)
        if expected != source_identity(SOURCE):
            raise ValueError('Steam runtime source changed during packaging; rebuild after changes finish')
        shutil.copy2(TOOLS / 'package_steam_runtime.py', staged)
        shutil.copy2(SOURCE / 'valve-runtime.json', staged)
        checksums = {str(path.relative_to(staged)): digest(path) for path in sorted(staged.rglob('*'))
                     if path.is_file() and path.name != 'SHA256SUMS.json'}
        (staged / 'SHA256SUMS.json').write_text(json.dumps(checksums, indent=2) + '\n')
        validate_bundle(staged)
        old = Path(temporary) / 'previous'
        if destination.exists():
            os.replace(destination, old)
        try:
            os.replace(staged, destination)
        except BaseException:
            if old.exists():
                os.replace(old, destination)
            raise


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--destination', type=Path, default=DEFAULT_DESTINATION)
    parser.add_argument('--runtime-bundle', type=Path, help='Previously built, verified self-contained helper bundle')
    args = parser.parse_args()
    try:
        prepare(args.destination, args.runtime_bundle)
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        parser.exit(1, str(error) + '\n')
