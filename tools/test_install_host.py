"""Isolated installer regression tests; no real app or installed files are used."""
import os
from pathlib import Path
import socket
import subprocess
import shutil
import tempfile
import threading
import time
import unittest
from test_package_linux import layer_fixture, runtime_fixture

SCRIPT = Path(__file__).with_name('install_host.sh').resolve()
ELF = '\x7fELF'


def elf(text):
    """A fake executable the installer accepts: it starts with the ELF magic."""
    return ELF + text


class InstallerTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        self.lib = self.root / '.local/opt/mygs/libexec'
        self.lib.mkdir(parents=True)
        self.bin = self.root / '.local/bin'
        self.bin.mkdir(parents=True)
        self.source = self.root / 'build'
        self.source.mkdir()
        for name in ('myhost', 'capture-station', 'myguardian'):
            self.executable(self.lib / name, elf('old-' + name))
            self.executable(self.source / name, elf('new-' + name))
        (self.lib / 'vulkan-layer').mkdir()
        (self.lib / 'vulkan-layer/layer.so').write_text('old-layer')
        layer_fixture(self.source / 'vulkan-layer')
        self.executable(self.bin / 'mygs', '''#!/bin/bash
printf '%s\\n' "$*" >> "$HOME/events"
if [[ $* == '--tray --quit' ]]; then rm -f "$HOME/running"; else touch "$HOME/running"; env > "$HOME/app-env"; fi
''')
        (self.root / 'running').touch()
        # Gate every process-launch path used by the installer, even the old
        # hardcoded wrapper, so the red test can never stop the owner's app.
        self.executable(self.bin / 'timeout', '''#!/bin/bash
if [[ $1 == -k ]]; then shift 2; fi
shift
case "$1" in
 "$HOME/.local/bin/mygs"|socat) exec "$@";;
 *) echo blocked-unisolated-command >&2; exit 99;;
esac
''')
        self.executable(self.bin / 'socat', '''#!/bin/bash
cat >/dev/null
[[ -e "$HOME/running" ]] || exit 1
[[ ! -e "$HOME/silent" ]] || exit 0
if [[ -e "$HOME/game-running" ]]; then printf '{"status":200}\\n'; cat "$HOME/game-running"; exit 0; fi
if [[ -e "$HOME/fail-ready" ]] && [[ $(cat "$HOME/.local/opt/mygs/libexec/myhost") == *new-* ]]; then exit 1; fi
printf '{"state":"ready","running_game_id":"","local_game_running":false,"stream_game_running":false}\\n'
''')
        self.executable(self.bin / 'sleep', '#!/bin/bash\nexit 0\n')
        # The owner's user manager and journal are never reached: these record calls only.
        for name in ('systemctl', 'journalctl'):
            self.executable(self.bin / name,
                            f'#!/bin/bash\nprintf "%s\\n" "$*" >> "$HOME/{name}-calls"\n'
                            f'[[ $* != "--user show-environment" ]] || cat "$HOME/session-env" 2>/dev/null\nexit 0\n')
        self.executable(self.bin / 'pgrep', '#!/bin/bash\nexit 1\n')
        self.executable(self.bin / 'mv', '''#!/bin/bash
if [[ -e "$HOME/fail-move" && $* == *stage/capture-station* ]]; then
 rm "$HOME/fail-move"
 exit 1
fi
exec /bin/mv "$@"
''')
        self.executable(self.bin / 'cp', '''#!/bin/bash
if [[ -e "$HOME/start-game" && $* == *stage/myhost ]]; then mv "$HOME/start-game" "$HOME/game-running"; fi
if [[ -e "$HOME/fail-layer-restore" && $* == *restore-vulkan-layer* ]]; then exit 1; fi
exec /bin/cp "$@"
''')
        # Every path the installer derives must stay inside the fixture: the real unit
        # names the real installed Steam helper.
        self.env = dict(os.environ, HOME=str(self.root), PATH=f'{self.bin}:/usr/bin:/bin',
                        XDG_RUNTIME_DIR=str(self.root / 'run'),
                        XDG_CONFIG_HOME=str(self.root / '.config'))
        self.env['XDG_DATA_HOME'] = str(self.root / '.local/share')
        # Never run the real APK publisher (SDK tools, real update directory).
        self.executable(self.bin / 'python3', '#!/bin/bash\n[[ $1 == *client_updates.py ]] || exec /usr/bin/python3 "$@"\nprintf "%s\\n" "$*" >> "$HOME/python3-calls"\n[[ -e "$HOME/fail-publish" ]] && exit 1\nexit 0\n')
        for key in ('HOST_ENV', 'MYGS_PROFILE_DIR', 'DBUS_SESSION_BUS_ADDRESS'):
            self.env.pop(key, None)

    def executable(self, path, content):
        path.write_text(content)
        path.chmod(0o755)

    def run_install(self, *args):
        for key in ('HOME', 'XDG_CONFIG_HOME', 'XDG_RUNTIME_DIR', 'XDG_DATA_HOME'):
            assert self.env[key].startswith(str(self.root)), key
        for name in ('systemctl', 'journalctl', 'timeout', 'socat', 'python3'):
            resolved = shutil.which(name, path=self.env['PATH'])
            assert resolved == str(self.bin / name), (name, resolved)
        return subprocess.run(['bash', str(SCRIPT), *map(str, args)],
                              env=self.env, cwd=self.root, capture_output=True, text=True, timeout=10)

    def assert_old_pair(self):
        for name in ('myhost', 'capture-station'):
            self.assertEqual((self.lib / name).read_text(), elf('old-' + name))
        self.assertEqual((self.lib / 'vulkan-layer/layer.so').read_text(), 'old-layer')

    def test_invalid_worker_does_not_stop_or_change_host(self):
        result = self.run_install(self.source / 'myhost', self.source / 'missing')
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('source', result.stderr)
        self.assertFalse((self.root / 'events').exists())
        self.assertTrue((self.root / 'running').exists())
        self.assert_old_pair()

    def test_startup_path_overrides_rejected_before_shutdown(self):
        for key in ('XDG_RUNTIME_DIR', 'MYGS_PROFILE_DIR', 'HOME', 'PATH'):
            with self.subTest(key=key):
                self.env['HOST_ENV'] = f'{key}=/different'
                result = self.run_install(self.source / 'myhost')
                self.assertNotEqual(result.returncode, 0)
                self.assertIn('HOST_ENV', result.stderr)
                self.assertFalse((self.root / 'events').exists())
                self.assertFalse(list(self.lib.glob('.mygs-backup.*')))
                self.assertTrue((self.root / 'running').exists())
                self.assert_old_pair()

    def test_second_replace_failure_restores_pair_and_restarts(self):
        (self.root / 'fail-move').touch()
        result = self.run_install(self.source / 'myhost')
        self.assertNotEqual(result.returncode, 0)
        self.assert_old_pair()
        self.assertTrue((self.root / 'running').exists())
        self.assertIn('--start-minimized', (self.root / 'events').read_text())

    def test_publish_failure_keeps_the_new_host(self):
        (self.root / 'fail-publish').touch()
        result = self.run_install(self.source / 'myhost')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn('Android updates could not be published', result.stderr)
        self.assertIn('host ready', result.stdout)

    def test_start_failure_restores_pair(self):
        (self.root / 'fail-ready').touch()
        result = self.run_install(self.source / 'myhost')
        self.assertNotEqual(result.returncode, 0)
        self.assert_old_pair()
        self.assertTrue((self.root / 'running').exists())
        self.assertEqual((self.root / 'events').read_text().splitlines(),
                         ['--tray --quit', '--start-minimized', '--tray --quit', '--start-minimized'])

    def test_layer_rollback_failure_leaves_host_stopped(self):
        (self.root / 'fail-ready').touch()
        (self.root / 'fail-layer-restore').touch()
        result = self.run_install(self.source / 'myhost')
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('Bundle rollback failed for vulkan-layer', result.stderr)
        self.assertFalse((self.root / 'running').exists())
        self.assertEqual((self.root / 'events').read_text().splitlines(), ['--tray --quit', '--start-minimized', '--tray --quit'])

    def test_success_keeps_paired_backup(self):
        self.env['HOST_ENV'] = 'RUST_LOG=debug'
        result = self.run_install(self.source / 'myhost')
        self.assertEqual(result.returncode, 0, result.stderr)
        for name in ('myhost', 'capture-station', 'myguardian'):
            self.assertEqual((self.lib / name).read_text(), elf('new-' + name))
        self.assertEqual((self.lib / 'vulkan-layer/libVkLayer_MYGS_capture.so').read_bytes(), b'fixture layer')
        backups = list(self.lib.glob('.mygs-backup.*'))
        self.assertEqual(len(backups), 1)
        for name in ('myhost', 'capture-station', 'myguardian'):
            self.assertEqual((backups[0] / name).read_text(), elf('old-' + name))
        self.assertEqual((backups[0] / 'vulkan-layer/layer.so').read_text(), 'old-layer')
        self.assertEqual(backups[0].stat().st_mode & 0o777, 0o700)

    def assert_refused_untouched(self, result, message):
        self.assertNotEqual(result.returncode, 0)
        self.assertIn(message, result.stderr)
        self.assertFalse((self.root / 'events').exists())
        self.assertTrue((self.root / 'running').exists())
        self.assertFalse(list(self.lib.glob('.mygs-backup.*')))
        self.assert_old_pair()

    def test_running_game_refuses_before_anything_stops(self):
        for game in ('{"running_game_id":"g"}',
                     '{"running_game_id":"","local_game_running":true,"stream_game_running":false}',
                     '{"running_game_id": "", "local_game_running": false, "stream_game_running": true}'):
            with self.subTest(game=game):
                (self.root / 'game-running').write_text(game)
                self.assert_refused_untouched(self.run_install(self.source / 'myhost'), 'A game is running')

    def test_a_host_that_gives_no_status_is_not_stopped(self):
        (self.root / 'silent').touch()
        self.assert_refused_untouched(self.run_install(self.source / 'myhost'), 'gives no status')

    def test_a_host_that_is_not_running_is_replaced(self):
        (self.root / 'running').unlink()
        result = self.run_install(self.source / 'myhost')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual((self.lib / 'myhost').read_text(), elf('new-myhost'))

    def test_a_game_started_during_staging_refuses_and_removes_what_was_staged(self):
        installed = self.helper_paths()
        (self.root / 'start-game').write_text('{"running_game_id":"g"}')
        result = self.run_install(self.source / 'myhost', self.source / 'capture-station',
                                  self.source / 'vulkan-layer', self.source / 'mygs-steam-helper')
        self.assertTrue((self.root / 'game-running').exists(), result.stderr)
        self.assert_refused_untouched(result, 'A game is running')
        self.assertEqual(installed.read_text(), elf('old-helper'))
        self.assertFalse(list(installed.parent.glob('*.mygs-stage')))

    @unittest.skipUnless(Path('/usr/bin/socat').exists(), 'socat is required')
    def test_a_status_reply_that_takes_a_second_is_waited_for(self):
        self.executable(self.bin / 'socat', '#!/bin/bash\nexec /usr/bin/socat "$@"\n')
        path = self.root / 'run/mygs-host/control.sock'
        path.parent.mkdir(parents=True)
        server = socket.socket(socket.AF_UNIX)
        self.addCleanup(server.close)
        server.bind(str(path))
        server.listen()

        def reply():
            connection, _ = server.accept()
            with connection:
                connection.recv(100)
                time.sleep(1)
                connection.sendall(b'{"running_game_id":"g"}\n')

        thread = threading.Thread(target=reply, daemon=True)
        thread.start()
        self.assert_refused_untouched(self.run_install(self.source / 'myhost'), 'A game is running')
        thread.join(5)

    def test_only_the_two_newest_backups_are_kept(self):
        for n in range(3):
            old = self.lib / f'.mygs-backup.old{n}'
            old.mkdir()
            os.utime(old, (1000 + n, 1000 + n))
        result = self.run_install(self.source / 'myhost')
        self.assertEqual(result.returncode, 0, result.stderr)
        kept = sorted(p.name for p in self.lib.glob('.mygs-backup.*'))
        self.assertEqual(len(kept), 2)
        self.assertIn('.mygs-backup.old2', kept)
        self.assertTrue((self.lib / kept[0] / 'myhost').exists() or (self.lib / kept[1] / 'myhost').exists())

    def test_failed_backup_prune_still_ends_ready(self):
        for n in range(3):
            old = self.lib / f'.mygs-backup.old{n}'
            old.mkdir()
            os.utime(old, (1000 + n, 1000 + n))
        self.executable(self.bin / 'rm', '#!/bin/bash\n[[ $* != *.mygs-backup.old* ]] || exit 1\nexec /bin/rm "$@"\n')
        result = self.run_install(self.source / 'myhost')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn('host ready', result.stdout)
        self.assertIn('Could not remove old backup', result.stderr)

    def test_ssh_shell_starts_the_app_with_the_desktop_session(self):
        for key in ('WAYLAND_DISPLAY', 'DISPLAY', 'XDG_SESSION_TYPE', 'XAUTHORITY'):
            self.env.pop(key, None)
        (self.root / 'session-env').write_text(
            "WAYLAND_DISPLAY=wayland-1\nXDG_SESSION_TYPE=wayland\nXAUTHORITY=$'/run/a b'\nUNRELATED=1\n")
        result = self.run_install(self.source / 'myhost')
        self.assertEqual(result.returncode, 0, result.stderr)
        env = (self.root / 'app-env').read_text().splitlines()
        for line in ('WAYLAND_DISPLAY=wayland-1', 'XDG_SESSION_TYPE=wayland', 'XAUTHORITY=/run/a b'):
            self.assertIn(line, env)
        self.assertNotIn('UNRELATED=1', env)

    def test_guard_beside_the_host_is_installed_and_rolled_back_with_it(self):
        self.executable(self.lib / 'myinputv-guard', elf('old-guard'))
        self.executable(self.source / 'myinputv-guard', elf('new-guard'))
        result = self.run_install(self.source / 'myhost')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual((self.lib / 'myinputv-guard').read_text(), elf('new-guard'))
        (self.root / 'fail-ready').touch()
        self.executable(self.source / 'myinputv-guard', elf('new-newer-guard'))
        result = self.run_install(self.source / 'myhost')
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual((self.lib / 'myinputv-guard').read_text(), elf('new-guard'))

    def test_client_beside_the_host_is_installed_and_rolled_back_with_its_guard(self):
        self.executable(self.lib / 'myclient', elf('old-client'))
        self.executable(self.source / 'myclient', elf('new-client'))
        self.executable(self.source / 'myinputv-guard', elf('new-guard'))
        result = self.run_install(self.source / 'myhost')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual((self.lib / 'myclient').read_text(), elf('new-client'))
        self.assertEqual((self.lib / 'myinputv-guard').read_text(), elf('new-guard'))
        (self.root / 'fail-ready').touch()
        self.executable(self.source / 'myclient', elf('newer-client'))
        result = self.run_install(self.source / 'myhost')
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual((self.lib / 'myclient').read_text(), elf('new-client'))
        # Without a client beside the host the installed one stays, also on rollback.
        (self.source / 'myclient').unlink()
        result = self.run_install(self.source / 'myhost')
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual((self.lib / 'myclient').read_text(), elf('new-client'))

    def test_client_without_its_guard_is_rejected_before_shutdown(self):
        self.executable(self.lib / 'myclient', elf('old-client'))
        self.executable(self.source / 'myclient', elf('new-client'))
        result = self.run_install(self.source / 'myhost')
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('myinputv-guard', result.stderr)
        self.assertFalse((self.root / 'events').exists())
        self.assertEqual((self.lib / 'myclient').read_text(), elf('old-client'))
        self.assert_old_pair()

    def test_missing_layer_is_rejected_before_shutdown(self):
        import shutil
        shutil.rmtree(self.source / 'vulkan-layer')
        result = self.run_install(self.source / 'myhost')
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('vulkan-layer', result.stderr)
        self.assertFalse((self.root / 'events').exists())
        self.assert_old_pair()


    def test_optional_runtime_is_paired_preserved_or_restored(self):
        runtime = self.source / 'gamescope-pts'
        runtime_fixture(runtime)
        installed = self.lib / 'gamescope-pts'
        installed.mkdir()
        (installed / 'previous').write_text('previous')
        (self.root / 'fail-ready').touch()
        result = self.run_install(self.source / 'myhost')
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(list(installed.iterdir()), [installed / 'previous'])
        # A failed install leaves no desktop entry behind.
        self.assertFalse((self.root / '.local/share/applications/streamscope.desktop').exists())
        (self.root / 'fail-ready').unlink()
        result = self.run_install(self.source / 'myhost')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue((installed / 'provenance.json').is_file())
        entry = (self.root / '.local/share/applications/streamscope.desktop').read_text()
        self.assertIn('Name=Streamscope\n', entry)
        self.assertIn('NoDisplay=true\n', entry)
        # Plasma would match it against the process name and claim every game window.
        self.assertNotIn('StartupWMClass', entry)
        self.assertIn('Icon=app.mygs.desktop\n', entry)
        shutil.rmtree(runtime)
        result = self.run_install(self.source / 'myhost')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue((installed / 'provenance.json').is_file())

    def test_bad_compositor_fails_before_quit(self):
        runtime = self.source / 'gamescope-pts'
        runtime_fixture(runtime)
        (runtime / 'bin/streamscope').write_bytes(b'tampered')
        result = self.run_install(self.source / 'myhost')
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('provenance', result.stderr)
        self.assertFalse((self.root / 'events').exists())

    def helper_paths(self, unit_path=None):
        desktop = self.root / '.local/opt/mygs/libexec'
        desktop.mkdir(parents=True, exist_ok=True)
        installed = Path(unit_path) if unit_path else desktop / 'mygs-steam-helper'
        installed.parent.mkdir(parents=True, exist_ok=True)
        self.executable(installed, elf('old-helper'))
        self.executable(self.source / 'mygs-steam-helper', elf('new-helper'))
        return installed

    def test_steam_helper_installs_with_the_host_and_is_backed_up(self):
        installed = self.helper_paths()
        result = self.run_install(self.source / 'myhost', self.source / 'capture-station',
                                  self.source / 'vulkan-layer', self.source / 'mygs-steam-helper')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(installed.read_text(), elf('new-helper'))
        backup = list(self.lib.glob('.mygs-backup.*'))[0]
        self.assertEqual((backup / 'mygs-steam-helper').read_text(), elf('old-helper'))
        self.assertFalse(list(installed.parent.glob('*.mygs-stage')))

    def test_steam_helper_goes_where_the_unit_points(self):
        unit = self.root / '.config/systemd/user/mygs-host.service'
        unit.parent.mkdir(parents=True)
        target = self.root / 'elsewhere/mygs-steam-helper'
        unit.write_text(f'[Service]\nEnvironment="MYGS_STEAM_HELPER_BINARY={target}"\n')
        self.helper_paths(target)
        result = self.run_install(self.source / 'myhost', self.source / 'capture-station',
                                  self.source / 'vulkan-layer', self.source / 'mygs-steam-helper')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(target.read_text(), elf('new-helper'))

    def test_start_failure_restores_the_steam_helper_too(self):
        (self.root / 'fail-ready').touch()
        installed = self.helper_paths()
        result = self.run_install(self.source / 'myhost', self.source / 'capture-station',
                                  self.source / 'vulkan-layer', self.source / 'mygs-steam-helper')
        self.assertNotEqual(result.returncode, 0)
        self.assert_old_pair()
        self.assertEqual(installed.read_text(), elf('old-helper'))
        self.assertTrue((self.root / 'running').exists())

    def test_unit_stop_goes_to_the_fake_user_manager_only(self):
        unit = self.root / '.config/systemd/user/mygs-host.service'
        unit.parent.mkdir(parents=True)
        unit.write_text('[Service]\n')
        result = self.run_install(self.source / 'myhost')
        self.assertEqual(result.returncode, 0, result.stderr)
        calls = (self.root / 'systemctl-calls').read_text().splitlines()
        self.assertIn('--user stop mygs-host.service', calls)

    def test_non_elf_sources_are_rejected_before_shutdown(self):
        for name in ('myhost', 'capture-station', 'myguardian', 'mygs-steam-helper'):
            with self.subTest(name=name):
                self.helper_paths()
                (self.source / name).write_text('#!/bin/bash\n')
                result = self.run_install(self.source / 'myhost', self.source / 'capture-station',
                                          self.source / 'vulkan-layer', self.source / 'mygs-steam-helper')
                self.assertNotEqual(result.returncode, 0)
                self.assertIn('ELF', result.stderr)
                self.assertFalse((self.root / 'events').exists())
                self.assert_old_pair()
                self.executable(self.source / name, elf('new-' + name))

    def test_invalid_steam_helper_is_rejected_before_shutdown(self):
        installed = self.helper_paths()
        result = self.run_install(self.source / 'myhost', self.source / 'capture-station',
                                  self.source / 'vulkan-layer', self.source / 'missing-helper')
        self.assertNotEqual(result.returncode, 0)
        self.assertFalse((self.root / 'events').exists())
        self.assertEqual(installed.read_text(), elf('old-helper'))


if __name__ == '__main__':
    unittest.main()
