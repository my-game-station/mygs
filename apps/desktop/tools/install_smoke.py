#!/usr/bin/env python3
"""Smoke test for install.py and restore.py.

Runs both tools against a throwaway HOME=$(mktemp -d) with fake binaries. It
never touches the real home. Checks install and restore behaviour:

  1. same-second reruns get distinct backup dirs (no crash);
  2. each backup dir carries a manifest.json of original paths, and restore.py
     puts exactly those files back (with a working --dry-run);
  3. myhost, capture-station and vulkan-layer/ are installed in
     ~/.local/opt/mygs/libexec, the wrapper no
     longer selects a backend wrapper or handles --host, and it still exports
     MYGS_LAUNCHER_WRAPPER;
  4. a fresh home with no ~/.local/bin/mygs installs;
  5. explicit receiver installs include the matching HID guard in a stable path,
     validate both before writing, and restore or remove the pair on rollback.

Exit 0 on success, nonzero on the first failed assertion.
"""
import os
import hashlib
import importlib.util
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

TOOLS = Path(__file__).resolve().parent
INSTALL = TOOLS / 'install.py'
RESTORE = TOOLS / 'restore.py'


def run(args, home, check=True):
    env = dict(os.environ, HOME=str(home), MYGS_SYSTEMCTL='/bin/false', XDG_RUNTIME_DIR=str(home / 'run'))
    env.pop('XDG_DATA_HOME', None)
    env.pop('XDG_CONFIG_HOME', None)
    proc = subprocess.run([sys.executable, *map(str, args)], env=env,
                          capture_output=True, text=True)
    if check and proc.returncode != 0:
        raise AssertionError(f'command failed ({proc.returncode}): {args}\n{proc.stdout}\n{proc.stderr}')
    return proc


def make_fake_binary(path: Path, text: str = '#!/bin/sh\nexit 0\n'):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text)
    path.chmod(0o755)


def main() -> int:
    global INSTALL, RESTORE
    with tempfile.TemporaryDirectory(prefix='mygs-install-smoke-') as directory:
        base = Path(directory)
        # Exercise the real installer with a local, independently pinned fixture
        # package. The production pin file and package stay untouched.
        test_tools = base / 'repository/apps/desktop/tools'
        test_tools.mkdir(parents=True)
        for name in ['install.py', 'restore.py', 'install_layout.py', 'gogdl-package.json', 'nile-package.json', 'package_epic.py', 'package_tool.py', 'legendary-package.json',
                     'package_steam.py', 'steam-package.json', 'steam-bun-LICENSE.md',
                     'package_steam_core.py', 'package_steam_runtime.py', 'streaming_bundle.py']:
            shutil.copy2(TOOLS / name, test_tools / name)
        INSTALL, RESTORE = test_tools / 'install.py', test_tools / 'restore.py'
        # Inject procfs only through the private helper in this disposable copy.
        # Tests never inspect or signal a real running host or game.
        fake_proc = base / 'proc'
        fake_proc.mkdir()
        INSTALL.write_text(INSTALL.read_text().replace(
            '_stop_running_installation(root, control=control)',
            f'_stop_running_installation(root, Path({str(fake_proc)!r}), control=control)'))
        assert str(fake_proc) in INSTALL.read_text(), 'fake procfs was not injected'
        # The fixture package_epic must import the copied package_tool, which reads the copied pins.
        sys.path.insert(0, str(test_tools))
        spec = importlib.util.spec_from_file_location('fixture_package_epic', test_tools / 'package_epic.py')
        package = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(package)
        helper_dir = package.DEFAULT_DESTINATION
        helper_dir.mkdir(parents=True)
        make_fake_binary(helper_dir / 'legendary', '#!/bin/sh\nprintf "legendary version 0.21.1\\n"\n')
        (helper_dir / 'LICENSE').write_text('Fixture upstream license\n')
        pin = json.loads((test_tools / 'legendary-package.json').read_text())
        arch = package.architecture()
        pin['assets'][arch]['sha256'] = hashlib.sha256((helper_dir / 'legendary').read_bytes()).hexdigest()
        pin['license_sha256'] = hashlib.sha256((helper_dir / 'LICENSE').read_bytes()).hexdigest()
        (test_tools / 'legendary-package.json').write_text(json.dumps(pin))
        (helper_dir / 'provenance.json').write_text(json.dumps(package.provenance(arch)))
        import package_tool
        for tool in ('gogdl', 'nile'):
            directory = package_tool.default_destination(tool)
            directory.mkdir(parents=True)
            make_fake_binary(directory / tool)
            (directory / 'LICENSE').write_text('Fixture upstream license\n')
            pin = package_tool.release(tool)
            pin['assets'][arch]['sha256'] = package_tool.digest(directory / tool)
            pin['license_sha256'] = package_tool.digest(directory / 'LICENSE')
            (test_tools / f'{tool}-package.json').write_text(json.dumps(pin))
            (directory / 'provenance.json').write_text(json.dumps(package_tool.provenance(tool, arch)))
        # Preserve real build inputs, but use local checksum-pinned helper fixtures.
        repository = test_tools.parents[2]
        for folder in ('stores/steam/helper', 'stores/steam/runtime'):
            shutil.copytree(TOOLS.parents[2] / folder, repository / folder,
                            ignore=shutil.ignore_patterns('node_modules', 'bin', 'obj', 'dist', '__pycache__'))
        import package_steam
        import package_steam_core
        steam_dir = package_steam.DEFAULT_DESTINATION
        steam_dir.mkdir(parents=True)
        for name in package_steam.PACKAGE_FILES:
            (steam_dir / name).write_text('fixture\n')
        make_fake_binary(steam_dir / 'mygs-steam-helper', '#!/bin/sh\nprintf "{}\\n"\n')
        steam_identity = package_steam.build_identity() | {'files': {
            name: package_steam.digest(steam_dir / name)
            for name in package_steam.PACKAGE_FILES if name != 'provenance.json'}}
        (steam_dir / 'provenance.json').write_text(json.dumps(steam_identity))
        core_dir = package_steam_core.DEFAULT_DESTINATION
        for name in package_steam_core.REQUIRED | {'package_steam_runtime.py', 'valve-runtime.json'}:
            path = core_dir / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text('fixture\n')
            path.chmod(0o755)
        for name, source in [('package_steam_runtime.py', test_tools / 'package_steam_runtime.py'),
                             ('valve-runtime.json', repository / 'stores/steam/runtime/valve-runtime.json')]:
            shutil.copy2(source, core_dir / name)
        (core_dir / 'notices/provenance.json').write_text(json.dumps({
            'sdk': '10.0.115', 'runtime': package_steam_core.runtime_name(), 'platform': 'linux-x64',
            'source_sha256': package_steam_core.source_identity(package_steam_core.SOURCE)}))
        (core_dir / 'SHA256SUMS.json').write_text(json.dumps({
            str(path.relative_to(core_dir)): package_steam_core.digest(path)
            for path in core_dir.rglob('*') if path.is_file()}))
        home = base / 'home'
        (home / '.local/opt/mygs/libexec').mkdir(parents=True)
        bindir = home / '.local/bin'
        backups = home / '.local/opt/mygs/backups'

        # Fake app binary the installer copies in. install.py runs ldd on it and
        # refuses a non-dynamic file, so use a real ELF (/bin/true) rather than a
        # shell script.
        binary = base / 'mygs'
        real_elf = shutil.which('true') or '/bin/true'
        shutil.copy2(real_elf, binary)
        binary.chmod(0o755)
        shutil.copy2(binary, base / 'mygs-sign-in')
        icon = base / 'icon.png'
        icon.write_bytes(b'\x89PNG\r\n\x1a\n')

        host = base / 'myhost'
        worker = base / 'capture-station'
        make_fake_binary(host, '#!/bin/sh\n# host\n')
        make_fake_binary(worker, '#!/bin/sh\n# worker\n')
        make_fake_binary(base / 'myguardian', '#!/bin/sh\n# guardian\n')
        layer = base / 'vulkan-layer'
        layer.mkdir()
        (layer / 'libVkLayer_MYGS_capture.so').write_text('layer v1')
        (layer / 'libmygs_gl_capture.so').write_text('gl library')
        (layer / 'VkLayer_MYGS_capture.json').write_text(json.dumps({'layer': {
            'name': 'VK_LAYER_MYGS_capture', 'library_path': './libVkLayer_MYGS_capture.so'}}))
        pair = ['--host-binary', host, '--capture-worker', worker, '--vulkan-layer', layer]

        # Missing or modified build-time support is rejected before writing to HOME.
        invalid_home = base / 'rejected-home'
        for fault in ['missing', 'changed']:
            saved = (helper_dir / 'legendary').read_bytes()
            if fault == 'missing':
                (helper_dir / 'legendary').unlink()
            else:
                (helper_dir / 'legendary').write_bytes(b'wrong helper')
            rejected = run([INSTALL, '--binary', binary, '--icon', icon, *pair], invalid_home, check=False)
            assert rejected.returncode != 0, f'{fault} helper was accepted'
            assert not invalid_home.exists(), 'invalid package mutated installation directories'
            (helper_dir / 'legendary').write_bytes(saved)
            (helper_dir / 'legendary').chmod(0o755)

        # Explicit receiver installs require the companion before touching HOME.
        sign_in = base / 'mygs-sign-in'
        sign_in.chmod(0o644)
        rejected = run([INSTALL, '--binary', binary, '--icon', icon, *pair], invalid_home, check=False)
        assert rejected.returncode != 0 and 'mygs-sign-in' in rejected.stderr
        assert not invalid_home.exists()
        sign_in.chmod(0o755)
        receiver_build = base / 'scratch-client-build'
        receiver = receiver_build / 'myclient'
        hid_guard = receiver_build / 'myinputv-guard'
        for fault in ('missing-client', 'nonexecutable-client', 'missing-guard', 'nonexecutable-guard'):
            make_fake_binary(receiver, '#!/bin/sh\nprintf "receiver-v1\\n"\n')
            make_fake_binary(hid_guard, '#!/bin/sh\nprintf "guard-v1\\n"\n')
            invalid = receiver if fault.endswith('client') else hid_guard
            if fault.startswith('missing'):
                invalid.unlink()
            else:
                invalid.chmod(0o644)
            rejected = run([INSTALL, '--binary', binary, '--icon', icon, *pair,
                            '--client-binary', receiver], invalid_home, check=False)
            assert rejected.returncode != 0, f'{fault} receiver pair was accepted'
            assert not invalid_home.exists(), 'invalid receiver pair changed installation directories'

        make_fake_binary(receiver, '#!/bin/sh\nprintf "receiver-v1\\n"\n')
        make_fake_binary(hid_guard, '#!/bin/sh\nprintf "guard-v1\\n"\n')

        # --- First install. ---
        run([INSTALL, '--binary', binary, '--icon', icon, *pair], home)

        assert 'mygs-desktop' in (bindir / 'mygs').read_text(), 'the mygs wrapper was not installed'
        assert 'MYGS_LAUNCHER_WRAPPER' in (bindir / 'mygs-desktop').read_text(), 'wrapper does not export MYGS_LAUNCHER_WRAPPER'

        # The pair and the layer sit in libexec, where the app looks for myhost.
        libexec = home / '.local/opt/mygs/libexec'
        # Either an old desktop or host, even already unlinked, blocks every
        # destination/backup write. Only fixture processes are called.
        app = home / '.local/opt/mygs/mygs'
        for running in [libexec / 'myhost', app, app.parent / 'libexec/mygs-steam-helper']:
            fake_process = fake_proc / '123'
            fake_process.mkdir()
            (fake_process / 'exe').symlink_to(str(running) + ' (deleted)')
            before_paths = set(home.rglob('*'))
            before_host = (libexec / 'myhost').stat().st_ino
            before_app = app.stat().st_ino
            refused = run([INSTALL, '--binary', binary, '--icon', icon, *pair], home, check=False)
            assert refused.returncode != 0 and 'No files were replaced' in refused.stderr, f'live component accepted: {running.name}'
            assert set(home.rglob('*')) == before_paths, 'refused deployment changed installation paths'
            assert (libexec / 'myhost').stat().st_ino == before_host, 'host was replaced'
            assert app.stat().st_ino == before_app, 'app was replaced'
            (fake_process / 'exe').unlink()
            fake_process.rmdir()
        for installed_dir in [libexec]:
            package_steam_core.validate_bundle(installed_dir / 'steam-runtime')
            assert (installed_dir / 'mygs-steam-helper').is_file()
            assert (installed_dir / 'legendary').read_bytes() == (helper_dir / 'legendary').read_bytes()
            assert (installed_dir / 'legendary.LICENSE').read_bytes() == (helper_dir / 'LICENSE').read_bytes()
            assert (installed_dir / 'legendary.provenance.json').read_bytes() == (helper_dir / 'provenance.json').read_bytes()
            assert os.access(installed_dir / 'legendary', os.X_OK)
        unit_text = (home / '.config/systemd/user/mygs-host.service').read_text()  # fresh home
        for variable, tool in [('MYGS_LEGENDARY_BINARY', 'legendary'), ('MYGS_GOGDL_BINARY', 'gogdl'),
                               ('MYGS_NILE_BINARY', 'nile'), ('MYGS_STEAM_HELPER_BINARY', 'mygs-steam-helper')]:
            path = home / '.local/opt/mygs/libexec' / tool
            assert f'Environment="{variable}={path}"' in unit_text
            assert path.is_file()
        for name, source in (('myhost', host), ('capture-station', worker), ('myguardian', base / 'myguardian')):
            assert (libexec / name).read_text() == source.read_text(), f'{name} was not installed in libexec'
            assert os.access(libexec / name, os.X_OK), f'{name} is not executable'
        assert (libexec / 'vulkan-layer/libVkLayer_MYGS_capture.so').read_text() == 'layer v1', 'vulkan-layer was not installed'
        assert not (home / '.local/opt/mygs/myhost').exists(), 'myhost must not be installed beside the app'
        wrapper_text = (bindir / 'mygs-desktop').read_text()
        assert 'MYGS_BACKEND_WRAPPER' not in wrapper_text and '--host' not in wrapper_text, 'wrapper still selects a backend'
        # A host install without the pair is refused.
        refused = run([INSTALL, '--binary', binary, '--icon', icon], home, check=False)
        assert refused.returncode != 0 and 'required' in refused.stderr, 'install without myhost was accepted'

        # A changed layer replaces the installed one and the replaced file is backed up.
        (layer / 'libVkLayer_MYGS_capture.so').write_text('layer v2')
        (layer / 'stale-check').write_text('x')
        run([INSTALL, '--binary', binary, '--icon', icon, *pair], home)
        assert (libexec / 'vulkan-layer/libVkLayer_MYGS_capture.so').read_text() == 'layer v2', 'layer was not replaced'
        newest = max((p for p in backups.iterdir() if p.is_dir()), key=lambda p: json.loads((p / 'manifest.json').read_text())['created'])
        assert (newest / 'vulkan-layer/libVkLayer_MYGS_capture.so').read_text() == 'layer v1', 'replaced layer file was not backed up'
        assert (newest / 'myhost').is_file(), 'replaced myhost was not backed up'
        (layer / 'stale-check').unlink()

        first_created = max(json.loads((p / 'manifest.json').read_text())['created']
                            for p in backups.iterdir() if p.is_dir())

        # --- Second install in the same second: must not crash, must make a new dir. ---
        run([INSTALL, '--binary', binary, '--icon', icon, *pair], home)
        run([INSTALL, '--binary', binary, '--icon', icon, *pair], home)
        timestamp_dirs = sorted(p for p in backups.iterdir() if p.is_dir())
        # Only the two newest backups are kept; both come from the reruns (a pruned name can be reused).
        created = lambda path: json.loads((path / 'manifest.json').read_text())['created']
        assert len(timestamp_dirs) == 2 and min(map(created, timestamp_dirs)) > first_created, \
            f'same-second reruns did not create distinct backup dirs, or old ones were kept: {timestamp_dirs}'

        # --- Manifest + restore round trip. ---
        latest = timestamp_dirs[-1]
        manifest = latest / 'manifest.json'
        assert manifest.is_file(), 'backup dir has no manifest.json'
        data = json.loads(manifest.read_text())
        assert data.get('files'), 'manifest lists no files'
        for entry in data['files']:
            assert 'name' in entry and 'original' in entry, f'manifest entry missing fields: {entry}'

        # --list works and names this backup.
        listed = run([RESTORE, '--list'], home)
        assert str(latest) in listed.stdout, f'--list did not show {latest}:\n{listed.stdout}'

        # --dry-run writes nothing. Mutate a tracked file, dry-run, confirm unchanged.
        desktop_entry = home / '.local/share/applications/app.mygs.desktop.desktop'
        assert desktop_entry.is_file(), 'desktop entry not installed'
        sentinel = desktop_entry.read_text()
        desktop_entry.write_text('TAMPERED\n')
        dry = run([RESTORE, '--backup', latest, '--dry-run'], home)
        assert 'Would restore' in dry.stdout, f'--dry-run produced no plan:\n{dry.stdout}'
        assert desktop_entry.read_text() == 'TAMPERED\n', '--dry-run modified a file'

        # Real restore puts exactly the manifest files back.
        run([RESTORE, '--backup', latest], home)
        assert desktop_entry.read_text() == sentinel, 'restore did not put the desktop entry back'
        helper_entries = [e for e in data['files'] if e['name'].endswith('/legendary')]
        assert len(helper_entries) == 1, 'the helper is not in the backup manifest'
        for entry in helper_entries:
            Path(entry['original']).write_bytes(b'changed helper')
        run([RESTORE, '--backup', latest], home)
        assert all(Path(e['original']).read_bytes() == (helper_dir / 'legendary').read_bytes() for e in helper_entries)
        # Runtime rollback restores all files and removes libraries introduced by
        # a newer bundle, so its exact checksummed inventory remains valid.
        for installed_dir in (libexec,):
            (installed_dir / 'steam-runtime/unexpected-newer.dll').write_text('newer library')
            (installed_dir / 'steam-runtime/mygs-steam-runtime.dll').write_text('changed library')
        run([RESTORE, '--backup', latest], home)
        for installed_dir in (libexec,):
            package_steam_core.validate_bundle(installed_dir / 'steam-runtime')

        # Restoring layer entries recreates a deleted vulkan-layer/ directory. A layer file is
        # seeded into the backup so this runs whether or not the reruns backed one up.
        seeded = libexec / 'vulkan-layer/seeded-layer-file'
        (latest / 'vulkan-layer').mkdir(exist_ok=True)
        (latest / 'vulkan-layer/seeded-layer-file').write_text('seeded\n')
        data['files'].append({'name': 'vulkan-layer/seeded-layer-file', 'original': str(seeded)})
        manifest.write_text(json.dumps(data))
        layer_entries = [e for e in data['files'] if e['name'].startswith('vulkan-layer/')]
        shutil.rmtree(libexec / 'vulkan-layer')
        run([RESTORE, '--backup', latest], home)
        assert all(Path(e['original']).is_file() for e in layer_entries), 'restore did not recreate vulkan-layer/'
        assert seeded.read_text() == 'seeded\n'

        # A file a newer layer added is removed by a layer restore, and restore replaces
        # files by rename (a running binary is never written in place).
        added = libexec / 'vulkan-layer/added-by-newer-layer'
        added.write_text('new\n')
        host_entry = [e for e in data['files'] if e['name'] == 'myhost']
        before = os.stat(libexec / 'myhost').st_ino if host_entry else None
        run([RESTORE, '--backup', latest], home)
        assert not added.exists(), 'restore left a file the newer layer added'
        assert seeded.read_text() == 'seeded\n'
        if host_entry:
            assert os.stat(libexec / 'myhost').st_ino != before, 'restore wrote myhost in place'
        assert not list(libexec.glob('.*.restore')), 'restore left a staged file'

        assert not (home / '.local/share/mygs/steam/runtime').exists(), 'installation unexpectedly provisioned Valve core'

        # Receiver/HID pair lives outside the build, and rollback restores both
        # versions or removes only pair files introduced by this install.
        pair_home = base / 'home-receiver'
        pair_home.mkdir()
        run([INSTALL, '--binary', binary, '--icon', icon, *pair], pair_home)
        pair_backups = pair_home / '.local/opt/mygs/backups'
        before = set(pair_backups.iterdir())
        run([INSTALL, '--binary', binary, '--icon', icon, *pair,
             '--client-binary', receiver], pair_home)
        added_pair_backup = next(path for path in pair_backups.iterdir() if path not in before)
        # Later installs prune it (only the two newest stay); restore takes a backup from anywhere.
        added_pair_backup = Path(shutil.copytree(added_pair_backup, base / 'added-pair-backup', symlinks=True))
        installed_pair = pair_home / '.local/opt/mygs/libexec'
        pair_wrapper = pair_home / '.local/bin/mygs-desktop'
        wrapper_before = pair_wrapper.read_text()
        assert str(installed_pair / 'myclient') in wrapper_before
        assert str(receiver_build) not in wrapper_before, 'wrapper still depends on a scratch build'
        assert (installed_pair / 'myclient').read_bytes() == receiver.read_bytes()
        assert (installed_pair / 'myinputv-guard').read_bytes() == hid_guard.read_bytes()
        shutil.rmtree(receiver_build)
        for name, expected in [('myclient', 'receiver-v1'), ('myinputv-guard', 'guard-v1')]:
            result = subprocess.run([installed_pair / name], capture_output=True, text=True, check=True)
            assert result.stdout.strip() == expected, 'installed pair depends on removed build files'

        make_fake_binary(receiver, '#!/bin/sh\nprintf "receiver-v2\\n"\n')
        make_fake_binary(hid_guard, '#!/bin/sh\nprintf "guard-v2\\n"\n')
        old_pair = {name: (installed_pair / name).read_bytes() for name in ('myclient', 'myinputv-guard')}
        original_installer = INSTALL.read_text()
        injection = f"""
_original_copy = shutil.copy2
def fail_guard_copy(source, destination, *args, **kwargs):
    if Path(source) == Path({str(hid_guard)!r}):
        raise OSError('fixture guard staging failure')
    return _original_copy(source, destination, *args, **kwargs)
shutil.copy2 = fail_guard_copy
"""
        try:
            INSTALL.write_text(original_installer.replace('import package_steam_core', 'import package_steam_core' + injection, 1))
            refused = run([INSTALL, '--binary', binary, '--icon', icon, *pair,
                           '--client-binary', receiver], pair_home, check=False)
        finally:
            INSTALL.write_text(original_installer)
        assert refused.returncode != 0 and 'fixture guard staging failure' in refused.stderr
        assert all((installed_pair / name).read_bytes() == content for name, content in old_pair.items()), \
            'guard copy failure left a mixed receiver pair'
        before = set(pair_backups.iterdir())
        run([INSTALL, '--binary', binary, '--icon', icon, *pair,
             '--client-binary', receiver], pair_home)
        replacement_backup = next(path for path in pair_backups.iterdir() if path not in before)
        for name, expected in [('myclient', 'receiver-v2'), ('myinputv-guard', 'guard-v2')]:
            result = subprocess.run([installed_pair / name], capture_output=True, text=True, check=True)
            assert result.stdout.strip() == expected
        run([RESTORE, '--backup', replacement_backup], pair_home)
        for name, expected in [('myclient', 'receiver-v1'), ('myinputv-guard', 'guard-v1')]:
            result = subprocess.run([installed_pair / name], capture_output=True, text=True, check=True)
            assert result.stdout.strip() == expected, 'rollback did not restore the matching pair'
        assert pair_wrapper.read_text() == wrapper_before
        run([RESTORE, '--backup', added_pair_backup, '--dry-run'], pair_home)
        assert all((installed_pair / name).exists() for name in ['myclient', 'myinputv-guard'])
        # A newer receiver replacement is never deleted by an older rollback.
        (installed_pair / 'myinputv-guard').write_text('newer guard retained')
        refused = run([RESTORE, '--backup', added_pair_backup], pair_home, check=False)
        assert refused.returncode != 0 and 'retained' in refused.stderr
        assert (installed_pair / 'myclient').is_file(), 'partial pair removal after validation failed'
        assert (installed_pair / 'myinputv-guard').read_text() == 'newer guard retained'
        shutil.copy2(replacement_backup / 'client/myinputv-guard', installed_pair / 'myinputv-guard')
        run([RESTORE, '--backup', added_pair_backup], pair_home)
        assert not any((installed_pair / name).exists() for name in ['myclient', 'myinputv-guard'])
        assert 'MYGS_CLIENT_BINARY' not in pair_wrapper.read_text(), 'rollback left a missing receiver override'

        # --- A fresh home with no ~/.local/bin/mygs installs. ---
        home3 = base / 'home-empty'
        home3.mkdir()
        run([INSTALL, '--binary', binary, '--icon', icon, *pair], home3)
        fresh_autostart = home3 / '.config/autostart/mygs.desktop'
        assert '--tray' in fresh_autostart.read_text()
        fresh_backup = next((home3 / '.local/opt/mygs/backups').glob('*/manifest.json')).parent
        run([RESTORE, '--backup', fresh_backup], home3)
        assert not fresh_autostart.exists(), 'rollback left the fresh autostart entry'
        run([INSTALL, '--binary', binary, '--icon', icon, *pair], home3)
        assert '--tray' in fresh_autostart.read_text()
        # Start at login, switched off, stays off.
        fresh_autostart.write_text('[Desktop Entry]\nExec=mygs --tray\nHidden=true\n')
        run([INSTALL, '--binary', binary, '--icon', icon, *pair], home3)
        assert 'Hidden=true' in fresh_autostart.read_text()
        assert f'Exec="{home3}/.local/bin/mygs-desktop" --tray' in fresh_autostart.read_text()
        assert (home3 / '.local/opt/mygs/libexec/myhost').is_file(), 'empty-home install did not install the host'
        assert (home3 / '.local/opt/mygs/libexec/vulkan-layer/VkLayer_MYGS_capture.json').is_file(), 'empty-home install lacks the layer'

        # Opt-in compositor install over an existing SDR installation and rollback.
        sys.path.insert(0, str(TOOLS.parents[2] / 'tools'))
        from test_package_linux import runtime_fixture
        from streaming_bundle import validate_runtime
        runtime = base / 'runtime-fixture'
        runtime_fixture(runtime)
        run([INSTALL, '--binary', binary, '--icon', icon, *pair, '--gamescope-runtime', runtime], home3)
        installed = home3 / '.local/opt/mygs/libexec/gamescope-pts'
        validate_runtime(installed)
        last_backup = max((home3 / '.local/opt/mygs/backups').glob('*/manifest.json'), key=lambda m: json.loads(m.read_text())['created']).parent
        run([RESTORE, '--backup', last_backup, '--dry-run'], home3)
        validate_runtime(installed)
        run([RESTORE, '--backup', last_backup], home3)
        assert not installed.exists(), 'rollback retained an introduced compositor directory'
        # An existing runtime and its bundled WSI are restored as a matched set.
        run([INSTALL, '--binary', binary, '--icon', icon, *pair, '--gamescope-runtime', runtime], home3)
        (runtime / 'share/gamescope/scripts/test.lua').write_text('updated fixture')
        (runtime / 'share/gamescope/scripts/new.lua').write_text('new fixture')
        run([INSTALL, '--binary', binary, '--icon', icon, *pair, '--gamescope-runtime', runtime], home3)
        last_backup = max((home3 / '.local/opt/mygs/backups').glob('*/manifest.json'), key=lambda m: json.loads(m.read_text())['created']).parent
        run([RESTORE, '--backup', last_backup], home3)
        assert (installed / 'share/gamescope/scripts/test.lua').read_text() != 'updated fixture'
        assert not (installed / 'share/gamescope/scripts/new.lua').exists()

    print('install.py + restore.py smoke test passed')
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
