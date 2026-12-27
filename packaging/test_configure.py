import os
import tempfile
import unittest
from pathlib import Path

from configure import APPS, configure


class Registrations(unittest.TestCase):
    def test_matrix(self):
        os.environ.update(MSIX_PUBLISHER="CN=Test & QA", MAKTAB_TEAM="TEST",
                          MAKTAB_PUBLIC_KEY="fixture", MAKTAB_FEED="example.invalid")
        for app, (_, _, ext, _, _) in APPS.items():
            for platform in ("windows", "macos", "linux"):
                for handler in (True, False):
                    with self.subTest(app=app, platform=platform, handler=handler), tempfile.TemporaryDirectory() as tmp:
                        root = Path(tmp)
                        if not ext and handler:
                            with self.assertRaises(ValueError):
                                configure(app, root, "1.0.0.1", handler, platform)
                            continue
                        configure(app, root, "1.0.0.1", handler, platform)
                        text = "".join(p.read_text(encoding="utf8") for p in root.iterdir())
                        self.assertNotIn("auth/callback", text)
                        self.assertNotIn("snapshot", text)
                        self.assertNotIn("%F", text)
                        self.assertNotIn("%U", text)
                        marker = {"windows": "windows.protocol", "macos": "CFBundleURLSchemes",
                                  "linux": "x-scheme-handler/maktab"}[platform]
                        self.assertEqual(marker in text, handler)
                        if platform == "linux":
                            self.assertEqual(text.count("--open-one %f"), int(bool(ext)))
                            self.assertEqual(text.count("--open-ref %u"), int(handler))


if __name__ == "__main__":
    unittest.main()
