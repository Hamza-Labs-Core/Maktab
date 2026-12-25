"""How the web editors follow the releases of the apps, with real git and made-up answers from GitHub."""
import contextlib
import io
import json
from pathlib import Path
import re
import subprocess
import tempfile
import unittest
from unittest import mock

import engines
from engines import APPS, BOT, CHECKS, OWNER, Problem

REPO = Path(__file__).resolve().parents[2]
OLD, NEW, NEWER = "a" * 40, "b" * 40, "c" * 40


def manifest(commit: str = OLD) -> str:
    return "[dependencies]\n" + "".join(
        f'{app.lower()}-{part} = {{ git = "{OWNER}{app}", rev = "{commit}", default-features = false }}\n'
        for app in APPS for part in ("core", "render")
    )


class Updates(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory(ignore_cleanup_errors=True)
        self.addCleanup(folder.cleanup)
        self.origin, self.root = Path(folder.name, "origin"), Path(folder.name, "clone")
        self.origin.mkdir()
        self.git(self.origin, "init", "--quiet", "--initial-branch=main")
        # The branches of the origin are pushed to and never worked on, except main.
        (self.origin / "Cargo.toml").write_text(manifest(), encoding="utf-8")
        self.commit(self.origin, "start", "person@example.com")
        subprocess.run(["git", "clone", "--quiet", self.origin, self.root], check=True)
        self.releases = {app: ("v0.1.1", OLD, 0) for app in APPS}
        self.prs, self.started, self.may_open, self.runs = [], [], True, True
        real = engines.run
        for name, value in dict(
            ROOT=self.root,
            released=lambda app, pinned: (*self.releases[app][:2], 0 if pinned == self.releases[app][1] else 5),
            run=lambda *c, check=True: self.gh(*c[1:]) if c[0] == "gh" else real(*c, check=check),
        ).items():
            patch = mock.patch.object(engines, name, value)
            patch.start()
            self.addCleanup(patch.stop)

    def git(self, where: Path, *command: str) -> str:
        return subprocess.run(["git", *command], cwd=where, check=True, text=True, capture_output=True).stdout.strip()

    def commit(self, where: Path, message: str, email: str) -> None:
        self.git(where, "add", "--all")
        self.git(where, "-c", "user.name=x", "-c", f"user.email={email}", "commit", "--quiet", "-m", message)

    def tip(self, branch: str) -> str:
        return self.git(self.origin, "rev-parse", branch)

    def gh(self, *command: str) -> str:
        value = lambda flag: command[command.index(flag) + 1]
        match command[:2]:
            case ("pr", "list"):
                wanted = value("--state")
                return json.dumps([p for p in self.prs if p["branch"] == value("--head") and p["state"] == wanted])
            case ("pr", "create"):
                if not self.may_open:
                    raise Problem("GitHub Actions is not permitted to create or approve pull requests (createPullRequest)")
                self.prs.append(dict(number=len(self.prs) + 1, state="open", branch=value("--head"),
                                     headRefOid=self.tip(value("--head")), title=value("--title")))
            case ("pr", "edit"):
                self.prs[int(command[2]) - 1].update(title=value("--title"))
            case ("run", "list"):
                return json.dumps([1 for s in self.started if s == (value("--workflow"), value("--commit"))])
            case ("workflow", "run"):
                if not self.runs:
                    raise Problem("no answer")
                self.started.append((command[2], self.tip(value("--ref"))))
        return ""

    def update(self, app: str = "Jadawel") -> str:
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            engines.update(app)
        for pr in self.prs:
            if pr["state"] == "open":
                pr["headRefOid"] = self.tip(pr["branch"])
        return out.getvalue()

    def pinned(self, branch: str) -> dict[str, str]:
        return engines.pins([self.git(self.origin, "show", f"{branch}:Cargo.toml")])

    BRANCH = "automation/engine-jadawel"

    def test_a_release_moves_only_its_own_app_and_starts_every_check(self):
        self.releases["Jadawel"] = ("v0.1.2", NEW, 5)
        self.update()
        self.assertEqual(self.pinned(self.BRANCH), {app: NEW if app == "Jadawel" else OLD for app in APPS})
        self.assertEqual(self.pinned("main")["Jadawel"], OLD)
        self.assertEqual([p["title"] for p in self.prs], ["Use the Jadawel 0.1.2 engine on the web"])
        self.assertEqual(self.started, [(check, self.tip(self.BRANCH)) for check in CHECKS])

    def test_nothing_happens_without_a_newer_release_or_twice_for_one(self):
        self.update()
        self.assertEqual((self.prs, self.started), ([], []))
        self.releases["Jadawel"] = ("v0.1.2", NEW, 5)
        self.update()
        before = self.tip(self.BRANCH)
        self.update()
        self.assertEqual((self.tip(self.BRANCH), len(self.prs), len(self.started)), (before, 1, len(CHECKS)))

    def test_a_newer_release_uses_the_same_pull_request(self):
        for release in [("v0.1.2", NEW, 5), ("v0.1.3", NEWER, 5)]:
            self.releases["Jadawel"] = release
            self.update()
        self.assertEqual([p["title"] for p in self.prs], ["Use the Jadawel 0.1.3 engine on the web"])
        self.assertEqual(self.pinned(self.BRANCH)["Jadawel"], NEWER)
        self.assertEqual(self.git(self.origin, "rev-list", "--count", f"main..{self.BRANCH}"), "1")

    def test_what_a_person_added_stays(self):
        self.releases["Jadawel"] = ("v0.1.2", NEW, 5)
        self.update()
        person = self.root.parent / "person"
        subprocess.run(["git", "clone", "--quiet", "--branch", self.BRANCH, self.origin, person], check=True)
        (person / "adapter.rs").write_text("fixed", encoding="utf-8")
        self.commit(person, "adapt", "person@example.com")
        self.git(person, "push", "--quiet")
        self.releases["Jadawel"] = ("v0.1.3", NEWER, 5)
        self.update()
        self.assertEqual(self.git(self.origin, "show", f"{self.BRANCH}:adapter.rs"), "fixed")
        self.assertEqual(self.pinned(self.BRANCH)["Jadawel"], NEWER)
        # Merged: the next release starts from main again.
        self.prs[0]["state"] = "merged"
        self.releases["Jadawel"] = ("v0.1.4", "d" * 40, 5)
        self.update()
        self.assertEqual(self.git(self.origin, "rev-list", "--count", f"main..{self.BRANCH}"), "1")
        self.assertEqual(len(self.prs), 2)

    def test_a_pull_request_that_was_closed_is_not_opened_again_for_the_same_release(self):
        self.releases["Jadawel"] = ("v0.1.2", NEW, 5)
        self.update()
        self.prs[0]["state"] = "closed"
        self.update()
        self.assertEqual(len(self.prs), 1)
        self.releases["Jadawel"] = ("v0.1.3", NEWER, 5)
        self.update()
        self.assertEqual(len(self.prs), 2)

    def test_the_branch_is_ready_when_the_pull_request_may_not_be_opened(self):
        self.may_open = False
        self.releases["Jadawel"] = ("v0.1.2", NEW, 5)
        said = self.update()
        self.assertIn("::warning", said)
        self.assertIn(f"compare/main...{self.BRANCH}", said)
        self.assertEqual(len(self.started), len(CHECKS))
        self.may_open = True
        self.update()
        self.assertEqual(len(self.prs), 1)

    def test_a_check_that_did_not_start_is_started_by_the_next_run(self):
        self.releases["Jadawel"] = ("v0.1.2", NEW, 5)
        self.runs = False
        with self.assertRaises(Problem):
            self.update()
        self.runs = True
        self.update()
        self.assertEqual(len(self.started), len(CHECKS))


class Repository(unittest.TestCase):
    def test_every_app_has_one_commit_and_two_are_refused(self):
        self.assertEqual(list(engines.pins()), APPS)
        with self.assertRaises(Problem):
            engines.pins([manifest(), manifest(NEW)])

    def test_the_pins_are_in_no_other_file(self):
        """`update` moves Cargo.toml only. A copy in a lockfile or a workflow would stay behind,
        and GITHUB_TOKEN may not change workflows."""
        commits = "|".join(engines.pins().values())
        found = subprocess.run(["git", "grep", "-lE", commits], cwd=REPO, text=True, capture_output=True).stdout.split()
        self.assertEqual([f for f in found if Path(f).name != "Cargo.toml"], [])

    def test_every_check_of_a_pull_request_can_be_started(self):
        """A new workflow that checks all pull requests must be in CHECKS, or be named here."""
        others = {"engines.yml"}
        for path in sorted((REPO / ".github/workflows").glob("*.yml")):
            on = re.search(r"^on:\n(.*?)^\S", path.read_text(encoding="utf-8"), re.S | re.M)[1]
            for_all = re.search(r"^  pull_request:\n(?!    )", on, re.M)
            with self.subTest(path.name):
                self.assertEqual(bool(for_all) and path.name not in others, path.name in CHECKS)
                if path.name in CHECKS:
                    self.assertRegex(on, r"(?m)^  workflow_dispatch:")

    def test_a_newer_release_is_only_a_warning(self):
        answers = lambda app, path: {"content": "W3dvcmtzcGFjZS5wYWNrYWdlXQp2ZXJzaW9uID0gIjAuMS42Igo="}
        for ahead, words in [((lambda *a: ("v0.1.9", NEW, 7)), "7 commits behind"), (mock.Mock(side_effect=Problem("no answer")), "not known")]:
            out = io.StringIO()
            with mock.patch.object(engines, "api", answers), mock.patch.object(engines, "released", ahead), \
                    mock.patch.dict("os.environ"), contextlib.redirect_stdout(out):
                engines.os.environ.pop("GITHUB_STEP_SUMMARY", None)
                engines.report()
            self.assertEqual(out.getvalue().count(words), len(APPS))
            self.assertIn("0.1.6", out.getvalue())
            self.assertIn("::warning", out.getvalue())


if __name__ == "__main__":
    unittest.main()
