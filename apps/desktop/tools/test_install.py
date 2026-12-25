#!/usr/bin/env python3
"""Installer liveness checks use fake proc trees and temporary homes only."""
import ast
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import Mock
from install_layout import HOST_UNIT, host_cache


def installer_guard():
    return installer_functions('_refuse_running_components')['_refuse_running_components']


def installer_functions(*names):
    # install.py is a command-line script. Load only the named pure functions (and the
    # constants they use), without parsing arguments or running installation work.
    import hashlib, json, shlex, shutil, socket, subprocess, sys, time
    source = Path(__file__).with_name('install.py').read_text()
    wanted = set(names)
    body = [node for node in ast.parse(source).body
            if getattr(node, 'name', None) in wanted
            or (isinstance(node, ast.Assign) and any(getattr(t, 'id', None) in wanted for t in node.targets))]
    namespace = {'os': os, 'Path': Path, 'hashlib': hashlib, 'json': json, 'shutil': shutil, 'socket': socket,
                 'subprocess': subprocess, 'sys': sys, 'time': time, 'shlex': shlex, 'APP_ID': 'app.mygs.desktop',
                 'host_cache': host_cache, 'HOST_UNIT': HOST_UNIT}
    exec(compile(ast.Module(body=body, type_ignores=[]), 'install.py', 'exec'), namespace)
    return namespace


class LayoutTests(unittest.TestCase):

    def test_mynav_is_optional_and_copied_beside_host(self):
        functions = installer_functions('add_mynav', 'copy_host_programs')
        functions['install_binary'] = copy = Mock()
        with tempfile.TemporaryDirectory() as temp:
            build = Path(temp)
            libexec = build / 'dest'
            host = build / 'myhost'
            programs = {}
            functions['add_mynav'](host, programs)
            self.assertFalse(programs)
            helper = build / 'mynav.exe'
            helper.touch()
            functions['add_mynav'](host, programs)
            functions['copy_host_programs'](programs, libexec)
            copy.assert_called_once_with(helper, 'mynav.exe', libexec)


class HostUnitTests(unittest.TestCase):
    """The unit text itself is compared with the desktop app's in host_service.rs."""

    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix='mygs-installer-unit-')
        self.addCleanup(self.temp.cleanup)
        self.base = Path(self.temp.name)
        self.log = self.base / 'calls'
        self.f = installer_functions('host_spawn_env', 'host_unit_text', '_systemctl',
                                     '_user_systemctl', '_stop_host_unit', '_write_host_unit')
        self.f['LOG_DIR'] = self.base / 'log'  # never the real home

    def fake_systemctl(self, active=True, stop_ok=True):
        script = self.base / 'systemctl'
        script.write_text(f'''#!/bin/sh
echo "$*" >> {self.log}
case "$*" in
"--user is-active --quiet mygs-host.service") exit {0 if active else 3} ;;
"--user stop mygs-host.service") exit {0 if stop_ok else 1} ;;
esac
exit 0
''')
        script.chmod(0o755)
        return str(script)

    def calls(self):
        return self.log.read_text().splitlines() if self.log.exists() else []

    def test_active_unit_is_stopped_before_replacement(self):
        systemctl = self.f['_user_systemctl'](self.fake_systemctl())
        self.assertTrue(self.f['_stop_host_unit'](systemctl))
        self.assertEqual(self.calls(), ['--user show-environment', '--user is-active --quiet mygs-host.service',
                                        '--user stop mygs-host.service'])

    def test_inactive_unit_is_left_alone(self):
        self.assertFalse(self.f['_stop_host_unit'](self.fake_systemctl(active=False)))
        self.assertNotIn('--user stop mygs-host.service', self.calls())

    def test_failed_stop_refuses(self):
        with self.assertRaisesRegex(SystemExit, 'no files were replaced'):
            self.f['_stop_host_unit'](self.fake_systemctl(stop_ok=False))

    def test_without_systemd_nothing_is_called_and_the_unit_is_still_written(self):
        self.assertIsNone(self.f['_user_systemctl'](str(self.base / 'missing')))
        self.assertFalse(self.f['_stop_host_unit'](None))
        unit_dir = self.base / 'config/systemd/user'
        self.assertTrue(self.f['_write_host_unit'](unit_dir, 'unit\n', None))
        self.assertEqual((unit_dir / 'mygs-host.service').read_text(), 'unit\n')

    def test_unit_is_rewritten_and_reloaded_only_when_changed(self):
        systemctl = self.fake_systemctl()
        unit_dir = self.base / 'config/systemd/user'
        host = self.base / 'myhost'
        text = self.f['host_unit_text'](host, self.f['host_spawn_env'](self.base))
        old = text.replace('/opt/mygs/cache', '/opt/elsewhere/cache')
        unit_dir.mkdir(parents=True)
        (unit_dir / 'mygs-host.service').write_text(old)
        self.assertTrue(self.f['_write_host_unit'](unit_dir, text, systemctl))
        self.assertEqual((unit_dir / 'mygs-host.service').read_text(), text)
        self.assertFalse(self.f['_write_host_unit'](unit_dir, text, systemctl))
        self.assertEqual(self.calls(), ['--user daemon-reload'])
        self.assertEqual((unit_dir / 'mygs-host.service').stat().st_mode & 0o777, 0o644)
        self.assertIn(f'ExecStart="{host}" host\n', text)
        self.assertIn(f'Environment="XDG_CACHE_HOME={self.base}/.local/opt/mygs/cache"\n', text)
        self.assertIn('Restart=on-failure\n', text)
        self.assertNotIn('MYGS_HOST_', text)


class RunningComponentsTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix='mygs-installer-proc-')
        self.addCleanup(self.temp.cleanup)
        self.base = Path(self.temp.name)
        self.libexec = self.base / 'home/.local/opt/mygs/libexec'
        self.libexec.mkdir(parents=True)
        self.installed = self.libexec / 'myhost'
        self.installed.write_text('original installed host')
        self.desktop = self.base / 'home/.local/opt/mygs'
        self.desktop.mkdir(parents=True, exist_ok=True)
        self.roots = [self.desktop, self.libexec]
        self.proc = self.base / 'proc'
        self.proc.mkdir()
        self.guard = installer_guard()

    def process(self, pid, executable):
        process = self.proc / str(pid)
        process.mkdir()
        (process / 'exe').symlink_to(executable)

    def test_live_exact_host_refuses_before_replacement(self):
        self.process(123, self.installed)
        with self.assertRaisesRegex(SystemExit, 'Stop any remaining host'):
            self.guard(self.roots, self.proc)
        self.assertEqual(self.installed.read_text(), 'original installed host')

    def test_deleted_host_and_nested_runtime_still_refuse(self):
        for pid, executable in enumerate([str(self.installed) + ' (deleted)',
                                         self.libexec / 'steam-runtime/mygs-steam-core'], 123):
            with self.subTest(executable=executable):
                self.process(pid, executable)
                with self.assertRaisesRegex(SystemExit, str(pid)):
                    self.guard(self.roots, self.proc)

    def test_desktop_and_bundled_helpers_refuse_even_after_host_stops(self):
        for pid, executable in enumerate([
            self.desktop / 'mygs',
            str(self.desktop / 'mygs') + ' (deleted)',
            self.desktop / 'libexec/mygs-steam-helper',
            self.desktop / 'libexec/steam-runtime/mygs-steam-core',
        ], 123):
            with self.subTest(executable=executable):
                self.process(pid, executable)
                with self.assertRaisesRegex(SystemExit, str(pid)):
                    self.guard(self.roots, self.proc)

    def test_other_installations_similar_prefixes_and_exited_processes_are_ignored(self):
        self.process(1, self.base / 'another-home/.local/opt/mygs/libexec/myhost')
        self.process(2, self.desktop.with_name('mygs-other') / 'libexec/myhost')
        self.process(4, self.desktop.with_name('mygs-desktop-standalone') / 'mygs')
        (self.proc / '3').mkdir()  # Process exited before its exe could be read.
        (self.proc / 'not-a-pid').mkdir()
        self.guard(self.roots, self.proc)

    def test_another_users_process_is_not_treated_as_ours(self):
        self.process(123, self.installed)
        self.guard(self.roots, self.proc, uid=os.getuid() + 1)


class StopTrayTests(unittest.TestCase):
    """The installer asks a running tray to exit before its refusal check; all paths are fakes."""

    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix='mygs-installer-tray-')
        self.addCleanup(self.temp.cleanup)
        self.base = Path(self.temp.name)
        self.libexec = self.base / 'home/.local/opt/mygs/libexec'
        self.libexec.mkdir(parents=True)
        self.desktop = self.base / 'home/.local/opt/mygs'
        self.desktop.mkdir(parents=True, exist_ok=True)
        self.proc = self.base / 'proc'
        self.proc.mkdir()
        self.log = self.base / 'calls'
        self.f = installer_functions('_refuse_running_components', '_stop_tray', '_stop_running_installation',
                                     '_systemctl', '_user_systemctl', '_stop_host_unit', '_running_game',
                                     'prune_backups', 'session_environment')
        systemctl = self.base / 'systemctl'
        systemctl.write_text('#!/bin/sh\n[ "$2" = is-active ] && exit 3\nexit 0\n')
        systemctl.chmod(0o755)
        self.systemctl = str(systemctl)

    def fake_app(self, exit_code=0, quits=True):
        # The tray process is a fake /proc entry; a successful quit removes it.
        app = self.desktop / 'mygs'
        app.write_text(f'''#!/bin/sh
echo "$*" >> {self.log}
{'rm -rf ' + str(self.proc / '123') if quits else ':'}
exit {exit_code}
''')
        app.chmod(0o755)
        process = self.proc / '123'
        process.mkdir()
        (process / 'exe').symlink_to(app)

    def run_stop(self, control=None):
        return self.f['_stop_running_installation'](
            self.desktop, self.proc, self.systemctl, control)

    def fake_host(self, body):
        # A one-reply control socket in the temporary directory, never the real host's.
        import socket, threading
        path = self.base / 'control.sock'
        server = socket.socket(socket.AF_UNIX)
        server.bind(str(path))
        server.listen(1)
        self.addCleanup(server.close)

        def answer():
            connection, _ = server.accept()
            with connection:
                connection.recv(1024)
                connection.sendall(b'{"status":200}\n' + body)
        threading.Thread(target=answer, daemon=True).start()
        return path

    def test_running_game_refuses_before_the_tray_is_asked(self):
        self.fake_app()
        control = self.fake_host(b'{"running_game_id":"g1"}')
        with self.assertRaisesRegex(SystemExit, 'A game is running'):
            self.run_stop(control)
        self.assertFalse(self.log.exists())

    def test_idle_or_absent_host_does_not_block(self):
        self.fake_app()
        self.run_stop(self.fake_host(b'{"running_game_id":null}'))
        self.assertEqual(self.log.read_text().splitlines(), ['--tray --quit'])
        self.assertIsNone(self.f['_running_game'](self.base / 'missing.sock'))

    def test_unreadable_host_status_refuses_before_stopping_the_app(self):
        self.fake_app()
        with self.assertRaisesRegex(SystemExit, 'Could not check whether a game is running'):
            self.run_stop(self.fake_host(b'{"error":"busy"}'))
        self.assertFalse(self.log.exists())

    def test_only_the_two_newest_backups_are_kept(self):
        import json
        backups = self.desktop / 'backups'
        for n in range(4):
            (backups / f'b{n}').mkdir(parents=True)
            (backups / f'b{n}/manifest.json').write_text(json.dumps({'created': n, 'files': []}))
        (backups / 'unknown').mkdir()
        self.f['prune_backups'](backups, backups / 'b0')
        self.assertEqual(sorted(p.name for p in backups.iterdir()), ['b0', 'b3', 'unknown'])

    def test_running_tray_is_asked_to_exit_before_the_refusal_check(self):
        self.fake_app()
        self.run_stop()
        self.assertEqual(self.log.read_text().splitlines(), ['--tray --quit'])

    def test_tray_exit_failure_still_refuses_and_replaces_nothing(self):
        self.fake_app(exit_code=1, quits=False)
        with self.assertRaisesRegex(SystemExit, 'No files were replaced'):
            self.run_stop()
        self.assertEqual(self.log.read_text().splitlines(), ['--tray --quit'])

    def test_no_running_instance_and_missing_app_are_fine(self):
        self.fake_app(quits=False)
        (self.proc / '123/exe').unlink()
        (self.proc / '123').rmdir()
        self.run_stop()
        (self.desktop / 'mygs').unlink()
        self.run_stop()


class StartupTests(unittest.TestCase):
    def test_uses_only_session_keys_from_systemd_when_there_is_no_display(self):
        f = installer_functions('session_environment')
        launcher = Mock()
        launcher.run.return_value.stdout = (
            "WAYLAND_DISPLAY=wayland-1\nDBUS_SESSION_BUS_ADDRESS='unix:path=/run/user/1000/bus'\n"
            "XAUTHORITY='/session path/auth'\nUNRELATED=ignored\n"
        )
        f['subprocess'] = launcher
        session = f['session_environment']
        self.assertEqual(session('systemctl', {'DISPLAY': ':0'}), {'DISPLAY': ':0'})
        launcher.run.assert_not_called()
        self.assertEqual(session('systemctl', {}), {
            'WAYLAND_DISPLAY': 'wayland-1',
            'DBUS_SESSION_BUS_ADDRESS': 'unix:path=/run/user/1000/bus',
            'XAUTHORITY': '/session path/auth',
        })

    def test_waits_for_the_new_process_to_own_the_session_instance(self):
        f = installer_functions('start_installed_app')
        child = Mock(pid=123)
        child.poll.return_value = None
        launch = Mock()
        launch.Popen.return_value = child
        launch.run.side_effect = [Mock(returncode=0, stdout='(uint32 456,)'),
                                  Mock(returncode=0, stdout='(uint32 123,)')]
        f.update(subprocess=launch, time=Mock(monotonic=Mock(return_value=0)))
        f['start_installed_app'](Path('/launcher'))
        self.assertEqual(launch.run.call_count, 2)
        self.assertEqual(launch.run.call_args.args[0][-1], 'app.mygs.desktop.Instance')

    def test_exited_process_does_not_confirm_startup(self):
        f = installer_functions('start_installed_app')
        launch = Mock()
        launch.Popen.return_value.poll.return_value = 1
        f['subprocess'] = launch
        with self.assertRaisesRegex(SystemExit, 'rollback backup was retained'):
            f['start_installed_app'](Path('/launcher'))
        launch.run.assert_not_called()


if __name__ == '__main__':
    unittest.main()
