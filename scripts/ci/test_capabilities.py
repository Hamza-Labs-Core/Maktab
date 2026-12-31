"""The manifest of what each platform can do, held to the sources that decide it."""
import copy
import json
import unittest

from capabilities import MANIFEST, PLATFORMS, SOURCES, problems, read


class CapabilityTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.manifest = json.loads(MANIFEST.read_text(encoding="utf-8"))
        cls.texts = read()

    def changed(self, source, old, new, count=1):
        texts = dict(self.texts)
        self.assertIn(old, texts[source], "the test changed nothing")
        texts[source] = texts[source].replace(old, new, count)
        return problems(self.manifest, texts)

    def test_the_manifest_is_true(self):
        self.assertEqual(problems(self.manifest, self.texts), [])

    def test_every_app_is_on_every_platform(self):
        self.assertEqual(sorted(self.manifest["apps"]), ["Jadawel", "Nosos", "Rosoom", "Shara2e7", "Wathaeq"])
        for name, app in self.manifest["apps"].items():
            self.assertEqual(sorted(app["platforms"]), sorted(PLATFORMS), name)

    def test_the_manifest_holds_no_second_copy_of_a_pin(self):
        self.assertNotRegex(MANIFEST.read_text(encoding="utf-8"), r"[0-9a-f]{40}|v\d+\.\d+")

    def test_engines_that_drift_apart_are_named(self):
        pin = next(line for line in self.texts["mobile"].splitlines() if line.startswith("rosoom-core"))
        commit = pin.split('rev = "')[1][:40]
        for new in ("0" * 40,):
            found = self.changed("mobile", commit, new, count=-1)
            self.assertEqual(len(found), 1, found)
            self.assertIn("Rosoom", found[0])

    def test_one_crate_of_an_engine_at_another_commit_is_named(self):
        pin = next(line for line in self.texts["web"].splitlines() if line.startswith("nosos-text"))
        moved = pin.replace(pin.split('rev = "')[1][:40], "1" * 40)
        self.assertTrue(any("Nosos" in p for p in self.changed("web", pin, moved)))

    def test_a_missing_crate_and_extra_features_are_named(self):
        pin = next(line for line in self.texts["mobile"].splitlines() if line.startswith("jadawel-render"))
        self.assertTrue(any("jadawel-render" in p for p in self.changed("mobile", pin, "")))
        more = pin.replace("default-features = false", "default-features = true")
        self.assertTrue(any("jadawel-render" in p for p in self.changed("mobile", pin, more)))

    def test_formats_follow_the_shared_list(self):
        self.assertTrue(any("vsdx" in p for p in self.changed("formats", 'Self::Vsdx => "vsdx"', 'Self::Vsdx => "vdx"', count=-1)))
        manifest = copy.deepcopy(self.manifest)
        manifest["apps"]["Nosos"]["formats"].remove("odt")
        self.assertTrue(any("odt" in p for p in problems(manifest, self.texts)))

    def test_exports_follow_the_code(self):
        self.assertTrue(any("odp" in p and "mobile" in p for p in self.changed("mobile_exports", "F::Odp,", "")))
        self.assertTrue(any("odp" in p and "live" in p for p in self.changed("live_exports", 'shara2e7:["odp"]', "shara2e7:[]")))

    def test_what_each_app_makes_is_held_to_its_engine(self):
        found = self.changed("formats", "Self::Rosoom => LocalFormat::MaktabDiagram", "Self::Rosoom => LocalFormat::Drawio")
        self.assertEqual(found, ["Rosoom makes new documents as drawio and not mktb"])
        found = self.changed("formats", "            Self::Nosos => LocalFormat::Docx,\n", "")
        self.assertEqual(len(found), 1)
        self.assertIn("Nosos", found[0])

    def test_an_export_of_one_app_does_not_stand_in_for_another(self):
        manifest = copy.deepcopy(self.manifest)
        manifest["apps"]["Nosos"]["mobile_exports"].append("odp")
        manifest["apps"]["Shara2e7"]["mobile_exports"].remove("odp")
        found = problems(manifest, self.texts)
        self.assertEqual(len(found), 2)
        self.assertTrue(any("Nosos" in p and "odp" in p for p in found))
        self.assertTrue(any("Shara2e7" in p and "odp" in p for p in found))
        # An engine that opens another one's format takes the exports along.
        moved = self.changed("formats", "Self::Pptx | Self::Odp => WebEngine::Shara2e7", "Self::Pptx => WebEngine::Shara2e7")
        self.assertNotEqual(moved, [])

    def test_an_engine_that_the_manifest_does_not_know_is_named(self):
        for old, new in (("export const formats={", 'export const formats={taqweem:["ics"],'),
                         ("export const nativeFormats={", 'export const nativeFormats={taqweem:"ics",')):
            found = self.changed("live_exports", old, new)
            self.assertEqual(len(found), 1, found)
            self.assertIn("taqweem", found[0])

    def test_desktop_apps_and_downloads(self):
        self.assertTrue(any("Wathaeq" in p for p in self.changed("desktop", "    AppType::Wathaeq,\n", "")))
        downloads = json.loads(self.texts["downloads"])
        del downloads["apps"]["Jadawel"]["files"]["macos"]
        found = problems(self.manifest, {**self.texts, "downloads": json.dumps(downloads)})
        self.assertEqual(len(found), 1)
        self.assertRegex(found[0], "Jadawel.*macos")

    def test_a_source_that_cannot_be_read_is_a_problem_and_not_a_pass(self):
        for source in SOURCES:
            with self.subTest(source=source):
                self.assertNotEqual(problems(self.manifest, {**self.texts, source: ""}), [])


if __name__ == "__main__":
    unittest.main()
