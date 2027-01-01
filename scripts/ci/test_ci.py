"""Guard CI cache writes, build profiles and package licensing."""
import json
import re
import tomllib
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


def workflow(name):
    return (ROOT / f".github/workflows/{name}.yml").read_text(encoding="utf-8")


class PackageLicenseTests(unittest.TestCase):
    def test_maktab_packages(self):
        # Consumers like Jadawel check even unpublished crates pulled from Git.
        workspace = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))["workspace"]
        self.assertEqual(workspace["package"]["license"], "MPL-2.0")
        for directory in workspace["members"] + workspace["exclude"]:
            with self.subTest(package=directory):
                path = ROOT / directory / "Cargo.toml"
                package = tomllib.loads(path.read_text(encoding="utf-8"))["package"]
                expected = {"workspace": True} if directory in workspace["members"] else "MPL-2.0"
                self.assertEqual(package.get("license"), expected)
        for path in (ROOT / "workers").glob("*/package.json"):
            with self.subTest(package=path.parent.name):
                package = json.loads(path.read_text(encoding="utf-8"))
                self.assertEqual(package.get("license"), "MPL-2.0")


class WorkflowTests(unittest.TestCase):
    def test_dev_dependencies(self):
        profile = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))["profile"]
        self.assertEqual(profile["dev"], {"package": {"*": {"opt-level": 2}}})

    def check_debug(self, header):
        for key in ("PROFILE_DEV_DEBUG", "PROFILE_TEST_DEBUG", "INCREMENTAL"):
            self.assertIn(f'CARGO_{key}: "0"', header)

    def check_cache(self, job):
        caches = [s for s in job.split("\n      - ") if "Swatinem/rust-cache@" in s]
        self.assertEqual(len(caches), 1)
        self.assertRegex(caches[0], r"rust-cache@[a-f0-9]{40}\b")
        self.assertIn("save-if: ${{ github.ref == 'refs/heads/main' }}", caches[0])

    def test_release_flags_are_step_local(self):
        ci = workflow("ci")
        step = next(s for s in ci.split("\n      - ") if "app_smoke.py release" in s)
        for key, value in (("LTO", "false"), ("CODEGEN_UNITS", "16"), ("OPT_LEVEL", "2")):
            self.assertIn(f'CARGO_PROFILE_RELEASE_{key}: "{value}"', step)
        self.assertEqual(ci.count("CARGO_PROFILE_RELEASE_"), 3)

    def test_offline_checks_run(self):
        self.assertIn("      - run: python3 scripts/ci/test_capabilities.py\n", workflow("ci"))
        smoke = workflow("office").split("\n  smoke:\n")[1].split("\n  measure:\n")[0]
        self.assertIn("      - run: python3 -m unittest test_roundtrip test_calc\n", smoke + "\n")
        self.assertIn("node scripts/db/migrate-neon.mjs --check-sql", workflow("edge"))

    def test_regional_archives_come_from_main(self):
        jobs = re.split(r"\n(?=  [\w-]+:\n)", workflow("web").split("\njobs:\n")[1])
        kept = [job for job in jobs if "name: maktab-web-" in job]
        self.assertEqual(len(kept), 1)
        self.assertIn("    if: github.event_name == 'push' && github.ref == 'refs/heads/main' && ", kept[0])
        for gate in ("wasm-shell-budget", "regional-editor", "edge-tests"):
            self.assertIn(f"      - {gate}\n", kept[0])
        for forbidden in ("secrets.", "environment:", "permissions:"):
            self.assertNotIn(forbidden, kept[0])
        # Only hosts whose editor was opened in a browser, and never the preview.
        hosts = re.findall(r"name: maktab-web-(\S+)", kept[0])
        self.assertEqual(hosts, ["eu.maktab.qa.hamzalabs.dev", "us.maktab.qa.hamzalabs.dev"])

    def test_rust_jobs(self):
        for name in ("ci", "web", "mobile", "edge"):
            header, jobs = workflow(name).split("\njobs:\n")
            for job in re.split(r"\n(?=  [\w-]+:\n)", jobs):
                if "uses: dtolnay/rust-toolchain@" not in job:
                    continue
                with self.subTest(job=job.splitlines()[0]):
                    self.check_cache(job)
                    self.assertRegex(job, r"shared-key: \S+")
                    if name in ("web", "edge") or job.startswith(("  test-", "  postgres-18-")):
                        self.check_debug(header + job.split("    steps:")[0])
                    if "wasm-bindgen-cli" in job:
                        self.assertIn("path: ~/.cargo/bin/wasm-bindgen", job)
                        self.assertRegex(job, r"key: .*steps\.bindgen\.outputs\.version")
                        self.assertIn("if: steps.bindgen-cache.outputs.cache-hit != 'true'", job)


if __name__ == "__main__":
    unittest.main()
