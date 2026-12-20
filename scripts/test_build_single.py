import hashlib
import importlib.util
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
        self.write('libraries/paper/locked.jar', b'dependency')
        lock = {'artifacts': [{'file': 'locked.jar', 'sha256': hashlib.sha256(b'dependency').hexdigest()}]}
        self.write('tools/paper-bridge/dependencies.lock.json', json.dumps(lock).encode())
        self.write('libraries/paper/local.jar', b'private')
        self.write('libraries/logs/latest.log', b'unrelated log')
        self.write('libraries/.zerqon-bundle', b'old')
        self.write('docs/private.md', b'private')
        self.write('README.md', b'readme')
        self.write('LICENSE', b'license')
        release = single.RELEASE['allowlist']('0.0.1', 'windows-x86_64', ['locked.jar'])
        self.helpers = {'docs/INSTALL_SIZE.md', 'docs/PROTOCOL.md'} | {
            name for name in release
            if name.startswith(('docs/', 'scripts/', 'tools/', 'crates/')) or name.endswith('.md')
        }
        for name in self.helpers:
            if name != 'tools/paper-bridge/dependencies.lock.json':
                self.write(name, name.encode())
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
                single.stage(second, defer_java=lazy)
                name = 'zerqon-lazy.zip' if lazy else 'zerqon-full.zip'
                self.assertEqual(list(first.iterdir()), [first / name])
                self.assertEqual((first / name).read_bytes(), (second / name).read_bytes())
                with zipfile.ZipFile(first / name) as payload:
                    self.assertIsNone(payload.testzip())
                    self.assertCountEqual(payload.namelist(), [
                        'libraries/gson-2.13.2.jar', 'libraries/zerqon-java-api-0.0.1.jar',
                        'libraries/zerqon-java-host-0.0.1.jar', 'libraries/paper/locked.jar',
                        'libraries/paper/zerqon-paper-bridge-0.0.1.jar',
                        'LICENSE', *self.helpers,
                        'PAPER-LICENSES.txt', 'THIRD-PARTY-NOTICES.txt',
                    ])
                    self.assertIn('docs/GAMEPLAY.md', payload.namelist())
                    self.assertIn('scripts/protocol-774.py', payload.namelist())
                    self.assertIn('tools/registry-data/NetworkRegistries.java', payload.namelist())
                    self.assertIn('tools/paper-bridge/README.md', payload.namelist())
                    self.assertIn('tools/paper-bridge/dependencies.lock.json', payload.namelist())
                    self.assertIn('TEST_REPORT.md', payload.namelist())
                    self.assertEqual(payload.read('libraries/paper/locked.jar'), b'dependency')
                    self.assertLess((first / name).stat().st_size, sum(f.file_size for f in payload.infolist()))

    def test_existing_stage_is_never_replaced(self):
        bundle = self.root / 'bundle'
        self.write('bundle/untouched', b'data')
        with self.assertRaises(FileExistsError):
            single.stage(bundle)
        self.assertEqual((bundle / 'untouched').read_bytes(), b'data')

    def test_checksum_matches_the_final_distributed_file(self):
        executable = self.root / 'zerqon-deferred.exe'
        executable.write_bytes(b'final executable contents')
        single.write_checksum(executable)
        expected = hashlib.sha256(executable.read_bytes()).hexdigest()
        self.assertEqual((self.root / 'zerqon-deferred.exe.sha256').read_bytes(),
                         f'{expected}  zerqon-deferred.exe\n'.encode())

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
