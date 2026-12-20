import importlib.util
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

SCRIPT = Path(__file__).with_name("installation-size.py").absolute()
SPEC = importlib.util.spec_from_file_location("installation_size", SCRIPT)
size = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(size)


class InstallationSizeTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name).resolve()

    def file(self, name, data=b"private-content"):
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)
        return path

    def test_cli_classifies_files_and_does_not_disclose_names_or_content(self):
        samples = {
            ".cache": ".cache/vanilla/server.jar", "java-runtime": ".cache/java/25/bin/java.exe",
            "worlds": "worlds/world/region/a.mca", "databases": "worlds/world/chunks.redb",
            "plugins": "plugins/secret-plugin.jar", "logs": "logs/latest.log",
            "libraries": "libraries/host.jar", "executables": "zerqon.exe",
            "target": "target/debug/secret.exe", "documents": "docs/guide.md", "other": "private-key.txt",
        }
        paths = {key: self.file(name) for key, name in samples.items()}
        before = {p: p.stat().st_mtime_ns for p in paths.values()}
        result = subprocess.run([sys.executable, "-B", SCRIPT], cwd=self.root, capture_output=True, check=True)
        self.assertFalse(result.stderr)
        for value in (str(self.root), "private-content", "secret-plugin", "private-key"):
            self.assertNotIn(value, result.stdout.decode())
        report = json.loads(result.stdout)
        self.assertEqual(report["total"]["files"], len(paths))
        for key in paths:
            self.assertEqual(report["categories"][key]["logical_bytes"], len(b"private-content"))
        self.assertEqual(before, {p: p.stat().st_mtime_ns for p in paths.values()})
        self.assertEqual(set(paths.values()), {p for p in self.root.rglob("*") if p.is_file()})

    def test_hardlinks_are_counted_once_and_physical_total_uses_platform_api(self):
        first = self.file("libraries/a.jar", b"x" * 8193)
        os.link(first, self.root / "other.jar")
        report = size.measure(self.root)
        self.assertEqual(report["total"]["files"], 1)
        self.assertEqual(report["total"]["logical_bytes"], 8193)
        self.assertEqual(report["skipped_hardlinks"], 1)
        self.assertGreater(report["total"]["physical_bytes"], 0)
        if os.name != "nt":
            self.assertEqual(report["total"]["physical_bytes"], first.stat().st_blocks * 512)

    def test_links_and_linked_roots_are_not_traversed(self):
        self.file("outside/data")
        folder = self.root / "install"
        folder.mkdir()
        try:
            (folder / "logs").symlink_to(self.root / "outside", target_is_directory=True)
            (folder / "file").symlink_to(self.root / "outside/data")
        except OSError:
            self.skipTest("symlink creation unavailable")
        report = size.measure(folder)
        self.assertEqual(report["total"]["files"], 0)
        self.assertEqual(report["skipped_links"], 2)
        self.assertEqual(size.measure(folder / "logs")["total"]["files"], 0)

    def test_missing_root_is_reported_without_echoing_path(self):
        result = subprocess.run([sys.executable, "-B", SCRIPT, "--root", self.root / "secret-path"],
                                capture_output=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertNotIn(b"secret-path", result.stdout + result.stderr)
        self.assertEqual(json.loads(result.stdout)["errors"], 1)

    def test_invalid_cli_never_echoes_a_path_fragment(self):
        result = subprocess.run([sys.executable, "-B", SCRIPT, "--root", self.root, "private-fragment"],
                                capture_output=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertNotIn(b"private-fragment", result.stdout + result.stderr)

    @unittest.skipUnless(os.name == "nt", "Windows reparse points")
    def test_reparse_attribute_prevents_traversal_even_for_a_non_symlink(self):
        self.file("logs/private.txt")
        original = size._attributes

        def reparse(path):
            return 0x410 if Path(path).name == "logs" else original(path)

        with mock.patch.object(size, "_attributes", side_effect=reparse):
            report = size.measure(self.root)
        self.assertEqual(report["skipped_links"], 1)
        self.assertEqual(report["total"]["files"], 0)

    def test_physical_query_error_keeps_logical_size_and_marks_incomplete(self):
        self.file("zerqon")
        with mock.patch.object(size, "physical_bytes", side_effect=OSError("private-error")):
            report = size.measure(self.root)
        self.assertEqual(report["total"]["logical_bytes"], len(b"private-content"))
        self.assertIsNone(report["total"]["physical_bytes"])
        self.assertEqual(report["errors"], 1)
        self.assertNotIn("private-error", json.dumps(report))
