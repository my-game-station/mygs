#!/usr/bin/env python3
"""Provision Valve's latest core into a new MyGS-owned root and isolated HOME.

Valve binaries remain proprietary. This MIT provisioner neither launches Valve's
desktop client nor reads an installed Steam tree or account state. The build is
whatever Valve's live manifest names: each archive must match the
SHA-256 that manifest gives, and the MyGS core's interface probe must pass before a
build is used. --check is offline and does not change files. --update stages the
latest build beside the current one, --switch makes a staged build current and
keeps the previous one, --rollback restores it.
"""
import argparse
from contextlib import contextmanager
import fcntl
import hashlib
import json
import os
from pathlib import Path, PurePosixPath
import posixpath
import pwd
import re
import signal
import shutil
import stat
import subprocess
import tarfile
import tempfile
import time
import urllib.parse
import urllib.request
import zipfile

SCRIPT = Path(__file__).resolve()
PIN_PATH = SCRIPT.with_name('valve-runtime.json')
if not PIN_PATH.is_file():
    PIN_PATH = SCRIPT.parents[3] / 'stores/steam/runtime/valve-runtime.json'
CDN = 'https://client-update.akamai.steamstatic.com/'
ROOT_MARKER = '.mygs-steam-runtime.json'
# Exit statuses the host acts on: the core is fine but its native tools are from
# another MyGS build (repair with --native-only), or the core or setup holds the lock.
EXIT_NATIVE_STALE = 3
EXIT_BUSY = 4
HOME_MARKER = '.mygs-steam-home.json'
REFUSED = '.mygs-steam-refused.json'
MAX_MANIFEST_BYTES = 1024 * 1024
MAX_ARCHIVE_BYTES = 256 * 1024 * 1024
MAX_UNPACKED_BYTES = 512 * 1024 * 1024
MAX_MEMBERS = 20000
LINKS = {'root': '.', 'steam': '.', 'sdk32': 'linux32', 'sdk64': 'native/sdk64'}
# Native tools every bundle carries; glyphs/ files are optional and listed by the bundle.
NATIVE = ('steamserviced', 'libmygs-steam-bootstrap64.so', 'libmygs-steam-bootstrap32.so', 'sdk64/steamclient.so')
CONTROLLED = False
PUBLISHING = False


class SetupStopped(Exception):
    """A cooperative stop before publication; verified partials are retained."""


def progress(phase, **fields):
    if CONTROLLED:
        print(json.dumps({'phase': phase, **fields}), flush=True)


def begin_publication():
    global PUBLISHING
    if PUBLISHING:
        return
    if CONTROLLED:
        progress('publication_ready')
        if input() != 'commit':
            raise SetupStopped()
    PUBLISHING = True
    progress('publishing')


def stop_requested(_signum, _frame):
    # Once publication begins, finish its paired renames before acknowledging a
    # pause/cancel. The supervisor retains the scheduler slot until process exit.
    if not PUBLISHING:
        raise SetupStopped()


def digest(path):
    result = hashlib.sha256()
    with path.open('rb') as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b''):
            result.update(block)
    return result.hexdigest()


def load_layout():
    layout = json.loads(PIN_PATH.read_text())
    if (layout.get('schema_version') != 2 or layout.get('manifest') != 'steam_client_ubuntu12'
            or not layout.get('packages') or any(not spec.get('members') for spec in layout['packages'])):
        raise ValueError('Invalid Valve runtime layout')
    return layout


def parse_vdf(text):
    """Valve's text KeyValues: quoted keys and values, nested braces, // comments."""
    tokens = re.findall(r'"((?:[^"\\]|\\.)*)"|([{}])', re.sub(r'//[^\n]*', '', text))
    position = 0
    def block():
        nonlocal position
        result = {}
        while position < len(tokens):
            key, brace = tokens[position]
            position += 1
            if brace == '}':
                return result
            if brace or position >= len(tokens):
                raise ValueError('Invalid Valve manifest')
            value, opening = tokens[position]
            position += 1
            result[key] = block() if opening == '{' else value
            if opening == '}':
                raise ValueError('Invalid Valve manifest')
        return result
    return block()


def release(layout, manifest):
    """Join the layout with Valve's manifest: one build number and each archive's name, size and SHA-256."""
    top = parse_vdf(manifest)
    # Valve appends its signature blocks (kvsign2, kvsignatures) after the client entry.
    if (not isinstance(top.get('ubuntu12'), dict)
            or set(top) - {'ubuntu12', 'kvsign2', 'kvsignatures'}):
        raise ValueError('Valve manifest is not the Linux client manifest')
    entries = top['ubuntu12']
    version = entries.get('version')
    if not isinstance(version, str) or not re.fullmatch(r'[1-9][0-9]{0,18}', version):
        raise ValueError('Valve manifest has no build number')
    packages = []
    for spec in layout['packages']:
        entry = entries.get(spec['name'])
        if entry is None and spec.get('optional'):
            continue
        if (not isinstance(entry, dict) or not re.fullmatch(r'[a-z0-9_]+\.zip\.[a-f0-9]{40}', entry.get('file', ''))
                or not re.fullmatch(r'[0-9]{1,10}', entry.get('size', '')) or not re.fullmatch(r'[a-f0-9]{64}', entry.get('sha2', ''))):
            raise ValueError('Valve manifest lacks package ' + spec['name'])
        packages.append(spec | {'file': entry['file'], 'size': int(entry['size']), 'sha256': entry['sha2']})
    result = {'manifest_version': int(version), 'manifest': manifest, 'packages': packages}
    if layout.get('scout_tar'):
        result['scout_tar'] = layout['scout_tar']
    return result


MANIFEST_FILE = None


def latest_manifest():
    if MANIFEST_FILE is not None:
        if MANIFEST_FILE.is_symlink() or MANIFEST_FILE.stat().st_size > MAX_MANIFEST_BYTES:
            raise ValueError('Invalid saved Valve manifest')
        return MANIFEST_FILE.read_text()
    with open_url(CDN + 'steam_client_ubuntu12') as response:
        data = response.read(MAX_MANIFEST_BYTES + 1)
    if len(data) > MAX_MANIFEST_BYTES:
        raise ValueError('Valve manifest exceeds its size limit')
    return data.decode('utf-8')


def safe_member(name):
    """Archive paths always use POSIX separators, including on Linux."""
    path = PurePosixPath(name)
    if (not name or '\\' in name or '\x00' in name or path.is_absolute()
            or '..' in path.parts or not path.parts or ':' in path.parts[0]):
        raise ValueError('Unsafe archive path: ' + repr(name))
    return path


def check_size(size, limit=MAX_ARCHIVE_BYTES):
    if not isinstance(size, int) or isinstance(size, bool) or not 0 < size <= limit:
        raise ValueError('Archive size exceeds its limit')


class HTTPSOnlyRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, request, response, code, message, headers, newurl):
        # Same-host redirects only: no HTTP downgrade or arbitrary file retrieval.
        url = urllib.parse.urlsplit(newurl)
        if (url.scheme != 'https' or url.hostname != urllib.parse.urlsplit(CDN).hostname
                or url.port not in (None, 443) or url.username or url.password):
            raise ValueError('Valve download redirected outside the pinned HTTPS CDN')
        return super().redirect_request(request, response, code, message, headers, newurl)


def open_url(url, headers=None):
    request = urllib.request.Request(url, headers=headers or {})
    return urllib.request.build_opener(HTTPSOnlyRedirect()).open(request, timeout=60)


def verify_archive(path, spec):
    check_size(spec['size'])
    if path.stat().st_size != spec['size']:
        raise ValueError('Valve archive size mismatch: ' + spec['file'])
    if digest(path) != spec['sha256']:
        raise ValueError('Valve archive checksum mismatch: ' + spec['file'])


def download(spec, destination, *, resume=False, report=None):
    filename = spec['file']
    if not re.fullmatch(r'[a-z0-9_]+\.zip\.[a-f0-9]{40}', filename):
        raise ValueError('Invalid Valve archive name')
    check_size(spec['size'])
    if not re.fullmatch(r'[a-f0-9]{64}', spec['sha256']):
        raise ValueError('Invalid Valve archive checksum')
    temporary = destination.with_name(destination.name + '.part')
    try:
        offset = 0
        if resume and temporary.exists():
            metadata = temporary.lstat()
            if not stat.S_ISREG(metadata.st_mode) or metadata.st_uid != os.getuid() or metadata.st_mode & 0o077:
                raise ValueError('Download partial must be a private regular file')
            offset = metadata.st_size
            if offset == spec['size']:
                verify_archive(temporary, spec)
                os.replace(temporary, destination)
                if report:
                    report(offset)
                return
            if offset > spec['size']:
                raise ValueError('Download partial exceeds its pinned size')
        headers = {'Range': f'bytes={offset}-'} if offset else {}
        response = open_url(CDN + filename, headers) if headers else open_url(CDN + filename)
        with response:
            status = getattr(response, 'status', 200)
            if offset and status == 206:
                expected_range = f'bytes {offset}-{spec["size"] - 1}/{spec["size"]}'
                if response.headers.get('Content-Range') != expected_range:
                    raise ValueError('Valve download range differs from its pinned archive')
            elif status == 200:
                # Some CDN nodes ignore Range. A full response starts again;
                # appending it would corrupt the retained archive.
                offset = 0
            else:
                raise ValueError('Unexpected Valve download response')
            length = response.headers.get('Content-Length')
            if length is not None and int(length) != spec['size'] - offset:
                raise ValueError('Valve download size header mismatch')
            flags = os.O_WRONLY | os.O_CREAT | os.O_NOFOLLOW | (os.O_APPEND if offset else os.O_TRUNC)
            if not resume:
                flags |= os.O_EXCL
            with os.fdopen(os.open(temporary, flags, 0o600), 'wb') as output:
                os.chmod(temporary, 0o600)
                received = offset
                if report:
                    report(received)
                while block := response.read(min(1024 * 1024, spec['size'] - received + 1)):
                    received += len(block)
                    if received > spec['size']:
                        raise ValueError('Valve download exceeds pinned size')
                    output.write(block)
                    if report:
                        report(received)
                output.flush()
                os.fsync(output.fileno())
            if received < spec['size']:
                # HTTPResponse.read(size) may return clean EOF for a truncated
                # response. Keep that private prefix for the next Range request.
                raise OSError('Valve download ended before its pinned size')
        verify_archive(temporary, spec)
        os.replace(temporary, destination)
    except ValueError:
        temporary.unlink(missing_ok=True)
        raise
    finally:
        if not resume:
            temporary.unlink(missing_ok=True)


def cached_archives(build, cache):
    cache = destination_path(cache)
    private_directory(cache)
    metadata = cache.stat()
    if metadata.st_uid != os.getuid() or metadata.st_mode & 0o077:
        raise ValueError('Download cache must be private and owned by this user')
    total = sum(spec['size'] for spec in build['packages'])
    complete = 0
    last_report = 0.0
    for spec in build['packages']:
        if not re.fullmatch(r'[a-f0-9]{64}', spec['sha256']):
            raise ValueError('Invalid cache archive identity')
        archive = cache / (spec['sha256'] + '.zip')
        if archive.is_symlink():
            raise ValueError('Download cache archive must not be a link')
        if archive.exists():
            metadata = archive.stat()
            if not stat.S_ISREG(metadata.st_mode) or metadata.st_uid != os.getuid() or metadata.st_mode & 0o077:
                raise ValueError('Download cache archive must be a private regular file')
            try:
                verify_archive(archive, spec)
            except ValueError:
                archive.unlink()
        def report(received):
            nonlocal last_report
            now = time.monotonic()
            if now - last_report >= 0.2 or received == spec['size']:
                progress('downloading', downloaded=complete + received, total=total)
                last_report = now
        if not archive.exists():
            download(spec, archive, resume=True, report=report)
        complete += spec['size']
        progress('downloading', downloaded=complete, total=total)
    return cache


def private_directory(path):
    missing = []
    current = path
    while not current.exists():
        missing.append(current)
        current = current.parent
    for directory in reversed(missing):
        directory.mkdir(mode=0o700)


def copy_member(source, destination, size, executable=False):
    private_directory(destination.parent)
    with destination.open('xb') as output:
        os.chmod(destination, 0o700 if executable else 0o600)
        remaining = size
        while block := source.read(min(1024 * 1024, remaining + 1)):
            remaining -= len(block)
            if remaining < 0:
                raise ValueError('Archive member size mismatch')
            output.write(block)
        if remaining:
            raise ValueError('Archive member was truncated')


def extract_zip(archive, destination, selected, executables=(), aliases=()):
    """Extract the allowlist, never archive-provided links or desktop GUI files.

    Known legacycompat aliases are compared to pinned literal link contents and
    materialized as copies of verified regular files. No ZIP link is followed.
    Unselected entries are never opened or interpreted as filesystem paths.
    """
    selected = set(selected)
    executables = set(executables)
    if not executables <= selected:
        raise ValueError('Executable allowlist must be part of the selected ZIP members')
    for name in selected:
        safe_member(name)
    with zipfile.ZipFile(archive) as source:
        entries = source.infolist()
        if len(entries) > MAX_MEMBERS or sum(entry.file_size for entry in entries) > MAX_UNPACKED_BYTES:
            raise ValueError('ZIP member count or unpacked size exceeds its limit')
        found = set()
        for entry in entries:
            if entry.filename not in selected:
                continue
            path = safe_member(entry.filename)
            mode = entry.external_attr >> 16
            if entry.filename in found:
                raise ValueError('ZIP contains duplicate selected paths')
            if entry.is_dir() or (stat.S_IFMT(mode) not in (0, stat.S_IFREG)) or entry.flag_bits & 1:
                raise ValueError('ZIP selected member is a link, directory, special or encrypted file')
            found.add(entry.filename)
            with source.open(entry) as stream:
                copy_member(stream, destination / str(path), entry.file_size,
                            entry.filename in executables)
        if found != selected:
            raise ValueError('ZIP is missing a pinned runtime member')
        destinations = set(selected)
        for alias in aliases:
            path = str(safe_member(alias['destination']))
            original = str(safe_member(alias['source']))
            expected = alias['link_target'].encode('utf-8')
            if (path in destinations or original not in selected or len(expected) > 512
                    or alias['member'].replace('\\', '/') != path):
                raise ValueError('Invalid pinned legacycompat alias')
            destinations.add(path)
            matching = [entry for entry in entries if entry.filename == alias['member']]
            if (len(matching) != 1 or not stat.S_ISLNK(matching[0].external_attr >> 16)
                    or matching[0].file_size != len(expected) or matching[0].flag_bits & 1):
                raise ValueError('ZIP is missing its pinned legacycompat link')
            with source.open(matching[0]) as link:
                if link.read(513) != expected:
                    raise ValueError('ZIP legacycompat link differs from its layout')
            regular = destination / original
            size = regular.stat().st_size
            # The source came from an archive Valve's manifest checksummed; a fixture may pin it too.
            if 'sha256' in alias and (size != alias['size'] or digest(regular) != alias['sha256']):
                raise ValueError('ZIP legacycompat source size or checksum mismatch')
            check_size(size)
            with regular.open('rb') as stream:
                copy_member(stream, destination / path, size)


def extract_runtime_tar(archive, destination):
    """Scout contains library links. Validate all entries before creating any.

    Relative links must stay in steam-runtime, and no member may have an archive
    link as its parent. Regular files are written first, links last. No tarfile
    extraction APIs, devices, hard links, ownership or set-id bits are used.
    """
    with tarfile.open(archive, 'r:xz') as source:
        entries = []
        names, links, directories = set(), {}, set()
        unpacked = 0
        for entry in source:
            path = safe_member(entry.name)
            name = str(path)
            if path.parts[0] != 'steam-runtime' or name in names:
                raise ValueError('Invalid or duplicate Scout runtime member')
            names.add(name)
            entries.append(entry)
            if len(entries) > MAX_MEMBERS:
                raise ValueError('Scout member count exceeds its limit')
            if entry.isfile():
                unpacked += entry.size
                if entry.size < 0 or unpacked > MAX_UNPACKED_BYTES:
                    raise ValueError('Scout unpacked size exceeds its limit')
            elif entry.isdir():
                directories.add(name)
            elif entry.issym():
                if (not entry.linkname or '\\' in entry.linkname or '\x00' in entry.linkname
                        or posixpath.isabs(entry.linkname)):
                    raise ValueError('Unsafe Scout runtime symlink')
                target = posixpath.normpath(posixpath.join(posixpath.dirname(name), entry.linkname))
                if not target.startswith('steam-runtime/'):
                    raise ValueError('Scout runtime symlink escapes its tree')
                links[name] = target
            else:
                raise ValueError('Scout runtime contains a hard link or special file')
        non_directories = names - directories
        for name in names:
            if any(str(parent) in non_directories for parent in PurePosixPath(name).parents):
                raise ValueError('Scout member has a file or symlink parent')
        for name, target in links.items():
            seen = {name}
            # Resolve link components without ever consulting the filesystem.
            for _ in range(len(links) + 1):
                parts = PurePosixPath(target).parts
                alias = next(('/'.join(parts[:index]) for index in range(1, len(parts) + 1)
                              if '/'.join(parts[:index]) in links), None)
                if alias is None:
                    break
                if alias in seen:
                    raise ValueError('Scout runtime has a symlink cycle')
                seen.add(alias)
                suffix = target[len(alias):].lstrip('/')
                target = posixpath.normpath(posixpath.join(links[alias], suffix))
                if not target.startswith('steam-runtime/'):
                    raise ValueError('Scout runtime symlink escapes through another link')
            else:
                raise ValueError('Scout runtime symlink chain is too long')
        for entry in entries:
            path = destination / str(PurePosixPath(entry.name))
            if entry.isdir():
                private_directory(path)
            elif entry.isfile():
                with source.extractfile(entry) as stream:
                    copy_member(stream, path, entry.size, bool(entry.mode & 0o111))
        for entry in entries:
            if entry.issym():
                path = destination / str(PurePosixPath(entry.name))
                private_directory(path.parent)
                path.symlink_to(entry.linkname)


def destination_path(path):
    path = Path(os.path.abspath(path))
    for ancestor in (path, *path.parents):
        if ancestor.is_symlink():
            raise ValueError('Managed destination has a symlink ancestor: ' + str(ancestor))
    return path


def validate_destinations(root, home):
    root, home = destination_path(root), destination_path(home)
    owner_home = Path(pwd.getpwuid(os.getuid()).pw_dir)
    for path in (root, home):
        if path == owner_home or path in owner_home.parents:
            raise ValueError('Refusing the account HOME or its ancestors as a managed destination')
        for protected in (owner_home / '.steam', owner_home / '.local/share/Steam'):
            if path == protected or protected in path.parents or path in protected.parents:
                raise ValueError('Refusing to modify an installed Steam tree')
    if root == home or root in home.parents or home in root.parents:
        raise ValueError('Managed root and HOME must be separate non-overlapping directories')
    return root, home


def load_marker(path):
    if path.is_symlink() or not path.is_file() or path.stat().st_size > 8 * 1024 * 1024:
        raise ValueError('Missing or invalid MyGS managed runtime marker')
    return json.loads(path.read_text())


def expected_members(layout, optional=True):
    """Files a layout or build installs. Without `optional`, only those every install must have:
    an install from before an optional package was added stays valid, and `update` restages it."""
    members = {'package/steam_client_ubuntu12.manifest', 'VALVE_RUNTIME_NOTICES.txt'}
    for spec in layout['packages']:
        if spec.get('optional') and not optional:
            continue
        members.update(spec['members'])
        members.update(alias['destination'] for alias in spec.get('aliases', ()))
    if layout.get('scout_tar'):
        members.discard(layout['scout_tar']['path'])
        members.add('ubuntu12_32/steam-runtime/run.sh')
    return members


def validate_root(root, layout):
    """A runtime root on its own: its marker, every file's checksum, links and executables."""
    marker = load_marker(root / ROOT_MARKER)
    version = marker.get('manifest_version')
    if not isinstance(version, int) or isinstance(version, bool) or version <= 0:
        raise ValueError('Managed runtime has no Valve build number')
    if root.is_symlink() or not root.is_dir() or root.stat().st_mode & 0o077:
        raise ValueError('Managed runtime directories must be private')
    files = marker.get('files')
    if not isinstance(files, dict) or not files:
        raise ValueError('Managed runtime has no file inventory')
    if not expected_members(layout, optional=False) <= files.keys():
        raise ValueError('Managed runtime inventory lacks a required Valve file')
    for name, expected in files.items():
        path = root / str(safe_member(name))
        # A changed directory symlink must not redirect a checksum read elsewhere.
        if any(parent.is_symlink() for parent in path.parents if parent != root and root in parent.parents):
            raise ValueError('Managed runtime file has a symlink parent')
        if path.is_symlink() or not path.is_file() or digest(path) != expected:
            raise ValueError('Managed runtime file checksum mismatch: ' + name)
    for name, expected in marker.get('symlinks', {}).items():
        path = root / str(safe_member(name))
        if not path.is_symlink() or os.readlink(path) != expected:
            raise ValueError('Managed runtime symlink mismatch: ' + name)
    executables = [name for spec in layout['packages'] for name in spec.get('executables', ())]
    if layout.get('scout_tar'):
        executables.append('ubuntu12_32/steam-runtime/run.sh')
    for name in executables:
        if not (root / name).stat().st_mode & stat.S_IXUSR:
            raise ValueError('Managed runtime tool is not executable: ' + name)
    return marker


def validate_bundle(root, home, layout):
    root, home = validate_destinations(root, home)
    marker = validate_root(root, layout)
    # Homes from the pinned era also name the pin; only the root binding matters now.
    if load_marker(home / HOME_MARKER).get('root') != str(root):
        raise ValueError('Managed HOME does not belong to this runtime')
    for directory in (home, home / '.steam'):
        if directory.is_symlink() or not directory.is_dir() or directory.stat().st_mode & 0o077:
            raise ValueError('Managed runtime directories must be private')
    for name, target in home_links(root).items():
        link = home / '.steam' / name
        if not link.is_symlink() or os.readlink(link) != str(target):
            raise ValueError('Managed Steam home symlink mismatch: ' + name)
    return marker


def home_links(root):
    """sdk64 names the shim only once its stand-in is installed, so a link moved before the
    native refresh never points games at a missing file."""
    links = {name: root / suffix for name, suffix in LINKS.items()}
    if not (root / 'native/sdk64/steamclient.so').exists():
        links['sdk64'] = root / 'linux64'
    return links


def stale_sdk_link(root, home):
    """An sdk64 link at the other known target: Valve's library or the shim."""
    link = home / '.steam/sdk64'
    known = {str(root / 'linux64'), str(root / LINKS['sdk64'])}
    return link.is_symlink() and os.readlink(link) in known and os.readlink(link) != str(home_links(root)['sdk64'])


def migrate_sdk_link(root, home):
    """Point sdk64 at its current target; any other target is left for validation to refuse."""
    if stale_sdk_link(root, home):
        link = home / '.steam/sdk64'
        temporary = link.with_name('sdk64.new')
        temporary.unlink(missing_ok=True)
        temporary.symlink_to(home_links(root)['sdk64'])
        os.replace(temporary, link)


def account_home_skeleton(home):
    """An earlier account preflight can create homes before the core is installed."""
    def private_dir(path):
        metadata = path.lstat()
        return stat.S_ISDIR(metadata.st_mode) and metadata.st_uid == os.getuid() and not metadata.st_mode & 0o077
    if not home.exists() or not private_dir(home) or {path.name for path in home.iterdir()} != {'accounts'}:
        return False
    accounts = home / 'accounts'
    if not private_dir(accounts):
        return False
    for account in accounts.iterdir():
        if not re.fullmatch(r'[0-9]{17}', account.name) or not private_dir(account):
            return False
        marker = account / '.mygs-steam-account.json'
        metadata = marker.lstat()
        if (not stat.S_ISREG(metadata.st_mode) or metadata.st_uid != os.getuid()
                or metadata.st_mode & 0o077 or metadata.st_size > 1024
                or json.loads(marker.read_text()) != {'version': 1, 'steamId': account.name}):
            return False
    return True


def publish_home_skeleton(stage, home):
    """Add only setup-owned metadata; never rename or overwrite account homes."""
    if not account_home_skeleton(home):
        raise ValueError('Managed account home changed during setup')
    steam, marker = home / '.steam', home / HOME_MARKER
    steam.mkdir(mode=0o700)  # Exclusive creation, including against a racing symlink.
    try:
        for link in (stage / '.steam').iterdir():
            (steam / link.name).symlink_to(os.readlink(link))
        os.link(stage / HOME_MARKER, marker, follow_symlinks=False)
    except BaseException:
        shutil.rmtree(steam)
        raise


def build_root(staged_root, work, build, cache=None):
    """Extract one Valve build into a new private directory and write its marker."""
    private_directory(staged_root)
    for index, spec in enumerate(build['packages']):
        archive = cache / (spec['sha256'] + '.zip') if cache is not None else work / f'package-{index}.zip'
        if cache is None:
            download(spec, archive)
        verify_archive(archive, spec)
        extract_zip(archive, staged_root, spec['members'], spec.get('executables', ()), spec.get('aliases', ()))
    runtime = build.get('scout_tar')
    if runtime:
        # Inside an archive Valve's manifest checksummed; older pins also name its own checksum.
        archive = staged_root / runtime['path']
        if 'sha256' in runtime:
            verify_archive(archive, runtime | {'file': runtime['path']})
        extract_runtime_tar(archive, staged_root / 'ubuntu12_32')
        archive.unlink()
    private_directory(staged_root / 'package')
    (staged_root / 'package/steam_client_ubuntu12.manifest').write_text(build['manifest'])
    (staged_root / 'VALVE_RUNTIME_NOTICES.txt').write_text(
        'Valve Steam client core binaries are proprietary and are not covered by the MyGS MIT license.\n'
        'Downloaded directly from Valve. Use is subject to the Steam Subscriber Agreement:\n'
        'https://store.steampowered.com/subscriber_agreement/\n'
        'Scout dependencies retain their individual licenses; see steam-runtime/COPYING and\n'
        'steam-runtime/usr/share/doc/. MyGS does not relicense these files.\n'
        'Manifest source: ' + CDN + 'steam_client_ubuntu12 (build ' + str(build['manifest_version']) + ')\n')
    if (staged_root / 'ubuntu12_64/libsteamwebrtc.so').exists():
        (staged_root / 'libsteamwebrtc.so').symlink_to('ubuntu12_64/libsteamwebrtc.so')
    inventory, symlinks = {}, {}
    for path in staged_root.rglob('*'):
        name = str(path.relative_to(staged_root))
        if path.is_symlink():
            symlinks[name] = os.readlink(path)
        elif path.is_file():
            path.chmod(0o700 if path.stat().st_mode & 0o111 else 0o600)
            inventory[name] = digest(path)
    write_marker(staged_root, {'manifest_version': build['manifest_version'], 'files': inventory, 'symlinks': symlinks})


def write_marker(root, marker):
    temporary = root / (ROOT_MARKER + '.new')
    temporary.write_text(json.dumps(marker, indent=2) + '\n')
    temporary.chmod(0o600)
    os.replace(temporary, root / ROOT_MARKER)


def prepare(root, home, build, cache=None):
    root, home = validate_destinations(root, home)
    if (root / ROOT_MARKER).exists():
        migrate_sdk_link(root, home)
        validate_bundle(root, home, build)
        return
    skeleton = account_home_skeleton(home)
    for directory in (root, home):
        if directory == home and skeleton:
            continue
        if directory.exists() and (not directory.is_dir() or any(directory.iterdir())):
            raise ValueError('Refusing to replace existing files in managed destination: ' + str(directory))
    if cache is not None:
        cache = cached_archives(build, cache)
    progress('extracting')
    root.parent.mkdir(parents=True, exist_ok=True)
    home.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=root.parent, prefix='.mygs-steam-stage-') as work:
        work = Path(work)
        staged_root, staged_home = work / 'root', work / 'home'
        private_directory(staged_home / '.steam')
        build_root(staged_root, work, build, cache)
        (staged_home / HOME_MARKER).write_text(json.dumps({'root': str(root)}) + '\n')
        (staged_home / HOME_MARKER).chmod(0o600)
        for name, target in home_links(staged_root).items():
            (staged_home / '.steam' / name).symlink_to(root / target.relative_to(staged_root))
        # HOME can be on a different filesystem. Its final stage lives beside it.
        with tempfile.TemporaryDirectory(dir=home.parent, prefix='.mygs-steam-home-stage-') as home_work:
            home_stage = Path(home_work) / 'home'
            shutil.copytree(staged_home, home_stage, symlinks=True)
            begin_publication()
            os.replace(staged_root, root)
            try:
                if skeleton:
                    publish_home_skeleton(home_stage, home)
                else:
                    os.replace(home_stage, home)
            except BaseException:
                # This root was created by this invocation, never an installed tree.
                shutil.rmtree(root)
                raise
    validate_bundle(root, home, build)


def sibling(root, suffix):
    return root.with_name(root.name + suffix)


def refused_versions(root):
    path = sibling(root, REFUSED)
    try:
        value = load_marker(path)
    except (OSError, ValueError):
        return set()
    return {version for version in value.get('versions', []) if isinstance(version, int)}


def refuse_version(root, version):
    """Remember a build that failed its probe or its first start, so it is not fetched again."""
    versions = sorted(refused_versions(root) | {version})[-32:]
    temporary = sibling(root, REFUSED + '.new')
    temporary.write_text(json.dumps({'version': 1, 'versions': versions}) + '\n')
    temporary.chmod(0o600)
    os.replace(temporary, sibling(root, REFUSED))


def probe(core, library):
    """Run the MyGS core's interface probe on a library without loading it."""
    try:
        result = subprocess.run([str(core), '--probe-library', str(library)], stdin=subprocess.DEVNULL,
                                capture_output=True, text=True, timeout=120)
        reply = json.loads(result.stdout.splitlines()[0])
    except (OSError, subprocess.TimeoutExpired, ValueError, IndexError):
        raise ValueError('Steam core interface probe could not run')
    if result.returncode != 0 or not reply.get('ok') or not reply.get('result', {}).get('passed'):
        found = reply.get('result') or {}
        raise ProbeRefused('{}.{} {}'.format(found.get('interface'), found.get('method'), found.get('found')))
    return reply['result']


class ProbeRefused(ValueError):
    """The probe found a slot MyGS or OpenSteamworks calls moved or missing."""


def recover(root):
    """Finish a switch or rollback that stopped between its two renames."""
    previous = sibling(root, '.previous')
    if not root.exists() and previous.is_dir() and not previous.is_symlink():
        os.replace(previous, root)


def update(root, home, layout, core, cache):
    """Stage Valve's latest build beside the current runtime. Returns what happened, as one word."""
    current = validate_bundle(root, home, layout)
    build = release(layout, latest_manifest())
    version = build['manifest_version']
    # The same build installed with an older layout lacks files: restage it.
    if version == current['manifest_version'] and expected_members(build) <= current['files'].keys():
        return 'current'
    if version in refused_versions(root):
        return 'refused'
    staged = sibling(root, '.next')
    try:
        # Staged earlier and not switched yet because a game was running: keep it.
        if validate_root(staged, layout)['manifest_version'] == version:
            return 'staged'
    except (OSError, ValueError):
        pass
    if staged.exists():
        shutil.rmtree(staged)
    cache = cached_archives(build, cache)
    progress('extracting')
    try:
        with tempfile.TemporaryDirectory(dir=root.parent, prefix='.mygs-steam-stage-') as work:
            work = Path(work)
            build_root(work / 'root', work, build, cache)
            result = probe(core, work / 'root/linux64/steamclient.so')
            # MyGS's own helpers stay as they are; a new MyGS build brings its own through setup.
            shutil.copytree(root / 'native', work / 'root/native', symlinks=True)
            shutil.copy2(root / '.mygs-steam-native.json', work / 'root/.mygs-steam-native.json')
            marker = load_marker(work / 'root' / ROOT_MARKER)
            write_marker(work / 'root', marker | {'steam_client_versions': result.get('steam_client_versions', [])})
            validate_root(work / 'root', layout)
            os.replace(work / 'root', staged)
    except ProbeRefused as refusal:
        refuse_version(root, version)
        progress('refused', manifest_version=version, reason=str(refusal))
        return 'refused'
    # Archives of other builds are never needed again: the previous build is kept unpacked.
    keep = {spec['sha256'] + '.zip' for spec in build['packages']}
    # This build's are complete, so a partial is a stopped download of another one.
    for archive in [*cache.glob('*.zip'), *cache.glob('*.zip.part')]:
        if archive.name not in keep and not archive.is_symlink():
            archive.unlink()
    return 'staged'


def record_versions(root, core):
    """Note which SteamClient interfaces a freshly installed build exports (game routing reads it)."""
    marker = load_marker(root / ROOT_MARKER)
    if 'steam_client_versions' in marker or not core.is_file():
        return
    try:
        result = probe(core, root / 'linux64/steamclient.so')
    except ValueError:
        return  # The core refuses this build itself, with the interface and method in its log.
    write_marker(root, marker | {'steam_client_versions': result.get('steam_client_versions', [])})


def switch(root, home, layout):
    """Make the staged build current; the current one becomes the previous build."""
    staged, previous = sibling(root, '.next'), sibling(root, '.previous')
    validate_bundle(root, home, layout)
    validate_root(staged, layout)
    if previous.exists():
        shutil.rmtree(previous)
    os.replace(root, previous)
    os.replace(staged, root)
    migrate_sdk_link(root, home)
    validate_bundle(root, home, layout)


def rollback(root, home, layout):
    """The current build failed to start: refuse it and restore the previous one."""
    previous, failed = sibling(root, '.previous'), sibling(root, '.failed')
    validate_root(previous, layout)
    version = load_marker(root / ROOT_MARKER).get('manifest_version')
    if isinstance(version, int):
        refuse_version(root, version)
    if failed.exists():
        shutil.rmtree(failed)
    os.replace(root, failed)
    os.replace(previous, root)
    shutil.rmtree(failed)
    migrate_sdk_link(root, home)  # A previous build from before the shim has no stand-in.
    validate_bundle(root, home, layout)


def native_inventory(bundle):
    """Use only checksummed, regular build artifacts from the adjacent package."""
    checksums_path = bundle / 'SHA256SUMS.json'
    if checksums_path.is_symlink() or checksums_path.stat().st_size > 1024 * 1024:
        raise ValueError('Invalid packaged native helper inventory')
    checksums = json.loads(checksums_path.read_text())
    if not isinstance(checksums, dict) or not checksums:
        raise ValueError('Invalid packaged runtime inventory')
    for name, checksum in checksums.items():
        path = bundle / str(safe_member(name))
        if (path.is_symlink() or not path.is_file()
                or any(parent.is_symlink() for parent in path.parents if parent != bundle and bundle in parent.parents)
                or digest(path) != checksum):
            raise ValueError('Packaged runtime checksum mismatch')
    expected = {}
    glyphs = [name[len('native/'):] for name in checksums if name.startswith('native/glyphs/')]
    for name in (*NATIVE, *glyphs):
        path = bundle / 'native' / name
        if (bundle.is_symlink() or any(parent.is_symlink() for parent in path.parents if bundle in parent.parents)
                or path.is_symlink() or not path.is_file()
                or (name in NATIVE and not os.access(path, os.X_OK))
                or digest(path) != checksums.get('native/' + name)):
            raise ValueError('Packaged native helper checksum mismatch')
        expected[name] = checksums['native/' + name]
    for name in ('package_steam_runtime.py', 'valve-runtime.json'):
        path = bundle / name
        if path.is_symlink() or digest(path) != checksums.get(name):
            raise ValueError('Packaged runtime setup checksum mismatch')
    return expected


def validate_native(root, expected):
    native = root / 'native'
    marker = load_marker(root / '.mygs-steam-native.json')
    if marker != expected or native.is_symlink() or not native.is_dir():
        raise ValueError('Managed native helper does not match this MyGS build')
    files = set()
    for path in native.rglob('*'):
        if path.is_symlink() or not (path.is_file() or path.is_dir()):
            raise ValueError('Managed native helper inventory differs from this MyGS build')
        if path.is_file():
            files.add(str(path.relative_to(native)))
    if files != expected.keys():
        raise ValueError('Managed native helper inventory differs from this MyGS build')
    for name, checksum in expected.items():
        path = native / name
        if (digest(path) != checksum
                or (not name.startswith('glyphs/') and not os.access(path, os.X_OK))):
            raise ValueError('Managed native helper checksum mismatch')


def prepare_native(root, bundle, expected):
    try:
        validate_native(root, expected)
        return
    except (OSError, ValueError):
        pass
    native = root / 'native'
    if native.exists() or native.is_symlink():
        # A runtime update must never adopt an unmarked directory or silently
        # replace altered executables. Keep the previous package for recovery.
        previous = load_marker(root / '.mygs-steam-native.json')
        validate_native(root, previous)
    with tempfile.TemporaryDirectory(dir=root, prefix='.native-stage-') as temporary:
        staged = Path(temporary) / 'native'
        staged.mkdir(mode=0o700)
        for name in expected:
            for directory in reversed(Path(name).parents[:-1]):
                (staged / directory).mkdir(mode=0o700, exist_ok=True)
            shutil.copy2(bundle / 'native' / name, staged / name)
            (staged / name).chmod(0o600 if name.startswith('glyphs/') else 0o700)
            if digest(staged / name) != expected[name]:
                raise ValueError('Packaged native helper changed during setup')
        backup = Path(temporary) / 'previous'
        begin_publication()
        if native.exists():
            os.replace(native, backup)
        try:
            os.replace(staged, native)
            marker = Path(temporary) / 'marker'
            marker.write_text(json.dumps(expected) + '\n')
            marker.chmod(0o600)
            os.replace(marker, root / '.mygs-steam-native.json')
        except BaseException:
            shutil.rmtree(native, ignore_errors=True)
            if backup.exists():
                os.replace(backup, native)
            raise
    validate_native(root, expected)


@contextmanager
def runtime_lock(home):
    """Match the core's FileShare.None lock before touching an existing home."""
    if not home.exists() or (home.is_dir() and not any(home.iterdir())):
        yield
        return
    if account_home_skeleton(home):
        yield
        return
    directory = home / '.steam'
    if directory.is_symlink() or not directory.is_dir():
        raise ValueError('Managed Steam home is invalid')
    descriptor = os.open(directory / 'mygs-runtime.lock', os.O_CREAT | os.O_RDWR | os.O_NOFOLLOW | os.O_CLOEXEC, 0o600)
    with os.fdopen(descriptor, 'r+') as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        yield


def main():
    global CONTROLLED, PUBLISHING, MANIFEST_FILE
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--root', type=Path, required=True, help='New private managed Valve core directory')
    parser.add_argument('--home', type=Path, required=True, help='New private HOME for the standalone core')
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument('--check', action='store_true', help='Verify an existing managed install offline')
    mode.add_argument('--update', action='store_true', help='Stage and probe Valve\'s latest build beside the current one')
    mode.add_argument('--switch', action='store_true', help='Make the staged build current, keeping the previous one')
    mode.add_argument('--native-only', action='store_true', help='Refresh native tools of an installed core; never downloads')
    mode.add_argument('--rollback', action='store_true', help='Refuse the current build and restore the previous one')
    parser.add_argument('--bundle', type=Path, help='Installed helper package containing verified native tools')
    parser.add_argument('--cache', type=Path, help='Private persistent archive cache for resumable setup')
    parser.add_argument('--manifest', type=Path, help='A saved Valve manifest to install instead of the live one')
    parser.add_argument('--controlled', action='store_true', help='Emit bounded progress events and require publication permission on stdin')
    args = parser.parse_args()
    CONTROLLED = args.controlled
    PUBLISHING = False
    MANIFEST_FILE = args.manifest
    signal.signal(signal.SIGTERM, stop_requested)
    signal.signal(signal.SIGINT, stop_requested)
    outcome = None
    try:
        layout = load_layout()
        expected = native_inventory(args.bundle) if args.bundle else None
        if args.check:
            # The account link moves with the native tools: --native-only migrates it.
            if expected and stale_sdk_link(*validate_destinations(args.root, args.home)):
                parser.exit(EXIT_NATIVE_STALE, 'Steam runtime: the Steam shim link is from an older MyGS build\n')
            validate_bundle(args.root, args.home, layout)
            if expected:
                try:
                    validate_native(args.root, expected)
                except (OSError, ValueError) as error:
                    parser.exit(EXIT_NATIVE_STALE, 'Steam runtime: ' + str(error) + '\n')
        else:
            root, home = validate_destinations(args.root, args.home)
            if args.native_only and (not expected or not (root / ROOT_MARKER).exists()):
                raise ValueError('Native refresh needs an installed core and a bundle')
            cache = args.cache or root.parent / 'runtime-downloads'
            cache, _ = validate_destinations(cache, home)
            if cache == root or cache in root.parents or root in cache.parents:
                raise ValueError('Download cache must not overlap the managed runtime')
            private_directory(root.parent)
            lock_path = root.parent / '.mygs-steam-setup.lock'
            descriptor = os.open(lock_path, os.O_CREAT | os.O_RDWR | os.O_NOFOLLOW | os.O_CLOEXEC, 0o600)
            with os.fdopen(descriptor, 'r+') as lock:
                fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
                recover(root)
                if args.update:
                    if not args.bundle:
                        raise ValueError('An update needs the MyGS core to probe the new build')
                    outcome = update(root, home, layout, args.bundle / 'mygs-steam-runtime', cache)
                elif args.switch or args.rollback:
                    # The core holds this lock while it runs: never switch under a running core.
                    with runtime_lock(home):
                        (switch if args.switch else rollback)(root, home, layout)
                    outcome = 'switched' if args.switch else 'rolled_back'
                else:
                    existed = (home / HOME_MARKER).is_file()
                    build = layout if (root / ROOT_MARKER).exists() else release(layout, latest_manifest())
                    with runtime_lock(home):
                        prepare(root, home, build, cache)
                        if expected and existed:
                            prepare_native(root, args.bundle, expected)
                    if expected and not existed:
                        with runtime_lock(home):
                            prepare_native(root, args.bundle, expected)
                    if expected:
                        with runtime_lock(home):
                            migrate_sdk_link(root, home)
                    if args.bundle:
                        record_versions(root, args.bundle / 'mygs-steam-runtime')
    except BlockingIOError:
        parser.exit(EXIT_BUSY, 'Steam runtime: in use by the Steam core or another setup\n')
    except SetupStopped:
        parser.exit(75, 'Steam setup stopped; partial downloads were retained.\n')
    except (OSError, ValueError, zipfile.BadZipFile, tarfile.TarError) as error:
        parser.exit(1, 'Steam runtime: ' + str(error) + '\n')
    if CONTROLLED:
        progress('complete', **({'outcome': outcome} if outcome else {}))
    elif outcome:
        print(outcome)
    else:
        print('Valve core verified.')


if __name__ == '__main__':
    main()
