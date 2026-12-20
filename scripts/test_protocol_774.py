import importlib.util
from pathlib import Path
from types import SimpleNamespace
import tempfile
import unittest
from unittest.mock import patch

SPEC = importlib.util.spec_from_file_location("adapter", Path(__file__).with_name("protocol-774.py"))
adapter = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(adapter)


class LoginOrderTests(unittest.TestCase):
    def test_default_does_not_create_plugins(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            adapter.install_login_order(SimpleNamespace(ordered_login=False), root)
            self.assertEqual(list(root.iterdir()), [])

    def test_changed_proxy_version_cannot_use_handler_ordering(self):
        with tempfile.TemporaryDirectory() as temp, patch.object(adapter, "VERSION", "3.5.2"):
            root = Path(temp)
            args = SimpleNamespace(ordered_login=True, cache=root)
            with self.assertRaisesRegex(ValueError, "3.5.1"):
                adapter.install_login_order(args, root)
            self.assertFalse((root / "plugins").exists())

    def test_wrong_jar_is_rejected_before_compilation(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            (root / adapter.JAR).write_bytes(b"unexpected archive")
            args = SimpleNamespace(ordered_login=True, cache=root)
            with self.assertRaisesRegex(ValueError, "SHA-256"):
                adapter.install_login_order(args, root)
            self.assertFalse((root / "plugins").exists())


if __name__ == "__main__":
    unittest.main()
