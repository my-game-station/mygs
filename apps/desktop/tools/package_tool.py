#!/usr/bin/env python3
"""Stage pinned external store helpers and their licenses without accessing accounts."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import subprocess
import tempfile

TOOLS = Path(__file__).resolve().parent
RESOURCES = TOOLS.parents[2] / 'local/desktop-resources'
# tool: (store shown in messages, resources folder and bun script suffix)
STORES = {'legendary': ('Epic', 'epic'), 'gogdl': ('GOG', 'gog'), 'nile': ('Amazon', 'amazon')}


def package_files(tool):
    return (tool, 'LICENSE', 'provenance.json')


def default_destination(tool):
    return RESOURCES / STORES[tool][1]


def release(tool):
    return json.loads((TOOLS / f'{tool}-package.json').read_text())


def architecture(tool, value=None, pin=None):
    pin = pin or release(tool)
    value = value or platform.machine()
    value = {'amd64': 'x86_64', 'arm64': 'aarch64'}.get(value, value)
    if value not in pin['assets']:
        raise ValueError(f'No packaged {STORES[tool][0]} helper for {value}')
    return value


def provenance(tool, arch, pin=None):
    pin = pin or release(tool)
    asset = pin['assets'][arch]
    return {
        'version': pin['version'], 'architecture': arch,
        'asset': asset['name'], 'url': asset['url'], 'sha256': asset['sha256'],
        'license': 'GPL-3.0', 'license_url': pin['license_url'],
        'license_sha256': pin['license_sha256'],
        'source_url': pin['source_url'], 'source_commit': pin['source_commit'],
    }


def digest(path):
    checksum = hashlib.sha256()
    with path.open('rb') as stream:
        for block in iter(lambda: stream.read(65536), b''):
            checksum.update(block)
    return checksum.hexdigest()


def validate_bundle(tool, directory, arch=None, pin=None):
    """Use repository pins, not a package's self-declared digest, as authority."""
    pin = pin or release(tool)
    store, _ = STORES[tool]
    expected = provenance(tool, architecture(tool, arch, pin), pin)
    for name in package_files(tool):
        path = directory / name
        if path.is_symlink() or not path.is_file():
            raise ValueError(f'Packaged {store} support is missing; stage {tool} before installing')
    if (directory / 'provenance.json').stat().st_size > 16384:
        raise ValueError(f'Invalid packaged {store} provenance')
    if json.loads((directory / 'provenance.json').read_text()) != expected:
        raise ValueError(f'Packaged {store} helper does not match this MyGS build')
    if digest(directory / tool) != expected['sha256']:
        raise ValueError(f'Packaged {store} helper checksum mismatch')
    if digest(directory / 'LICENSE') != expected['license_sha256']:
        raise ValueError(f'Packaged {store} license checksum mismatch')
    return expected


def fetch(url, destination, maximum):
    # Disable curl configuration and restrict original/redirect protocols. The
    # only URLs come from checked-in release pins, and their contents are hashed.
    subprocess.run([
        'curl', '-q', '--fail', '--silent', '--show-error', '--location',
        '--proto', '=https', '--proto-redir', '=https', '--tlsv1.2',
        '--connect-timeout', '20', '--max-time', '180', '--max-filesize', str(maximum),
        '--output', str(destination), url,
    ], check=True, timeout=190)
    if destination.stat().st_size > maximum:
        raise ValueError('Packaged tool download exceeded its size limit')


def prepare(tool, destination=None, arch=None, pin=None, fetcher=None):
    pin = pin or release(tool)
    fetcher = fetcher or fetch
    destination = destination or default_destination(tool)
    arch = architecture(tool, arch, pin)
    try:
        validate_bundle(tool, destination, arch, pin)
        (destination / tool).chmod(0o755)
        return
    except (OSError, ValueError):
        pass
    destination.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix=f'.{tool}-package-', dir=destination.parent) as temporary:
        stage = Path(temporary)
        fetcher(pin['assets'][arch]['url'], stage / tool, 64 * 1024 * 1024)
        fetcher(pin['license_url'], stage / 'LICENSE', 1024 * 1024)
        (stage / 'provenance.json').write_text(json.dumps(provenance(tool, arch, pin), indent=2) + '\n')
        validate_bundle(tool, stage, arch, pin)
        (stage / tool).chmod(0o755)
        destination.mkdir(parents=True, exist_ok=True)
        for name in package_files(tool):
            os.replace(stage / name, destination / name)


def main(tool=None):
    parser = argparse.ArgumentParser(description=__doc__)
    if tool is None:
        parser.add_argument('tool', choices=sorted(STORES))
    parser.add_argument('--destination', type=Path)
    parser.add_argument('--arch', help='Target architecture for cross packaging: x86_64 or aarch64')
    args = parser.parse_args()
    tool = tool or args.tool
    prepare(tool, args.destination, args.arch)
    print(f'Packaged {STORES[tool][0]} support ready: {tool} {release(tool)["version"]} ({architecture(tool, args.arch)})')


if __name__ == '__main__':
    main()
