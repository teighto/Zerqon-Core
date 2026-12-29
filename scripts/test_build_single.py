import hashlib
import importlib.util
import contextlib
import io
import json
from pathlib import Path
import tempfile
import unittest
from unittest import mock
import zipfile


SPEC = importlib.util.spec_from_file_location('build_single', Path(__file__).with_name('build-single.py'))
single = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(single)


class SingleFileTests(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.addCleanup(self.dir.cleanup)
        self.root = Path(self.dir.name)
        self.enterContext(mock.patch.object(single, 'ROOT', self.root))
        self.write('Cargo.toml', b'[workspace.package]\nversion="0.0.1"\n')
        self.write('libraries/gson-2.13.2.jar', b'gson')
        self.enterContext(mock.patch.object(single, 'GSON_SHA256', hashlib.sha256(b'gson').hexdigest(), create=True))
        self.write('libraries/zerqon-java-api-0.0.1.jar', b'api')
        self.write('libraries/zerqon-java-host-0.0.1.jar', b'host')
        self.write('libraries/paper/zerqon-paper-bridge-0.0.1.jar', b'bridge')
        self.locked = ['locked.jar'] + [f'library-{i}.jar' for i in range(49)]
        for name in self.locked:
            self.write('libraries/paper/' + name, b'dependency')
        lock = {'artifacts': [{'file': name, 'sha256': hashlib.sha256(b'dependency').hexdigest()} for name in self.locked]}
        self.write('tools/paper-bridge/dependencies.lock.json', json.dumps(lock).encode())
        self.write('libraries/paper/local.jar', b'private')
        self.write('libraries/logs/latest.log', b'unrelated log')
        self.write('libraries/.zerqon-bundle', b'old')
        self.write('LICENSE', b'license')
        for name in ('THIRD-PARTY-NOTICES.txt', 'PAPER-LICENSES.txt'):
            self.write('target/release-notices/' + name, b'notice\n' * 4096)

    def write(self, name, data):
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)

    def test_exact_pinned_payload_reproducible_in_both_modes(self):
        for lazy in (False, True):
            with self.subTest(lazy=lazy):
                first = self.root / f'first-{lazy}'
                second = self.root / f'second-{lazy}'
                single.stage(first, defer_java=lazy)
                for extra in ('README.md', 'docs/GAMEPLAY.md', 'scripts/prepare-data.py',
                              'dist/hello-java-plugin-0.0.1.jar', 'plugins/private.jar'):
                    self.write(extra, b'unrelated')
                single.stage(second, defer_java=lazy)
                name = 'zerqon-lazy.zip' if lazy else 'zerqon-full.zip'
                self.assertEqual(list(first.iterdir()), [first / name])
                self.assertEqual((first / name).read_bytes(), (second / name).read_bytes())
                with zipfile.ZipFile(first / name) as payload:
                    self.assertIsNone(payload.testzip())
                    self.assertCountEqual(payload.namelist(), [
                        'libraries/gson-2.13.2.jar', 'libraries/zerqon-java-api-0.0.1.jar',
                        'libraries/zerqon-java-host-0.0.1.jar',
                        *('libraries/paper/' + jar for jar in self.locked),
                        'libraries/paper/zerqon-paper-bridge-0.0.1.jar',
                        'LICENSE',
                        'PAPER-LICENSES.txt', 'THIRD-PARTY-NOTICES.txt',
                    ])
                    self.assertEqual(len(payload.namelist()), 57)
                    for entry in payload.namelist():
                        source = self.root / ('target/release-notices' if entry.endswith('.txt') else '') / entry
                        self.assertEqual(payload.read(entry), source.read_bytes())
                    self.assertEqual(payload.read('libraries/paper/locked.jar'), b'dependency')
                    self.assertLess((first / name).stat().st_size, sum(f.file_size for f in payload.infolist()))

    def test_existing_stage_is_never_replaced(self):
        bundle = self.root / 'bundle'
        self.write('bundle/untouched', b'data')
        with self.assertRaises(FileExistsError):
            single.stage(bundle)
        self.assertEqual((bundle / 'untouched').read_bytes(), b'data')

    def test_default_is_lazy_and_eager_is_explicit(self):
        self.assertTrue(single.parse_args([]).defer_java)
        self.assertTrue(single.parse_args(['--defer-java']).defer_java)
        self.assertFalse(single.parse_args(['--eager-java']).defer_java)

    def test_one_file_per_platform_hash_on_stdout_and_no_overwrite(self):
        built = self.root / 'artifact'
        built.write_bytes(b'final executable contents')
        for linux, name in ((True, 'zerqon'), (False, 'zerqon.exe')):
            output = self.root / ('linux' if linux else 'windows')
            log = io.StringIO()
            with contextlib.redirect_stdout(log):
                single.publish(built, output, linux, strip=None)
            self.assertEqual(list(output.iterdir()), [output / name])
            self.assertIn(hashlib.sha256(built.read_bytes()).hexdigest(), log.getvalue())
            self.assertEqual((output / name).read_bytes(), built.read_bytes())
            (output / name).write_bytes(b'other executable')
            with self.assertRaises(FileExistsError):
                single.publish(built, output, linux, strip=None)
            self.assertEqual((output / name).read_bytes(), b'other executable')
            self.assertEqual(built.read_bytes(), b'final executable contents')

    def test_unverified_dependencies_or_missing_notices_prevent_packaging(self):
        for i, name in enumerate(('libraries/gson-2.13.2.jar', 'libraries/paper/locked.jar',
                                  'target/release-notices/PAPER-LICENSES.txt')):
            with self.subTest(name=name):
                path = self.root / name
                original = path.read_bytes()
                if name.endswith('.jar'):
                    path.write_bytes(b'changed')
                else:
                    path.unlink()
                with self.assertRaises((ValueError, FileNotFoundError)):
                    single.stage(self.root / f'result-{i}')
                path.write_bytes(original)


if __name__ == '__main__':
    unittest.main()
