"""Staging regression; no compiler, GPU, network, installation or real media."""
import importlib.util
import json
import pathlib
import subprocess
import tempfile
import unittest
from unittest.mock import patch

HERE=pathlib.Path(__file__).resolve().parent
spec=importlib.util.spec_from_file_location('gamescope_pts_build',HERE/'build.py')
build=importlib.util.module_from_spec(spec)
spec.loader.exec_module(build)

class SourceTests(unittest.TestCase):
    def test_fetches_the_pin_and_refuses_a_checkout_at_the_wrong_commit(self):
        with tempfile.TemporaryDirectory(prefix='mygs-source-') as temporary:
            root = pathlib.Path(temporary)
            upstream = root / 'fork'
            source = root / 'source'
            subprocess.run(['git', 'init', '--quiet', upstream], check=True)

            def commit(message):
                subprocess.run(['git', '-C', upstream, '-c', 'user.name=Fixture',
                                '-c', 'user.email=fixture@example.invalid', 'commit',
                                '--quiet', '--allow-empty', '-m', message], check=True)
                return subprocess.check_output(
                    ['git', '-C', upstream, 'rev-parse', 'HEAD'], text=True).strip()

            pinned = commit('Pinned integration')
            moved = commit('Later branch tip')
            with patch.multiple(build, STREAMSCOPE_URL=upstream.as_uri(),
                                STREAMSCOPE_COMMIT=pinned):
                build.prepare_source(source)
                self.assertEqual(subprocess.check_output(
                    ['git', '-C', source, 'rev-parse', 'HEAD'], text=True).strip(), pinned)
                subprocess.run(['git', '-C', source, 'fetch', '--quiet', upstream, moved], check=True)
                subprocess.run(['git', '-C', source, 'checkout', '--quiet', '--detach', 'FETCH_HEAD'],
                               check=True)
                with self.assertRaisesRegex(RuntimeError, 'unexpected Streamscope revision'):
                    build.prepare_source(source)


class StagingTests(unittest.TestCase):
    def test_fresh_prefix_has_notice_and_relocatable_executable_wrapper(self):
        with tempfile.TemporaryDirectory(prefix='mygs-staging-')as temporary:
            root=pathlib.Path(temporary);source=root/'source';compiled=root/'build';prefix=root/'original output'
            (compiled/'layer').mkdir(parents=True)
            (compiled/'layer/VkLayer_FROG_gamescope_wsi.test.json').write_text(json.dumps(
                {'layer':{'library_path':'/old/prefix/libVkLayer_test.so'}}))
            (compiled/'layer/libVkLayer_test.so').write_bytes(b'fixture')
            (compiled/'src').mkdir(parents=True)
            for name,body in [('gamescope','#!/bin/sh\nprintf "%s\\n" "$GAMESCOPE_SCRIPT_PATH" "$@"\n'),('gamescopereaper','#!/bin/sh\nexit 0\n'),('gamescopectl','#!/bin/sh\nexit 0\n')]:
                binary=compiled/'src'/name;binary.write_text(body);binary.chmod(0o755)
            for resource in ['scripts','looks']:
                (source/resource).mkdir(parents=True);(source/resource/'fixture').write_text(resource)
            (source/'LICENSE').write_text('upstream license fixture\n')
            dependency=source/'subprojects/libliftoff';dependency.mkdir(parents=True);(dependency/'LICENSE').write_text('dependency notice fixture\n')
            build.stage_runtime(source,compiled,prefix)
            self.assertEqual((prefix/'UPSTREAM_LICENSE').read_bytes(),(source/'LICENSE').read_bytes())
            self.assertEqual((prefix/'share/licenses/gamescope-pts/UPSTREAM_LICENSE').read_bytes(),(source/'LICENSE').read_bytes())
            self.assertTrue((prefix/'share/licenses/gamescope-pts/subprojects_libliftoff_LICENSE').is_file())
            moved=root/'relocated output with spaces';prefix.rename(moved)
            result=subprocess.check_output([str(moved/'bin/gamescope-mygs'),'argument with spaces','$(literal)'],text=True).splitlines()
            self.assertEqual(pathlib.Path(result[0]).resolve(),moved/'share/gamescope/scripts')
            self.assertEqual(result[1:],['argument with spaces','$(literal)'])
            wsi=moved/'share/vulkan/implicit_layer.d'
            self.assertEqual(json.loads((wsi/'VkLayer_FROG_gamescope_wsi.test.json').read_text())['layer']['library_path'],'./libVkLayer_test.so')
            self.assertEqual((wsi/'libVkLayer_test.so').read_bytes(),b'fixture')
            self.assertEqual((moved/'share/gamescope/looks/fixture').read_text(),'looks')
            self.assertTrue((moved/'bin/streamscope').stat().st_mode&0o111)
            self.assertFalse((moved/'bin/gamescope').exists(),'the compositor is staged as Streamscope only')
            self.assertTrue((moved/'bin/gamescopereaper').stat().st_mode&0o111)
            self.assertTrue((moved/'bin/gamescopectl').stat().st_mode&0o111)

    def test_downloaded_build_inputs_are_pinned(self):
        build.check_vulkan_headers('v1.4.363','6802bb4733b63ed5efd3adb308a6c885ef180ea1')
        with self.assertRaisesRegex(RuntimeError,'unexpected Vulkan-Headers revision'):build.check_vulkan_headers('v1.4.363','0'*40)
        with self.assertRaisesRegex(RuntimeError,'No pinned Vulkan-Headers commit'):build.check_vulkan_headers('v9.9.9','0'*40)
        requirements=(HERE/'meson-requirements.txt').read_text()
        self.assertIn('meson==1.12.1',requirements)
        self.assertRegex(requirements,r'--hash=sha256:[0-9a-f]{64}')
        self.assertIn("'--require-hashes'",(HERE/'build.py').read_text())

    def test_libraries_outside_the_base_system_are_bundled_and_checked(self):
        with tempfile.TemporaryDirectory() as tmp:
            root=pathlib.Path(tmp);system=root/'usr/lib';system.mkdir(parents=True);prefix=root/'runtime'
            for name in ['libavif.so.16','libdav1d.so.7','libc.so.6']:(system/name).write_text(name)
            program=root/'streamscope';program.write_text('elf')
            needs={str(program):['libavif.so.16','libc.so.6'],str(system/'libavif.so.16'):['libdav1d.so.7','libc.so.6'],str(system/'libdav1d.so.7'):['libc.so.6']}
            found={name:str(system/name) for name in ['libavif.so.16','libdav1d.so.7','libc.so.6']}
            with patch.object(build,'needed',lambda path:needs[str(path)]),patch.object(build,'resolved',lambda path:found):
                bundled=build.bundle_libraries(prefix,[program])
            self.assertEqual(list(bundled),['libavif.so.16','libdav1d.so.7'])
            self.assertEqual((prefix/'lib/libdav1d.so.7').read_text(),'libdav1d.so.7')
            self.assertFalse((prefix/'lib/libc.so.6').exists())
            # After bundling the program loads them from the runtime: accepted.
            inside={'libavif.so.16':str(prefix/'lib/libavif.so.16'),'libdav1d.so.7':str(prefix/'lib/libdav1d.so.7'),'libc.so.6':str(system/'libc.so.6')}
            with patch.object(build,'resolved',lambda path:inside):build.check_runtime(prefix,[program])
            with patch.object(build,'resolved',lambda path:{**inside,'libdisplay-info.so.3':None}),self.assertRaisesRegex(RuntimeError,'streamscope: libdisplay-info.so.3 => not found'):build.check_runtime(prefix,[program])
            with patch.object(build,'resolved',lambda path:{**inside,'libavif.so.16':str(system/'libavif.so.16')}),self.assertRaisesRegex(RuntimeError,'libavif.so.16 =>'):build.check_runtime(prefix,[program])
            with patch.object(build,'resolved',lambda path:{'libgone.so.1':None}),patch.object(build,'needed',lambda path:['libgone.so.1']),self.assertRaisesRegex(RuntimeError,'Cannot bundle libgone.so.1'):build.bundle_libraries(prefix,[program])
        self.assertIn("--disable-new-dtags,-rpath,$ORIGIN/../lib",build.RPATH_LINK)

if __name__=='__main__':unittest.main()
