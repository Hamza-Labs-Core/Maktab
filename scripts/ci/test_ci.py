"""Guard CI cache writes and build profiles."""
import re
import tomllib
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


def workflow(name):
    return (ROOT / f".github/workflows/{name}.yml").read_text(encoding="utf-8")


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
