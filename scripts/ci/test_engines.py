"""How the web editors follow the releases of the apps, with real git and made-up answers from GitHub."""
import base64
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
from engines import APPS, CHECKS, OWNER, WORKFLOWS, Problem

REPO = Path(__file__).resolve().parents[2]
NEW, NEWER = "b" * 40, "c" * 40
# As in reality, no two apps have the same commit.
PINNED = {app: str(number) * 40 for number, app in enumerate(APPS)}
OLD, NOSOS = PINNED["Jadawel"], PINNED["Nosos"]


def manifest(commit: str = "") -> str:
    return "[dependencies]\n" + "".join(
        f'{app.lower()}-{part} = {{ git = "{OWNER}{app}", rev = "{commit or PINNED[app]}", default-features = false }}\n'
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
        (self.origin / "fetch.sh").write_text(f"nosos={NOSOS}\n", encoding="utf-8")
        (self.origin / WORKFLOWS).mkdir(parents=True)
        self.workflow(self.origin, NOSOS)
        self.commit(self.origin, "start", "person@example.com")
        subprocess.run(["git", "clone", "--quiet", self.origin, self.root], check=True)
        self.releases = {app: ("v0.1.1", PINNED[app], 0) for app in APPS}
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

    def workflow(self, where: Path, commit: str) -> None:
        text = f"with:\n  repository: Hamza-Labs-Core/Nosos\n  ref: {commit}\n  path: fonts\n"
        (where / WORKFLOWS / "web.yml").write_text(text, encoding="utf-8")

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
                                     headRefOid=self.tip(value("--head")), title=value("--title"),
                                     body=value("--body")))
            case ("pr", "edit"):
                self.prs[int(command[2]) - 1].update(title=value("--title"), body=value("--body"))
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
        self.assertEqual(self.pinned(self.BRANCH), self.pinned("main") | {"Jadawel": NEW})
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

    def test_other_files_move_along_and_the_lines_of_workflows_are_named(self):
        branch = "automation/engine-nosos"
        self.releases["Nosos"] = ("v0.1.2", NEW, 5)
        said = self.update("Nosos")
        self.assertEqual(self.git(self.origin, "show", f"{branch}:fetch.sh"), f"nosos={NEW}")
        self.assertEqual(self.git(self.origin, "diff", "--name-only", "main", branch).split(), ["Cargo.toml", "fetch.sh"])
        place = f"`{NEW}` in {WORKFLOWS}/web.yml line 3."
        self.assertIn(place, self.prs[0]["body"])
        self.assertIn("needs a change by hand", said)
        # Once a person has done it, nothing is asked any more.
        person = self.root.parent / "person"
        subprocess.run(["git", "clone", "--quiet", "--branch", branch, self.origin, person], check=True)
        self.workflow(person, NEW)
        self.commit(person, "fonts", "person@example.com")
        self.git(person, "push", "--quiet")
        self.assertNotIn("by hand", self.update("Nosos"))
        # The next release needs it again, on top of what the person did.
        self.releases["Nosos"] = ("v0.1.3", NEWER, 5)
        self.assertIn("needs a change by hand", self.update("Nosos"))
        self.assertIn(NEWER, self.prs[0]["body"])

    def test_a_check_that_did_not_start_is_started_by_the_next_run(self):
        self.releases["Jadawel"] = ("v0.1.2", NEW, 5)
        self.runs = False
        with self.assertRaises(Problem):
            self.update()
        self.runs = True
        self.update()
        self.assertEqual(len(self.started), len(CHECKS))


class Repository(unittest.TestCase):
    def test_the_version_is_found_wherever_an_app_keeps_it(self):
        def files(**there):
            def answer(app, path):
                name = path.removeprefix("contents/").split("?")[0]
                if name not in there["at"]:
                    raise Problem("404")
                return {"content": base64.b64encode(there["at"][name].encode()).decode()}
            return mock.patch.object(engines, "api", answer)
        bare, crate = "[workspace]\nmembers = []\n", '[package]\nversion = "0.1.7"\n'
        for at in [
            {"Cargo.toml": '[workspace.package]\nversion = "0.1.7"\n'},
            {"Cargo.toml": bare, "rosoom-core/Cargo.toml": crate},
            {"Cargo.toml": bare, "core/Cargo.toml": crate},
        ]:
            with files(at=at):
                self.assertEqual(engines.version_at("Rosoom", OLD), "0.1.7")
        with files(at={"Cargo.toml": bare}):
            self.assertEqual(engines.version_at("Rosoom", OLD), "version not known")

    def test_every_app_has_one_commit_and_two_are_refused(self):
        self.assertEqual(list(engines.pins()), APPS)
        with self.assertRaises(Problem):
            engines.pins([manifest(), manifest(NEW)])

    def test_every_place_that_names_a_pin_is_moved_or_named(self):
        """In a lockfile a new commit alone is not enough: the engine's own dependencies change too.
        In a workflow, `update` can only say which lines a person has to change."""
        for app, commit in engines.pins().items():
            found = engines.run("git", "grep", "-nF", commit, "--", "*Cargo.lock", WORKFLOWS, check=False).splitlines()
            places = [" line ".join(line.split(":")[:2]) for line in found]
            with self.subTest(app):
                self.assertEqual(sorted(places), sorted(engines.left(app, NEW, "HEAD")))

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
