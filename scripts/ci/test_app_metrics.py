"""Regression cases for crash, measurement and coverage gates. No device required."""
import contextlib
import io
import os
import json
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import app_metrics as checks


class AppMetrics(unittest.TestCase):
    def test_memory_boundaries_use_bytes_before_rounding(self):
        for low in [0, 1024**2]:
            for value in [low, -1, 180 * 1024**2 + 1]:
                with self.assertRaises(checks.GateFailure):
                    checks.memory(value, 180, low)
            checks.memory(low + 1, 180, low)
            checks.memory(180 * 1024**2, 180, low)

    def test_pss_is_the_app_total_not_rss_swap_or_a_subtotal(self):
        for label in ["TOTAL", "TOTAL PSS"]:
            raw = f"TOTAL: 2\nApp Summary\nJava Heap: 90\n   {label}: 184320   TOTAL RSS: 888888\n"
            self.assertEqual(checks.android_pss(raw), 180 * 1024**2)
        for raw in ["", "TOTAL: 20", "App Summary\nTOTAL RSS: 200", "App Summary\nTOTAL PSS: 4.2",
                    "App Summary\nTOTAL: 42\nTOTAL: 8"]:
            with self.assertRaises(checks.GateFailure):
                checks.android_pss(raw)

    def test_native_java_and_anr_markers_are_fatal_and_redacted(self):
        for marker in ["FATAL EXCEPTION", "Fatal signal 11", "SIGSEGV", "SIGABRT",
                       "ANR in dev.hamzalabs.maktab", "ANR in dev.hamzalabs.maktab:viewer"]:
            captured = io.StringIO()
            with self.assertRaises(checks.GateFailure):
                checks.android_crashes("canary " + marker + " canary", captured)
            self.assertTrue(captured.getvalue())
            self.assertNotIn("canary", captured.getvalue())
        checks.android_crashes("ANR in unrelated.app", io.StringIO())

    def test_android_summary_includes_both_modes_and_rejects_one_extra_kib(self):
        with tempfile.TemporaryDirectory() as folder, contextlib.redirect_stdout(io.StringIO()):
            summary = Path(folder) / "summary"
            with patch.dict(os.environ, GITHUB_STEP_SUMMARY=str(summary)):
                for mode in ("Debug", "Release"):
                    for label in checks.ANDROID_SAMPLES:
                        with patch("sys.stdin", io.StringIO("App Summary\nTOTAL PSS: 184320\n")):
                            checks.main("android-pss", mode, label)
                table = summary.read_text()
                self.assertEqual(table.count("| Debug |"), 5)
                self.assertEqual(table.count("| Release |"), 5)
                self.assertEqual(table.count("| 180.00 | 180 |"), 10)
                with patch("sys.stdin", io.StringIO("App Summary\nTOTAL: 184321\n")):
                    with self.assertRaises(checks.GateFailure):
                        checks.main("android-pss", "Debug", "Sales")

    def test_only_new_or_replaced_app_crash_reports_fail(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            report = root / "Maktab-1.ips"
            report.touch()
            before = checks.reports([root])
            (root / "Other.ips").touch()
            (root / "Maktab.log").touch()
            self.assertEqual(before, checks.reports([root]))
            report.write_text("changed")
            self.assertNotEqual(before, checks.reports([root]))
            nested = root / "Retired"
            nested.mkdir()
            (nested / "MaktabShareExtension-2.crash").touch()
            self.assertEqual(len(checks.reports([root])), 2)

    def test_simulator_requires_exactly_one_measurement_per_sample_and_language(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            manifest = root / "manifest.json"
            items = [{"suggestedHumanReadableName": f"memory-{ext}-{lang}-12345678_0_id.txt"}
                     for ext in ("docx", "xlsx", "pptx", "pdf", "drawio") for lang in ("en", "ar")]
            def read(rows):
                manifest.write_text(json.dumps([{"attachments": rows}]))
                return checks.ios_measurements(root)
            measured = read(items)
            self.assertEqual(len(measured), 10)
            self.assertEqual(measured[("pdf", "ar")], 12345678)
            for rows in [[], items[:-1], items + items[:1]]:
                with self.assertRaises(checks.GateFailure):
                    read(rows)


if __name__ == "__main__":
    unittest.main()
