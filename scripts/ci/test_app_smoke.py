"""Fail closed on missing build products, unexecuted tests and failed child processes."""
import json
from pathlib import Path
import shlex
import subprocess
import sys
import unittest
from unittest.mock import Mock, patch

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

    def test_mcp_requires_initialization_and_every_call(self):
        hello = {"id": 0, "result": {"serverInfo": {"name": "maktab-agent"}}}
        result = {"id": 1, "result": {"isError": False, "content": [{"type": "text", "text": '{"data":[{}]}'}]}}
        def reply(*rows):
            return "\n".join(json.dumps(row) for row in rows).encode()
        smoke.check_mcp(reply(hello, result), 1)
        for output in (reply(result), reply(hello), reply(hello, result, result),
                       reply(hello, dict(result, id=2)),
                       reply(hello, {"id": 1, "result": {"isError": True}})):
            with self.assertRaises(GateFailure):
                smoke.check_mcp(output, 1)

    @unittest.skipUnless(sys.platform == "linux", "Linux wait4")
    def test_signal_error_timeout_and_caught_panic_are_failures(self):
        output, peak = smoke.launch([sys.executable, "-c", "print(7)"])
        self.assertEqual(output.strip(), b"7")
        self.assertGreater(peak, MIB)
        for code in ["raise SystemExit(1)", "import os, signal; os.kill(os.getpid(), signal.SIGTERM)",
                     "import time; time.sleep(10)", "import sys; print('thread panicked at', file=sys.stderr)"]:
            with self.assertRaises(GateFailure):
                smoke.launch([sys.executable, "-c", code], timeout=1)


class DesktopSmoke(unittest.TestCase):
    def setUp(self):
        self.child = Mock(pid=41, returncode=None)
        self.wm = Mock()
        self.wm.poll.return_value = None
        self.os = self.enterContext(patch("app_smoke.os"))
        self.os.wait4.return_value = (0, 0, None)
        self.clock = self.enterContext(patch("app_smoke.time"))
        self.clock.monotonic.return_value = 0
        self.run = self.enterContext(patch("app_smoke.subprocess.run"))

    def test_launch_waits_for_openbox_startup_marker(self):
        popen = self.enterContext(patch("app_smoke.subprocess.Popen"))
        popen.return_value.__enter__.return_value = self.wm
        launch = self.enterContext(patch("app_smoke.launch", return_value=(b"", 2 * MIB)))
        self.enterContext(patch("app_smoke.measurement"))

        def mark_ready(_):
            launch.assert_not_called()
            command = popen.call_args.args[0]
            program, marker = shlex.split(command[command.index("--startup") + 1])
            self.assertEqual(program, "touch")
            Path(marker).touch()

        self.clock.sleep.side_effect = mark_ready
        smoke.desktop_smoke("hub", "Debug")
        self.clock.sleep.assert_called_once_with(0.1)
        launch.assert_called_once_with(["hub"], wm=self.wm, timeout=30)

    def test_exit_during_enumeration_takes_precedence_even_for_clean_exit(self):
        self.run.return_value = subprocess.CompletedProcess([], 1, b"", b"canary")
        for code in (0, 17, -11):
            self.child.returncode = None
            self.os.wait4.side_effect = [(0, 0, None), (41, 123, Mock())]
            self.os.waitstatus_to_exitcode.return_value = code
            with self.assertRaisesRegex(GateFailure, f"Hub exited before close .*code {code},"):
                smoke.close_hub(self.child, self.wm)
            self.assertEqual(self.child.returncode, code)
        self.clock.sleep.assert_not_called()

    def test_openbox_exit_stops_window_discovery(self):
        self.wm.poll.return_value = -15
        with self.assertRaisesRegex(GateFailure, "Openbox exited .*code -15"):
            smoke.close_hub(self.child, self.wm)
        self.run.assert_not_called()

    def test_enumeration_errors_are_sanitized(self):
        for result, reason in [
            (subprocess.CompletedProcess([], 2, b"0x01 0 41 canary", b"canary"), "failed .*code 2"),
            (subprocess.TimeoutExpired("canary", 5), "timed out"),
            (subprocess.CompletedProcess([], 0, b"canary"), "invalid wmctrl"),
        ]:
            self.run.side_effect = [result]
            with self.assertRaisesRegex(GateFailure, reason) as error:
                smoke.close_hub(self.child, self.wm)
            self.assertNotIn("canary", str(error.exception))
        self.clock.sleep.assert_not_called()

    def test_unrelated_window_does_not_satisfy_deadline(self):
        self.clock.monotonic.side_effect = [0, 0, 30, 30]
        self.run.return_value = subprocess.CompletedProcess([], 0, b"0x01 0 141 host canary 41")
        with self.assertRaisesRegex(GateFailure, "still running but no window") as error:
            smoke.close_hub(self.child, self.wm)
        self.assertNotIn("canary", str(error.exception))
        self.run.assert_called_once_with(["wmctrl", "-lp"], capture_output=True, timeout=5)

    def test_close_only_owned_window_and_keep_wait4_peak(self):
        listing = b"0x01 0 141 host canary 41\n0x02 0 41 host canary"
        self.run.side_effect = [subprocess.CompletedProcess([], 0, listing), subprocess.CompletedProcess([], 0)]
        self.os.wait4.side_effect = [(0, 0, None)] * 3 + [(41, 0, Mock(ru_maxrss=2048))]
        self.os.waitstatus_to_exitcode.return_value = 0
        with patch("app_smoke.subprocess.Popen", return_value=self.child):
            _, peak = smoke.launch(["hub"], wm=self.wm, timeout=30)
        self.run.assert_called_with(["wmctrl", "-ic", "0x02"], capture_output=True, timeout=5)
        self.child.poll.assert_not_called()
        self.child.wait.assert_not_called()
        self.child.kill.assert_not_called()
        self.assertEqual(peak, 2 * MIB)


if __name__ == "__main__":
    unittest.main()
