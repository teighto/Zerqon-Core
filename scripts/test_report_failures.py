import importlib.util
from pathlib import Path
import unittest

SOURCE = Path(__file__).with_name("report-failures.py")
SPEC = importlib.util.spec_from_file_location("report_failures", SOURCE)
report = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(report)

OUTPUT = """test a::good ... ok
test a::bad ... FAILED

failures:

---- a::bad stdout ----
thread 'a::bad' panicked at src/a.rs:1:2:
100% wrong

failures:
    a::bad

test result: FAILED. 1 passed; 1 failed""".splitlines()


class ReportFailures(unittest.TestCase):
    def test_failed_tests_keep_their_message(self):
        found = report.failures(OUTPUT)
        self.assertEqual(list(found), ["a::bad"])
        self.assertEqual(found["a::bad"][-1], "100% wrong")

    def test_annotations_stay_on_one_line(self):
        text = report.annotation("a::bad", ["one", "100%"])
        self.assertEqual(text, "::error title=a%3A%3Abad::one%0A100%25")


if __name__ == "__main__":
    unittest.main()
