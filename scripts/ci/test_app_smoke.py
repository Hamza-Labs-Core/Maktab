"""Fail closed on missing build products, unexecuted tests and failed child processes."""
from pathlib import Path
import sys
import unittest

from app_metrics import GateFailure, MIB
import app_smoke as smoke


class AppSmoke(unittest.TestCase):
    def test_only_the_requested_binary_is_measured(self):
        product = {"reason": "compiler-artifact", "target": {"name": "app_smoke", "kind": ["test"]},
                   "executable": "test-bin"}
        other = dict(product, target={"name": "other", "kind": ["test"]})
        self.assertEqual(smoke.executable([other, product], "app_smoke", "test"), Path("test-bin"))
        for artifacts in [[], [other], [product, product], [dict(product, executable=None)]]:
            with self.assertRaises(GateFailure):
                smoke.executable(artifacts, "app_smoke", "test")

    def test_a_successful_exit_with_no_tests_is_not_evidence(self):
        smoke.test_result(b"test result: ok. 1 passed; 0 failed; 0 ignored;")
        for result in [b"", b"test result: ok. 0 passed; 0 failed; 1 ignored;"]:
            with self.assertRaises(GateFailure):
                smoke.test_result(result)

    def test_open_formats_cross_the_protocol_boundary(self):
        formats = set(smoke.fixtures())
        self.assertEqual(formats, set("docx odt txt md xlsx ods csv tsv pptx odp drawio odg fodg svg pdf xfdf".split()))
        with self.assertRaises(GateFailure):
            smoke.check_mcp(b'{"id":1,"result":{"isError":true}}\n', 1)
        with self.assertRaises(GateFailure):
            smoke.check_mcp(b"", 1)

    @unittest.skipUnless(sys.platform == "linux", "Linux wait4")
    def test_signal_error_timeout_and_caught_panic_are_failures(self):
        output, peak = smoke.launch([sys.executable, "-c", "print(7)"])
        self.assertEqual(output.strip(), b"7")
        self.assertGreater(peak, MIB)
        for code in ["raise SystemExit(1)", "import os, signal; os.kill(os.getpid(), signal.SIGTERM)",
                     "import time; time.sleep(10)", "import sys; print('thread panicked at', file=sys.stderr)"]:
            with self.assertRaises(GateFailure):
                smoke.launch([sys.executable, "-c", code], timeout=1)


if __name__ == "__main__":
    unittest.main()
