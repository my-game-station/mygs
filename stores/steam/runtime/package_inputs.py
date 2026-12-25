"""Stable source identity and .NET pins for a distributable, self-contained Steam helper."""
import hashlib
import re
from pathlib import Path

SOURCE = Path(__file__).resolve().parent
# Any SDK of this major version may build the helper. The bundled runtime is the pin.
DOTNET_MAJOR = '10'
TARGET_FRAMEWORK = 'net10.0'


def runtime_version(source: Path = SOURCE) -> str:
    """The exact runtime the bundle ships, read from the project file (its one owner)."""
    project = (source / 'MygsSteamRuntime.csproj').read_text()
    match = re.search(r'<RuntimeFrameworkVersion>([0-9.]+)</RuntimeFrameworkVersion>', project)
    if not match:
        raise ValueError('MygsSteamRuntime.csproj does not pin RuntimeFrameworkVersion')
    return match.group(1)


def runtime_name(source: Path = SOURCE) -> str:
    return 'Microsoft.NETCore.App ' + runtime_version(source)


def sdk_accepted(version: str) -> bool:
    return version.split('.', 1)[0] == DOTNET_MAJOR


def source_identity(source: Path) -> str:
    paths = [path for path in source.iterdir() if path.is_file()]
    for directory in ('native', 'third-party', '../../../input/steam-shim'):
        paths.extend(path for path in (source / directory).rglob('*') if path.is_file())
    digest = hashlib.sha256()
    for path in sorted(paths):
        digest.update(str(path.relative_to(source, walk_up=True)).encode() + b'\0')
        digest.update(path.read_bytes())
    return digest.hexdigest()
