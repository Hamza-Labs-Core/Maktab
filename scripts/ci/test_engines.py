"""How the web editors follow the releases of the apps, with real git and made-up answers from GitHub."""
import base64
import contextlib
import io
import json
from pathlib import Path
import re
import subprocess
import tempfile
import time
import unittest
from unittest import mock

import engines
from engines import APPS, BOT, CHECKS, DAY, OWNER, STOP, Problem

REPO = Path(__file__).resolve().parents[2]
NEW, NEWER, NEWEST = "b" * 40, "c" * 40, "d" * 40
# As in reality, no two apps have the same commit.
PINNED = {app: str(number) * 40 for number, app in enumerate(APPS)}
OLD, NOSOS = PINNED["Jadawel"], PINNED["Nosos"]
ORDER = [NEW, NEWER, NEWEST]


def manifest(commit: str = "") -> str:
    return "[dependencies]\n" + "# Between two apps.\n".join(
        "".join(
            f'{app.lower()}-{part} = {{ git = "{OWNER}{app}", rev = "{commit or PINNED[app]}", default-features = false }}\n'
            for part in ("core", "render")
        )
        for app in APPS
    )


def way(app: str, base: str, head: str) -> tuple[str, int]:
    """The commits of an app, oldest first: the one that main uses, then the releases."""
    by = ([PINNED[app]] + ORDER).index(head) - ([PINNED[app]] + ORDER).index(base)
    return ("ahead" if by > 0 else "behind" if by else "identical"), max(by, 0)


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
        self.commit(self.origin, "start", "person@example.com")
        subprocess.run(["git", "clone", "--quiet", self.origin, self.root], check=True)
        self.releases = {app: ("v0.1.1", PINNED[app]) for app in APPS}
        self.prs, self.started, self.may_open, self.runs, self.later = [], [], True, True, 0
        real = engines.run
        for name, value in dict(
            ROOT=self.root,
            released=lambda app, pinned: (*self.releases[app], way(app, pinned, self.releases[app][1])[1]),
            way=way,
            now=lambda: time.time() + self.later,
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
                                     isDraft=False, isCrossRepository=False,
                                     headRefOid=self.tip(value("--head")), title=value("--title"),
                                     body=value("--body")))
            case ("pr", "edit"):
                self.prs[int(command[2]) - 1].update(title=value("--title"), body=value("--body"))
            case ("pr", "close"):
                self.prs[int(command[2]) - 1].update(state="closed", note=value("--comment"))
            case ("pr", "ready"):
                self.prs[int(command[2]) - 1].update(isDraft="--undo" in command)
            case ("run", "list"):
                return json.dumps([1 for s in self.started if s == (value("--workflow"), value("--commit"))])
            case ("workflow", "run"):
                if not self.runs:
                    raise Problem("no answer")
                self.started.append((command[2], self.tip(value("--ref"))))
        return ""

    def update(self, app: str = "Jadawel", at_once: bool = False, days: float = 1) -> str:
        """`days` after the last time."""
        self.later += days * DAY + 1
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            engines.update(app, at_once)
        for pr in self.prs:
            if pr["state"] == "open":
                pr["headRefOid"] = self.tip(pr["branch"])
        return out.getvalue()

    def person(self) -> Path:
        """A clone of the branch, for what people do to it."""
        self.people = getattr(self, "people", 0) + 1
        folder = self.root.parent / f"person{self.people}"
        subprocess.run(["git", "clone", "--quiet", "--branch", self.BRANCH, self.origin, folder], check=True)
        return folder

    def pinned(self, branch: str) -> dict[str, str]:
        return engines.pins([self.git(self.origin, "show", f"{branch}:Cargo.toml")])

    BRANCH = "automation/engine-jadawel"

    def test_a_release_moves_only_its_own_app_and_starts_every_check(self):
        self.releases["Jadawel"] = ("v0.1.2", NEW)
        self.update()
        self.assertEqual(self.pinned(self.BRANCH), self.pinned("main") | {"Jadawel": NEW})
        self.assertEqual(self.pinned("main")["Jadawel"], OLD)
        self.assertEqual([p["title"] for p in self.prs], ["Use the Jadawel 0.1.2 engine on the web"])
        self.assertEqual(self.started, [(check, self.tip(self.BRANCH)) for check in CHECKS])

    def test_nothing_happens_without_a_newer_release_or_twice_for_one(self):
        self.update()
        self.assertEqual((self.prs, self.started), ([], []))
        self.releases["Jadawel"] = ("v0.1.2", NEW)
        self.update()
        before = self.tip(self.BRANCH)
        self.update()
        self.assertEqual((self.tip(self.BRANCH), len(self.prs), len(self.started)), (before, 1, len(CHECKS)))

    def test_a_newer_release_uses_the_same_pull_request(self):
        for release in [("v0.1.2", NEW), ("v0.1.3", NEWER)]:
            self.releases["Jadawel"] = release
            self.update()
        self.assertEqual([p["title"] for p in self.prs], ["Use the Jadawel 0.1.3 engine on the web"])
        self.assertEqual(self.pinned(self.BRANCH)["Jadawel"], NEWER)
        self.assertEqual(self.git(self.origin, "rev-list", "--count", f"main..{self.BRANCH}"), "1")

    def test_what_a_person_added_stays(self):
        self.releases["Jadawel"] = ("v0.1.2", NEW)
        self.update()
        person = self.person()
        (person / "adapter.rs").write_text("fixed", encoding="utf-8")
        self.commit(person, "adapt", "person@example.com")
        self.git(person, "push", "--quiet")
        self.releases["Jadawel"] = ("v0.1.3", NEWER)
        self.update()
        self.assertEqual(self.git(self.origin, "show", f"{self.BRANCH}:adapter.rs"), "fixed")
        self.assertEqual(self.pinned(self.BRANCH)["Jadawel"], NEWER)
        # Merged: the next release starts from main again.
        self.prs[0]["state"] = "merged"
        self.releases["Jadawel"] = ("v0.1.4", NEWEST)
        self.update()
        self.assertEqual(self.git(self.origin, "rev-list", "--count", f"main..{self.BRANCH}"), "1")
        self.assertEqual(len(self.prs), 2)

    def test_a_pull_request_that_was_closed_is_not_opened_again_for_the_same_release(self):
        self.releases["Jadawel"] = ("v0.1.2", NEW)
        self.update()
        self.prs[0]["state"] = "closed"
        self.update()
        self.assertEqual(len(self.prs), 1)
        self.releases["Jadawel"] = ("v0.1.3", NEWER)
        self.update()
        self.assertEqual(len(self.prs), 2)

    def test_the_branch_is_ready_when_the_pull_request_may_not_be_opened(self):
        self.may_open = False
        self.releases["Jadawel"] = ("v0.1.2", NEW)
        said = self.update()
        self.assertIn("::warning", said)
        self.assertIn(f"compare/main...{self.BRANCH}", said)
        self.assertEqual(len(self.started), len(CHECKS))
        self.may_open = True
        self.update()
        self.assertEqual(len(self.prs), 1)

    def test_other_files_that_name_the_commit_move_along(self):
        self.releases["Nosos"] = ("v0.1.2", NEW)
        self.update("Nosos")
        branch = "automation/engine-nosos"
        self.assertEqual(self.git(self.origin, "show", f"{branch}:fetch.sh"), f"nosos={NEW}")
        self.assertEqual(self.git(self.origin, "diff", "--name-only", "main", branch).split(), ["Cargo.toml", "fetch.sh"])

    def test_the_pull_request_of_a_fork_is_left_alone(self):
        for state in ("open", "closed", "merged"):
            self.prs = [dict(number=1, state=state, branch=self.BRANCH, headRefOid=NEW, title="Mine", body="Mine",
                             isDraft=False, isCrossRepository=True)]
            before = dict(self.prs[0])
            self.releases["Jadawel"] = ("v0.1.2", NEW)
            self.update()
            self.releases["Jadawel"] = ("v0.1.3", NEWER)
            self.update()
            with self.subTest(state):
                self.assertEqual({**self.prs[0], "headRefOid": NEW}, before)
                self.assertEqual([p["title"] for p in self.prs[1:]], ["Use the Jadawel 0.1.3 engine on the web"])
            self.git(self.origin, "branch", "-D", self.BRANCH)

    def test_what_a_person_amended_stays(self):
        self.releases["Jadawel"] = ("v0.1.2", NEW)
        self.update()
        person = self.person()
        (person / "adapter.rs").write_text("fixed", encoding="utf-8")
        self.git(person, "add", "--all")
        self.git(person, "-c", "user.name=x", "-c", "user.email=person@example.com", "commit", "--quiet", "--amend", "--no-edit")
        self.git(person, "push", "--quiet", "--force")
        self.assertEqual(self.git(person, "log", "-1", "--format=%ae"), BOT)
        self.releases["Jadawel"] = ("v0.1.3", NEWER)
        self.update()
        self.assertEqual(self.git(self.origin, "show", f"{self.BRANCH}:adapter.rs"), "fixed")
        self.assertEqual(self.pinned(self.BRANCH)["Jadawel"], NEWER)

    def test_the_text_is_put_right_after_a_run_that_failed(self):
        self.releases["Jadawel"] = ("v0.1.2", NEW)
        self.update()
        self.releases["Jadawel"] = ("v0.1.3", NEWER)
        self.runs = False
        with self.assertRaises(Problem):
            self.update()
        self.assertIn("0.1.2", self.prs[0]["title"])
        self.runs = True
        self.update(days=0)
        self.assertIn("0.1.3", self.prs[0]["title"])
        self.assertIn(NEWER, self.prs[0]["body"])
        self.assertEqual(self.started[-1], (CHECKS[-1], self.tip(self.BRANCH)))

    def test_it_moves_once_a_day_and_at_once_when_asked(self):
        self.releases["Jadawel"] = ("v0.1.2", NEW)
        self.update()
        first, checks = self.tip(self.BRANCH), list(self.started)
        self.releases["Jadawel"] = ("v0.1.3", NEWER)
        for _ in range(3):
            self.assertIn("once a day", self.update(days=0.3))
        self.assertEqual((self.tip(self.BRANCH), self.started), (first, checks))
        self.assertIn("0.1.2", self.prs[0]["title"])
        self.assertNotIn(NEWER, self.prs[0]["body"])
        self.update(days=0.3)
        self.assertEqual(self.pinned(self.BRANCH)["Jadawel"], NEWER)
        self.releases["Jadawel"] = ("v0.1.4", NEWEST)
        self.update(days=0, at_once=True)
        self.assertEqual(self.pinned(self.BRANCH)["Jadawel"], NEWEST)
        self.assertIn("0.1.4", self.prs[0]["title"])

    def test_a_withdrawn_release_is_marked_until_there_is_a_newer_one(self):
        self.releases["Jadawel"] = ("v0.1.3", NEWER)
        self.update()
        before = dict(self.prs[0])
        for left in [("v0.1.2", NEW), ("v0.1.1", OLD)]:
            self.releases["Jadawel"] = left
            self.assertIn("Do not merge", self.update())
            self.update()
            pr = self.prs[0]
            self.assertEqual((pr["title"], pr["isDraft"]), (STOP + before["title"], True))
            self.assertEqual(pr["body"].count("Do not merge"), 1)
            self.assertEqual(self.pinned(self.BRANCH)["Jadawel"], NEWER)
        # It is back.
        self.releases["Jadawel"] = ("v0.1.3", NEWER)
        self.update()
        self.assertEqual(self.prs[0], before)
        # Or a person wants the release from before.
        self.releases["Jadawel"] = ("v0.1.2", NEW)
        self.update()
        self.update(at_once=True)
        self.assertEqual(self.pinned(self.BRANCH)["Jadawel"], NEW)
        self.assertEqual((self.prs[0]["title"], self.prs[0]["isDraft"]), ("Use the Jadawel 0.1.2 engine on the web", False))
        self.releases["Jadawel"] = ("v0.1.4", NEWEST)
        self.update()
        self.assertEqual((self.prs[0]["title"], self.prs[0]["isDraft"]), ("Use the Jadawel 0.1.4 engine on the web", False))

    def test_what_people_write_around_our_text_stays(self):
        self.releases["Jadawel"] = ("v0.1.2", NEW)
        self.update()
        pr = self.prs[0]
        pr["body"] = f"Look at the charts first.\r\n\r\n{pr['body']}\r\n\r\nThe captures are fine."
        for release in [("v0.1.3", NEWER), ("v0.1.2", NEW), ("v0.1.4", NEWEST)]:
            self.releases["Jadawel"] = release
            self.update()
            self.assertTrue(pr["body"].startswith("Look at the charts first."))
            self.assertTrue(pr["body"].endswith("The captures are fine."))
            # Withdrawn: the text of the release that is gone stays below the warning.
            self.assertEqual("Do not merge" in pr["body"], release[1] == NEW)
            self.assertEqual(pr["body"].count("is released. This moves"), 1)
        self.assertIn("v0.1.4", pr["body"])
        self.assertNotIn("v0.1.3 is released", pr["body"])
        # Without our marks, all of it was written by a person.
        pr["body"] = "Only this."
        self.update()
        self.assertIn("v0.1.4", pr["body"])
        self.assertTrue(pr["body"].endswith("Only this."))

    def main_has(self, commit: str) -> None:
        text = manifest().replace(OLD, commit)
        (self.origin / "Cargo.toml").write_text(text, encoding="utf-8")
        self.commit(self.origin, "by hand", "person@example.com")
        # Each run starts with a checkout of main.
        self.git(self.root, "fetch", "--quiet", "origin")
        self.git(self.root, "checkout", "--quiet", "--detach", "origin/main")

    def test_a_pull_request_is_closed_once_main_has_its_engine_or_a_newer_one(self):
        for main in (NEW, NEWER):
            self.releases["Jadawel"] = ("v0.1.2", NEW)
            self.update(at_once=True)
            pr, tip = self.prs[-1], self.tip(self.BRANCH)
            self.assertEqual(pr["state"], "open")
            # Somebody moves main by hand.
            self.releases["Jadawel"] = ("v0.1.3", main)
            self.main_has(main)
            self.assertIn("closed pull request", self.update())
            self.assertEqual(pr["state"], "closed")
            self.assertIn("already has", pr["note"])
            self.assertEqual(self.tip(self.BRANCH), tip)
            self.assertNotIn("closed", self.update())
            self.assertEqual(sum(p["state"] == "open" for p in self.prs), 0)
            self.main_has(OLD)
            self.git(self.origin, "branch", "-D", self.BRANCH)

    def test_the_pull_requests_of_two_apps_do_not_conflict(self):
        for app in ("Jadawel", "Shara2e7"):  # Neighbours in the file.
            self.releases[app] = ("v0.1.2", NEW)
            self.update(app)
        self.git(self.origin, "merge-tree", "--write-tree", self.BRANCH, "automation/engine-shara2e7")

    def conflict(self) -> None:
        """Main changes the line of the pin."""
        path = self.origin / "Cargo.toml"
        path.write_text(path.read_text(encoding="utf-8").replace("default-features = false", "optional = true"), encoding="utf-8")
        self.commit(self.origin, "main moves on", "person@example.com")
        self.git(self.root, "fetch", "--quiet", "origin", "main")
        self.git(self.root, "checkout", "--quiet", "--detach", "origin/main")

    def test_in_conflict_with_main_it_is_made_again(self):
        self.releases["Jadawel"] = ("v0.1.2", NEW)
        self.update()
        self.conflict()
        self.update(days=0.4)
        self.assertEqual(self.pinned(self.BRANCH)["Jadawel"], NEW)
        self.assertIn("optional", self.git(self.origin, "show", f"{self.BRANCH}:Cargo.toml"))
        self.assertEqual(self.started[-1], (CHECKS[-1], self.tip(self.BRANCH)))
        # That was no move, so the day still counts from the first one.
        self.releases["Jadawel"] = ("v0.1.3", NEWER)
        self.update(days=0.4)
        self.assertEqual(self.pinned(self.BRANCH)["Jadawel"], NEW)
        self.update(days=0.4)
        self.assertEqual(self.pinned(self.BRANCH)["Jadawel"], NEWER)

    def test_in_conflict_with_main_the_work_of_a_person_stays(self):
        self.releases["Jadawel"] = ("v0.1.2", NEW)
        self.update()
        person = self.person()
        (person / "adapter.rs").write_text("fixed", encoding="utf-8")
        self.commit(person, "adapt", "person@example.com")
        self.git(person, "push", "--quiet")
        self.conflict()
        before = self.tip(self.BRANCH)
        self.assertIn("in conflict with main", self.update())
        self.assertEqual(self.tip(self.BRANCH), before)

    def test_a_check_that_did_not_start_is_started_by_the_next_run(self):
        self.releases["Jadawel"] = ("v0.1.2", NEW)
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

    def test_no_lockfile_or_workflow_names_a_pin(self):
        """In a lockfile a new commit alone is not enough: the engine's own dependencies change
        too. And GITHUB_TOKEN may not change a workflow."""
        for app, commit in engines.pins().items():
            with self.subTest(app):
                self.assertEqual(engines.run("git", "grep", "-nF", commit, "--", "*Cargo.lock", ".github/workflows", check=False), "")

    def test_a_line_stays_between_two_apps(self):
        """Git takes changes of neighbouring lines for a conflict."""
        for path in engines.manifests():
            apps = [m[2] if (m := engines.PIN.search(line)) else None for line in path.read_text(encoding="utf-8").splitlines()]
            for one, next_one in zip(apps, apps[1:]):
                self.assertFalse(one and next_one and one != next_one, f"{path}: {one} and {next_one}")

    def test_only_the_checks_of_the_updaters_branches_are_stopped(self):
        ours = "startsWith(github.ref, 'refs/heads/automation/engine-')"
        for name in CHECKS:
            text = (REPO / ".github/workflows" / name).read_text(encoding="utf-8")
            with self.subTest(name):
                # See test_a_called_workflow_has_a_group_of_its_own.
                own = "edge" if name == "edge.yml" else "${{ github.workflow }}"
                self.assertIn(f"\nconcurrency:\n  group: {own}-${{{{ " + ours + " && github.ref || github.run_id }}\n"
                              "  cancel-in-progress: ${{ " + ours + " }}\n", text)

    def test_a_called_workflow_has_a_group_of_its_own(self):
        """`github.workflow` and `github.run_id` in a called workflow are those of its caller, and
        GitHub stops a called workflow that asks for the same group."""
        texts = {p.name: p.read_text(encoding="utf-8") for p in (REPO / ".github/workflows").glob("*.yml")}
        groups = {name: re.findall(r"^ *group: *(.+?) *$", text, re.M) for name, text in texts.items()}
        calls = [(caller, called) for caller, text in texts.items()
                 for called in re.findall(r"uses: \./\.github/workflows/([\w.-]+)", text)]
        self.assertIn(("web.yml", "edge.yml"), calls)
        for caller, called in calls:
            for group in groups[called]:
                self.assertNotIn("github.workflow", group, f"{called} is called by {caller}")
                self.assertNotIn(group, groups[caller], f"{called} is called by {caller}")

    def test_every_app_can_be_asked_for(self):
        text = (REPO / ".github/workflows/engines.yml").read_text(encoding="utf-8")
        self.assertIn(f"options: [all, {', '.join(APPS)}]", text)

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
