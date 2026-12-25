"""measure-desktop.sh against a fake app: isolation, process tree, PSS and CPU; no real MyGS runs."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import textwrap
import unittest

SCRIPT = Path(__file__).with_name('measure-desktop.sh').resolve()


class MeasureDesktopTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        self.seen = self.root / 'seen'
        self.app = self.root / 'fake-app'
        # Busy for about half a second (start work), then idle with one child process.
        self.app.write_text(textwrap.dedent(f"""\
            #!/bin/sh
            env > {self.seen}
            sleep 60 &
            echo "$$ $!" > {self.root / 'pids'}
            # Like a D-Bus activated service: detached, outside the app's tree, same environment.
            ( setsid sleep 300 > /dev/null 2>&1 & echo $! > {self.root / 'detached'} )
            end=$(( $(date +%s%N) + 500000000 ))
            while [ "$(date +%s%N)" -lt "$end" ]; do :; done
            exec sleep 60
            """))
        self.app.chmod(0o755)

    def measure(self, *extra):
        run = subprocess.run(
            [str(SCRIPT), '--host', 'none', '--seconds', '2', '--idle', '0', *extra, str(self.app)],
            capture_output=True, text=True, timeout=60)
        self.assertEqual(run.returncode, 0, run.stderr)
        return json.loads(run.stdout.strip().splitlines()[-1])

    def test_measures_the_whole_process_tree(self):
        result = self.measure()
        self.assertEqual(result['app'], str(self.app))
        self.assertGreaterEqual(result['processes'], 2)
        self.assertGreater(result['pss_kib'], 0)
        self.assertGreaterEqual(result['start_settled_s'], 0.4)
        self.assertLess(result['start_settled_s'], 10)
        self.assertLess(result['cpu_percent'], 20)
        self.assertEqual(result['cpu_window_s'], 2)

    def test_runs_isolated_from_the_installed_app_and_host(self):
        self.measure()
        env = dict(line.split('=', 1) for line in self.seen.read_text().splitlines() if '=' in line)
        for key in ('HOME', 'XDG_CONFIG_HOME', 'XDG_DATA_HOME', 'XDG_RUNTIME_DIR', 'MYGS_PROFILE_DIR'):
            self.assertTrue(env[key].startswith('/tmp/mygs-measure.'), key)
            self.assertNotEqual(env[key], os.environ.get(key))
        self.assertEqual(env['MYGS_SYSTEMCTL'], '')
        self.assertEqual(env['TMPDIR'], '/tmp')
        self.assertNotIn('MYGS_INSTANCE', env)
        self.assertNotEqual(env.get('DBUS_SESSION_BUS_ADDRESS'), os.environ.get('DBUS_SESSION_BUS_ADDRESS'))
        profile = Path(env['MYGS_PROFILE_DIR'])
        self.assertFalse(profile.exists(), 'the temporary root is removed afterwards')

    def test_stops_every_app_process(self):
        self.measure()
        for pid in (self.root / 'pids').read_text().split():
            self.assertFalse(Path(f'/proc/{pid}').exists(), pid)

    def test_stops_what_the_app_left_detached(self):
        self.measure()
        pid = (self.root / 'detached').read_text().strip()
        self.assertFalse(Path(f'/proc/{pid}').exists(), pid)


if __name__ == '__main__':
    unittest.main()
