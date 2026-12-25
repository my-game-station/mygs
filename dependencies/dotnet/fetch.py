#!/usr/bin/env python3
"""The pinned .NET 10 SDK that builds the Steam core (stores/steam/runtime).

Downloaded once from Microsoft, checked against its published SHA-512 and unpacked into
local/dotnet-sdk/<version>/ (git-ignored), so a build never downloads it again. Run it on its
own to fetch ahead of a build; package_steam_core.py calls sdk() itself.
"""
import hashlib
import platform
import shutil
import subprocess
import sys
import tarfile
import tempfile
import urllib.request
from pathlib import Path

VERSION = '10.0.404'  # ships runtime 10.0.15, the RuntimeFrameworkVersion of MygsSteamRuntime.csproj
FILES = {
    'x86_64': ('linux-x64', '577d0eb17fec33d029104c5c63a1ab0accc3e28776274abef2218dbac5af18d2109b5406d26b31d76f5c245215e3ba0926a94c20246c672c41847c9e1eb1dc50'),
    'aarch64': ('linux-arm64', '3533a3869da219cac45c567aadac3d8e96cdf1c6a04fe1c1d5fdeefea5d45af8424488f0144730d11b4a751f7ad546fb11e4c2b2725cd8401efee726711f8f11'),
}


def _checkout() -> Path:
    """The main checkout, so every worktree shares one SDK in its local/."""
    here = Path(__file__).resolve().parents[2]
    try:
        common = subprocess.run(['git', '-C', str(here), 'rev-parse', '--path-format=absolute', '--git-common-dir'],
                                capture_output=True, text=True, check=True, timeout=10).stdout.strip()
        return Path(common).parent
    except (OSError, subprocess.SubprocessError):
        return here


ROOT = _checkout() / 'local' / 'dotnet-sdk'


def sdk(root: Path = ROOT) -> Path:
    """The `dotnet` program of the pinned SDK, fetched and verified on first use."""
    home = root / VERSION
    program = home / 'dotnet'
    if (home / '.verified').is_file() and program.is_file():
        return program
    rid, expected = FILES.get(platform.machine(), (None, None))
    if rid is None:
        raise ValueError(f'no pinned .NET SDK for {platform.machine()}')
    url = f'https://builds.dotnet.microsoft.com/dotnet/Sdk/{VERSION}/dotnet-sdk-{VERSION}-{rid}.tar.gz'
    root.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=root, prefix='.fetch-') as temporary:
        archive = Path(temporary) / 'sdk.tar.gz'
        digest = hashlib.sha512()
        with urllib.request.urlopen(url, timeout=60) as response, archive.open('wb') as out:
            while chunk := response.read(1 << 20):
                digest.update(chunk)
                out.write(chunk)
        if digest.hexdigest() != expected:
            raise ValueError(f'.NET SDK {VERSION} download does not match its pinned SHA-512')
        unpacked = Path(temporary) / 'sdk'
        with tarfile.open(archive) as tar:
            tar.extractall(unpacked, filter='data')
        (unpacked / '.verified').write_text(expected + '\n')
        if home.exists():
            shutil.rmtree(home)
        unpacked.rename(home)
    return program


if __name__ == '__main__':
    print(sdk())
    sys.exit(0)
