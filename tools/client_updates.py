#!/usr/bin/env python3
"""Publish verified Android receiver APKs into the local host's update directory."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import stat
import subprocess
import tempfile
import time

APK_PACKAGES = {'phone': 'app.mygs.phone', 'tv': 'app.mygs.tv'}
MAX_APK_SIZE = 512 * 1024 * 1024
KEEP_SUPERSEDED = 24 * 60 * 60
# The default abiFilters: an mygsTestAbi build would install on some receivers only.
RECEIVER_ABIS = {'arm64-v8a', 'armeabi-v7a'}


# The TV module builds two flavors (MyGS TV and MyGS Launcher); the receiver update channel carries MyGS TV.
APK_FLAVORS = {'tv': 'tv'}


def built_apks(root, build_type):
    def path(module):
        flavor = APK_FLAVORS.get(module)
        if flavor:
            return f'{module}/build/outputs/apk/{flavor}/{build_type}/{module}-{flavor}-{build_type}.apk'
        return f'{module}/build/outputs/apk/{build_type}/{module}-{build_type}.apk'
    return {module: root / 'apps/android' / path(module) for module in APK_PACKAGES}


def sdk_tools(root):
    properties = root / 'apps/android/local.properties'
    match = re.search(r'^sdk\.dir=(.+)$', properties.read_text(), re.M) if properties.is_file() else None
    candidates = [match.group(1).strip() if match else None, os.getenv('ANDROID_HOME'),
                  os.getenv('ANDROID_SDK_ROOT'), str(Path.home() / '.local/share/android-sdk')]
    for candidate in filter(None, candidates):
        for directory in sorted((Path(candidate) / 'build-tools').glob('*'), reverse=True):
            aapt, signer = directory / 'aapt2', directory / 'apksigner'
            if aapt.is_file() and signer.is_file():
                return str(aapt), str(signer)
    aapt, signer = shutil.which('aapt2'), shutil.which('apksigner')
    if aapt and signer:
        return aapt, signer
    raise ValueError('Android SDK build tools aapt2 and apksigner are required to publish APKs')


def metadata(apk, package, expected_version, tools):
    aapt, apksigner = tools
    badging = subprocess.check_output([aapt, 'dump', 'badging', apk], text=True)
    app = re.search(r"^package: name='([^']+)' versionCode='([0-9]+)' versionName='([^']+)'", badging, re.M)
    if not app or app[1] != package or (expected_version is not None and app[3] != expected_version):
        raise ValueError(f'{apk.name} has the wrong Android package or version')
    native = re.search(r'^native-code: (.+)$', badging, re.M)
    if not RECEIVER_ABIS <= set(re.findall(r"'([^']+)'", native[1] if native else '')):
        raise ValueError(f'{apk.name} lacks the arm64-v8a and armeabi-v7a native code every receiver needs')
    code = int(app[2])
    if not 0 < code <= 2_100_000_000 or len(app[3].encode()) > 80:
        raise ValueError(f'{apk.name} has an unsupported Android version')
    verified = subprocess.check_output([apksigner, 'verify', '--print-certs', apk], text=True)
    digests = re.findall(r'^Signer #[0-9]+ certificate SHA-256 digest: ([0-9a-fA-F]{64})$', verified, re.M)
    if len(digests) != 1:
        raise ValueError(f'{apk.name} must have exactly one signing certificate')
    with apk.open('rb') as stream:
        size = os.fstat(stream.fileno()).st_size
        if not 0 < size <= MAX_APK_SIZE:
            raise ValueError(f'{apk.name} has an unsupported APK size')
        sha256 = hashlib.file_digest(stream, 'sha256').hexdigest()
        os.fsync(stream.fileno())
    return dict(package=package, versionCode=code, versionName=app[3],
                signerSha256=digests[0].lower(), sha256=sha256, size=size)


def publish(root, apks, expected_version=None, dist=None, destination=None):
    data_home = Path(os.getenv('XDG_DATA_HOME', ''))
    if not data_home.is_absolute():
        data_home = Path.home() / '.local/share'
    destination = destination or data_home / 'mygs/client-updates'
    tools = sdk_tools(root)
    destination.mkdir(parents=True, exist_ok=True, mode=0o700)
    directory = destination.lstat()
    if not stat.S_ISDIR(directory.st_mode) or directory.st_uid != os.getuid() or directory.st_mode & 0o022:
        raise ValueError('The Android client updates directory must be owned by this user and protected from writes by others')
    with tempfile.TemporaryDirectory(prefix='.publish-', dir=destination) as staging:
        stage = Path(staging)
        packages = []
        for module, source in apks.items():
            if not 0 < source.stat().st_size <= MAX_APK_SIZE:
                raise ValueError(f'{source.name} has an unsupported APK size')
            apk = stage / source.name
            shutil.copyfile(source, apk)
            apk.chmod(0o600)
            info = metadata(apk, APK_PACKAGES[module], expected_version, tools)
            sidecar = apk.with_suffix('.json')
            with open(sidecar, 'w', opener=private_file) as stream:
                json.dump(info, stream)
                stream.write('\n')
                stream.flush()
                os.fsync(stream.fileno())
            packages.append((module, apk, sidecar, info['sha256']))
        for module, apk, sidecar, digest in packages:
            if dist is not None:
                shutil.copyfile(apk, dist / f'mygs-{module}-{expected_version}.apk')
            apk.replace(destination / f'{digest}.apk')
            sidecar.replace(destination / f'{digest}.json')
        prune(destination)
        fd = os.open(destination, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
        try:
            os.fsync(fd)
        finally:
            os.close(fd)


def prune(destination, now=None):
    """Per package and signer keep the entry the host serves (highest versionCode); remove the
    others once they are a day old, as the host's storage cleanup does."""
    now = time.time() if now is None else now
    entries = []
    for sidecar in destination.glob('*.json'):
        try:
            info = json.loads(sidecar.read_text())
            entries.append(((info['package'], info['signerSha256']), (int(info['versionCode']), info['sha256']), sidecar))
        except (OSError, ValueError, KeyError, TypeError):
            continue
    for group, rank, sidecar in entries:
        apk = sidecar.with_suffix('.apk')
        served = max(other for key, other, _ in entries if key == group)
        try:
            if rank == served or sidecar.stem != rank[1] or now - apk.lstat().st_mtime < KEEP_SUPERSEDED:
                continue
            # The description goes first, so an entry is never offered without its APK.
            sidecar.unlink()
            apk.unlink()
        except OSError:
            continue


def private_file(path, flags):
    return os.open(path, flags, 0o600)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--build-type', choices=('release', 'debug'), default='release')
    parser.add_argument('--if-present', action='store_true')
    args = parser.parse_args()
    root = Path(__file__).resolve().parents[1]
    apks = built_apks(root, args.build_type)
    if args.if_present:
        apks = {module: path for module, path in apks.items() if path.is_file()}
        if not apks:
            return
    try:
        publish(root, apks)
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        parser.exit(1, f'Cannot publish Android updates: {error}\n')


if __name__ == '__main__':
    main()
