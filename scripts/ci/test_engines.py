"""How the web editors follow the releases of the apps, with real git and made-up answers from GitHub."""
import base64
import contextlib
import hashlib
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
from engines import APPS, BOT, CHECKS, DAY, GUARD, OWNER, PACK, STOP, UNFIT, Problem

REPO = Path(__file__).resolve().parents[2]
NEW, NEWER, NEWEST = "b" * 40, "c" * 40, "d" * 40
# As in reality, no two apps have the same commit.
PINNED = {app: str(number) * 40 for number, app in enumerate(APPS)}
OLD, NOSOS = PINNED["Jadawel"], PINNED["Nosos"]
ORDER = [NEW, NEWER, NEWEST]


def kit_commit(tag: str) -> str:
    return hashlib.sha1(tag.encode()).hexdigest()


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
        # The Maktab Kit that an app brings to the web, by app and commit.
        self.in_web, self.kind = {}, "tag"
        # Tags of Maktab Kit that somebody moved.
        self.moved_tags = {}
        self.prs, self.started, self.may_open, self.runs, self.later = [], [], True, True, 0
        real = engines.run
        for name, value in dict(
            ROOT=self.root,
            released=lambda app, pinned: (*self.releases[app], way(app, pinned, self.releases[app][1])[1]),
            way=way,
            now=lambda: time.time() + self.later,
            fetch=self.fetch,
            api=self.api,
            run=lambda *c, check=True: self.gh(*c[1:]) if c[0] == "gh" else real(*c, check=check),
        ).items():
            patch = mock.patch.object(engines, name, value)
            patch.start()
            self.addCleanup(patch.stop)

    # The Maktab Kit that Nosos names. The other apps name an old one, for their desktop only.
    KITS = {NOSOS: "v0.9.42", NEW: "v0.9.42", NEWER: "v0.9.43"}

    def fetch(self, source: str, commit: str, folder: Path) -> None:
        """The fonts of Nosos: one is new with each commit, one never changes."""
        self.assertEqual(source, f"{OWNER}Nosos")
        fonts = folder / "nosos-text/fonts"
        fonts.mkdir(parents=True)
        (fonts / "New.ttf").write_text(commit)
        (fonts / "Same.ttf").write_text("same")
        (fonts / "Other.ttf").write_text("not used by the web")

    def api(self, app: str, path: str) -> dict:
        """The manifests of an app. Its web crates are core and render, and core uses text."""
        if app == "Maktab-Kit":
            tag = path.removeprefix("commits/")
            return {"sha": self.moved_tags.get(tag) or kit_commit(tag)}
        if path.startswith("git/trees/"):
            return {"tree": [{"path": f"{folder}Cargo.toml"} for folder in ("", "core/", "render/", "text/", "slint/")]}
        file, commit = path.removeprefix("contents/").split("?ref=")
        in_web = self.in_web.get((app, commit))
        kit = in_web or (self.KITS.get(commit) if app == "Nosos" else "v0.7.0")
        if file == "Cargo.lock":
            text = '[[package]]\nname = "other"\n'
            if kit:
                text += f'[[package]]\nname = "maktab-kit"\nsource = "git+{OWNER}Maktab-Kit?{self.kind}={kit}#{kit_commit(kit)}"\n'
            return {"content": base64.b64encode(text.encode()).decode()}
        part = file.removesuffix("Cargo.toml").strip("/")
        uses = {"core": "{0}-text.workspace = true", "render": '{0}-core = {{ path = "../core" }}', "slint": "maktab-kit.workspace = true",
                "text": "maktab-kit = {{ workspace = true, features = [] }}" if in_web else ""}
        if part:
            text = f'[package]\nname = "{app.lower()}-{part}"\n[dependencies]\n{uses[part].format(app.lower())}\n'
        else:
            text = f'[workspace.dependencies]\n{app.lower()}-text = {{ path = "text" }}\n'
            if kit:
                text += f'maktab-kit={{git="{OWNER}Maktab-Kit",{self.kind} = "{kit}"}}\n'
        return {"content": base64.b64encode(text.encode()).decode()}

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
                return json.dumps([p for p in self.prs if p["branch"] == value("--head") and p["state"] == wanted
                                   and p.get("base", "main") == value("--base")])
            case ("pr", "view"):
                return json.dumps({"comments": [{"body": text} for text in self.prs[int(command[2]) - 1].get("comments", [])]})
            case ("pr", "comment"):
                self.prs[int(command[2]) - 1].setdefault("comments", []).append(value("--body"))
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
        self.nosos_files()
        self.releases["Nosos"] = ("v0.1.2", NEW)
        self.update("Nosos")
        branch = "automation/engine-nosos"
        self.assertEqual(self.git(self.origin, "show", f"{branch}:fetch.sh"), f"nosos={NEW}")
        self.assertEqual(self.git(self.origin, "diff", "--name-only", "main", branch).split(), ["Cargo.toml", "fetch.sh", PACK])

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

    def test_a_pull_request_that_people_worked_on_is_never_closed(self):
        self.releases["Jadawel"] = ("v0.1.2", NEW)
        self.update()
        person = self.person()
        (person / "adapter.rs").write_text("fixed", encoding="utf-8")
        self.commit(person, "adapt", "person@example.com")
        self.git(person, "push", "--quiet")
        self.main_has(NEW)
        for _ in range(3):
            self.assertIn("stays open", self.update())
        pr = self.prs[0]
        self.assertEqual((pr["state"], len(pr["comments"])), ("open", 1))
        self.assertIn("already has", pr["comments"][0])

    def test_a_title_that_a_person_changed_stays(self):
        self.releases["Jadawel"] = ("v0.1.3", NEWER)
        self.update()
        pr = self.prs[0]
        pr["title"] = "Jadawel 0.1.3 with the new charts"
        self.update()
        self.assertEqual(pr["title"], "Jadawel 0.1.3 with the new charts")
        # Withdrawn, the text and the draft say so, and both are taken back.
        self.releases["Jadawel"] = ("v0.1.2", NEW)
        self.update()
        self.update()
        self.assertEqual((pr["title"], pr["isDraft"]), ("Jadawel 0.1.3 with the new charts", True))
        self.assertEqual(pr["body"].count("Do not merge"), 1)
        self.releases["Jadawel"] = ("v0.1.4", NEWEST)
        self.update()
        self.assertEqual((pr["title"], pr["isDraft"]), ("Jadawel 0.1.3 with the new charts", False))
        self.assertNotIn("Do not merge", pr["body"])
        self.assertIn("v0.1.4", pr["body"])

    def test_a_pull_request_to_another_branch_is_left_alone(self):
        self.releases["Jadawel"] = ("v0.1.2", NEW)
        self.update()
        self.prs[0].update(base="feature", title="Mine", body="Mine")
        self.releases["Jadawel"] = ("v0.1.3", NEWER)
        self.update()
        self.assertEqual((self.prs[0]["title"], self.prs[0]["body"], self.prs[0]["state"]), ("Mine", "Mine", "open"))
        self.assertEqual([p["title"] for p in self.prs[1:]], ["Use the Jadawel 0.1.3 engine on the web"])
        self.main_has(NEWER)
        self.update()
        self.assertEqual([p["state"] for p in self.prs], ["open", "closed"])

    def nosos_files(self, kit: str = "") -> None:
        """What depends on the engine of Nosos on main."""
        sha = hashlib.sha256(b"same").hexdigest()
        face = '  {{ file: "{}", family: "X", weight: 400,\n    sha256: "{}", license: "X.txt" }},\n'
        path = self.origin / PACK
        path.parent.mkdir(parents=True)
        path.write_text(face.format("New.ttf", "0" * 64) + face.format("Same.ttf", sha), encoding="utf-8")
        guides = self.origin / "scripts/site/guides/guides.json"
        guides.parent.mkdir(parents=True)
        guides.write_text(f'{{"ref": "v0.1.1", "commit": "{NOSOS}"}}\n', encoding="utf-8")
        if kit:
            with (self.origin / "Cargo.toml").open("a", encoding="utf-8") as file:
                file.write(f'# The rules for keys.\nmaktab-kit = {{ git = "{OWNER}Maktab-Kit", tag = "{kit}", features = ["caret"] }}\n')
            guard = self.origin / GUARD
            guard.parent.mkdir(parents=True)
            guard.write_text(f'const KIT_TAG: &str = "{kit}";\nconst KIT_COMMIT: &str = "{kit_commit(kit)}";\n', encoding="utf-8")
        self.commit(self.origin, "files", "person@example.com")
        self.git(self.root, "fetch", "--quiet", "origin")
        self.git(self.root, "checkout", "--quiet", "--detach", "origin/main")

    def on_main(self, name: str, change) -> None:
        path = self.origin / name
        path.write_text(change(path.read_text(encoding="utf-8")), encoding="utf-8")
        self.commit(self.origin, "main moves on", "person@example.com")
        self.git(self.root, "fetch", "--quiet", "origin", "main")
        self.git(self.root, "checkout", "--quiet", "--detach", "origin/main")

    def test_the_checksums_of_the_fonts_move_with_nosos(self):
        self.nosos_files()
        for release in [("v0.1.2", NEW), ("v0.1.3", NEWER)]:
            self.releases["Nosos"] = release
            self.update("Nosos")
            pack = self.git(self.origin, "show", f"automation/engine-nosos:{PACK}")
            self.assertEqual(re.findall('sha256: "(.+?)"', pack),
                             [hashlib.sha256(text.encode()).hexdigest() for text in (release[1], "same")])
        # The guide on the website is another matter, and without Maktab Kit nothing is added.
        changed = self.git(self.origin, "diff", "--name-only", "main", "automation/engine-nosos").split()
        self.assertEqual(changed, ["Cargo.toml", "fetch.sh", PACK])
        self.assertNotIn("maktab-kit", self.git(self.origin, "show", "automation/engine-nosos:Cargo.toml"))

    def test_maktab_kit_moves_to_the_tag_that_nosos_uses(self):
        self.nosos_files(kit="v0.9.41")
        for release in [("v0.1.2", NEW), ("v0.1.3", NEWER)]:
            self.releases["Nosos"] = release
            self.update("Nosos")
            tag = self.KITS[release[1]]
            self.assertEqual(self.git(self.origin, "show", f"automation/engine-nosos:{GUARD}"),
                             f'const KIT_TAG: &str = "{tag}";\nconst KIT_COMMIT: &str = "{kit_commit(tag)}";')
            self.assertIn(f'Maktab-Kit", tag = "{tag}", features', self.git(self.origin, "show", "automation/engine-nosos:Cargo.toml"))
        # No other app moves it.
        self.releases["Jadawel"] = ("v0.1.2", NEW)
        self.update()
        self.assertIn('tag = "v0.9.41"', self.git(self.origin, "show", f"{self.BRANCH}:Cargo.toml"))

    def test_maktab_kit_is_named_as_nosos_names_it(self):
        """For Cargo, a tag and its commit are two different sources."""
        self.nosos_files(kit="v0.9.41")
        self.kind = "rev"
        self.releases["Nosos"] = ("v0.1.2", NEW)
        self.update("Nosos")
        self.assertIn('Maktab-Kit", rev = "v0.9.42", features', self.git(self.origin, "show", "automation/engine-nosos:Cargo.toml"))

    def test_a_maktab_kit_from_a_branch_moves_nothing(self):
        self.nosos_files(kit="v0.9.41")
        self.kind = "branch"
        self.releases["Nosos"] = ("v0.1.2", NEW)
        self.refuses("Nosos bbbbbbbb names no tag or commit of Maktab Kit")

    def test_nosos_waits_while_another_engine_has_an_older_maktab_kit(self):
        self.nosos_files(kit="v0.9.41")
        shara = PINNED["Shara2e7"]
        self.in_web["Shara2e7", shara] = "v0.9.41"
        self.releases["Nosos"] = ("v0.1.2", NEW)
        self.refuses(r'Nosos waits for Shara2e7\..*Nosos: tag = "v0\.9\.42", Shara2e7: tag = "v0\.9\.41"')
        # An app that has nothing to do with it does not wait.
        self.releases["Jadawel"] = ("v0.1.2", NEW)
        self.update()
        self.assertEqual(self.pinned(self.BRANCH)["Jadawel"], NEW)
        # A person moved Shara2e7 on main, with the same Maktab Kit.
        self.in_web["Shara2e7", NEW] = "v0.9.42"
        self.on_main("Cargo.toml", lambda text: text.replace(shara, NEW))
        self.update("Nosos")
        self.assertEqual(self.pinned("automation/engine-nosos")["Nosos"], NEW)

    def test_another_engine_waits_for_nosos_with_a_newer_maktab_kit(self):
        self.nosos_files(kit="v0.9.42")
        self.in_web |= {("Shara2e7", PINNED["Shara2e7"]): "v0.9.42", ("Shara2e7", NEW): "v0.9.42", ("Shara2e7", NEWER): "v0.9.43"}
        self.releases["Shara2e7"] = ("v0.1.2", NEW)
        self.update("Shara2e7")
        self.assertEqual(self.pinned("automation/engine-shara2e7")["Shara2e7"], NEW)
        self.releases["Shara2e7"] = ("v0.1.3", NEWER)
        with self.assertRaisesRegex(Problem, r'Shara2e7 waits for Nosos\..*tag = "v0\.9\.43".*tag = "v0\.9\.42"'):
            self.update("Shara2e7")
        self.assertEqual(self.pinned("automation/engine-shara2e7")["Shara2e7"], NEW)

    def shara_is_open(self) -> None:
        """A pull request with Maktab Kit v0.9.43, from before the web had a line for it."""
        self.BRANCH = "automation/engine-shara2e7"
        self.in_web["Shara2e7", NEWER] = "v0.9.43"
        self.releases["Shara2e7"] = ("v0.1.3", NEWER)
        self.update("Shara2e7")

    def test_an_open_pull_request_is_stopped_while_main_has_another_maktab_kit(self):
        self.shara_is_open()
        before, tip = dict(self.prs[0]), self.tip(self.BRANCH)
        self.assertFalse(before["isDraft"])
        self.nosos_files(kit="v0.9.42")
        for _ in range(2):
            with self.assertRaisesRegex(Problem, "Shara2e7 waits for Nosos"):
                self.update("Shara2e7")
            pr = self.prs[0]
            self.assertEqual((pr["title"], pr["isDraft"]), (UNFIT + before["title"], True))
            self.assertEqual(pr["body"].count("Do not merge"), 1)
            self.assertIn("Shara2e7 waits for Nosos", pr["body"])
            self.assertEqual(self.tip(self.BRANCH), tip)
        self.assertEqual(self.git(self.root, "rev-parse", "HEAD"), self.git(self.root, "rev-parse", "origin/main"))
        # Nosos moves on main, with the same Maktab Kit.
        self.on_main("Cargo.toml", lambda text: text.replace(NOSOS, NEWER).replace("v0.9.42", "v0.9.43"))
        self.update("Shara2e7")
        self.assertEqual(self.prs, [before])
        self.assertEqual(self.tip(self.BRANCH), tip)

    def test_an_open_pull_request_is_made_again_when_that_makes_it_fit(self):
        self.nosos_files()
        self.releases["Nosos"] = ("v0.1.2", NEW)
        self.update("Nosos")
        branch = "automation/engine-nosos"
        tip, line = self.tip(branch), f'maktab-kit = {{ git = "{OWNER}Maktab-Kit", tag = "%s" }}\n'
        # Any other change of main leaves it alone.
        self.on_main("scripts/site/guides/guides.json", lambda text: text + "\n")
        self.update("Nosos")
        self.assertEqual(self.tip(branch), tip)
        self.on_main("Cargo.toml", lambda text: text + "# The rules for keys.\n" + line % "v0.9.41")
        self.update("Nosos")
        self.assertIn((line % "v0.9.42").strip(), self.git(self.origin, "show", f"{branch}:Cargo.toml"))
        self.assertEqual(self.started[-1], (CHECKS[-1], self.tip(branch)))
        self.assertEqual([(p["state"], p["isDraft"]) for p in self.prs], [("open", False)])
        # A new crate with the old commit does not build either.
        self.on_main("Cargo.toml", lambda text: text.replace(
            "rosoom-core", f'nosos-text = {{ git = "{OWNER}Nosos", rev = "{NOSOS}" }}\nrosoom-core', 1))
        self.update("Nosos")
        self.assertIn(f'nosos-text = {{ git = "{OWNER}Nosos", rev = "{NEW}" }}', self.git(self.origin, "show", f"{branch}:Cargo.toml"))

    def test_the_work_of_a_person_is_not_made_again_when_main_has_another_maktab_kit(self):
        self.shara_is_open()
        person = self.person()
        (person / "adapter.rs").write_text("fixed", encoding="utf-8")
        self.commit(person, "adapt", "person@example.com")
        self.git(person, "push", "--quiet")
        self.update("Shara2e7")
        tip = self.tip(self.BRANCH)
        self.nosos_files(kit="v0.9.42")
        # Neither for this release nor for the next one.
        self.in_web["Shara2e7", NEWEST] = "v0.9.43"
        for release in [("v0.1.3", NEWER), ("v0.1.4", NEWEST)]:
            self.releases["Shara2e7"] = release
            with self.assertRaisesRegex(Problem, "Shara2e7 waits for Nosos"):
                self.update("Shara2e7")
            self.assertEqual((self.tip(self.BRANCH), self.prs[0]["isDraft"]), (tip, True))
            self.assertEqual(self.git(self.root, "rev-parse", "HEAD"), self.git(self.root, "rev-parse", "origin/main"))

    def test_a_closed_pull_request_stays_closed_when_main_has_another_maktab_kit(self):
        self.shara_is_open()
        self.prs[0]["state"] = "closed"
        self.nosos_files(kit="v0.9.42")
        self.update("Shara2e7")
        self.assertEqual([p["state"] for p in self.prs], ["closed"])

    def test_a_closed_pull_request_in_conflict_with_main_stays_closed(self):
        self.releases["Jadawel"] = ("v0.1.2", NEW)
        self.update()
        self.prs[0]["state"] = "closed"
        self.conflict()
        tip = self.tip(self.BRANCH)
        self.update()
        self.assertEqual((self.tip(self.BRANCH), len(self.prs)), (tip, 1))
        # A person who asks for this app gets a new one, without the conflict.
        self.update(at_once=True)
        self.assertEqual([p["state"] for p in self.prs], ["closed", "open"])
        self.assertIn("optional", self.git(self.origin, "show", f"{self.BRANCH}:Cargo.toml"))

    def test_a_warning_goes_when_it_fits_although_the_next_release_does_not(self):
        self.shara_is_open()
        before = dict(self.prs[0])
        self.nosos_files(kit="v0.9.42")
        with self.assertRaisesRegex(Problem, "waits for Nosos"):
            self.update("Shara2e7")
        self.assertTrue(self.prs[0]["isDraft"])
        self.on_main("Cargo.toml", lambda text: text.replace(NOSOS, NEWER).replace("v0.9.42", "v0.9.43"))
        self.in_web["Shara2e7", NEWEST] = "v0.9.44"
        self.releases["Shara2e7"] = ("v0.1.4", NEWEST)
        with self.assertRaisesRegex(Problem, r"v0\.9\.44"):
            self.update("Shara2e7")
        self.assertEqual(self.prs, [before])

    def test_a_withdrawn_release_keeps_its_warning_when_the_next_one_does_not_fit(self):
        self.shara_is_open()
        self.releases["Shara2e7"] = ("v0.1.2", NEW)
        self.update("Shara2e7")
        stopped = dict(self.prs[0])
        self.assertTrue(stopped["title"].startswith(STOP))
        self.in_web["Shara2e7", NEWEST] = "v0.9.44"
        self.releases["Shara2e7"] = ("v0.1.4", NEWEST)
        # The withdrawn one fits first, and then not even that.
        for kit in ("v0.9.43", "v0.9.42"):
            if kit == "v0.9.43":
                self.nosos_files(kit=kit)
                self.on_main("Cargo.toml", lambda text: text.replace(NOSOS, NEWER))
            else:
                self.on_main("Cargo.toml", lambda text: text.replace(NEWER, NOSOS).replace("v0.9.43", kit))
            with self.assertRaisesRegex(Problem, "waits for Nosos"):
                self.update("Shara2e7")
            self.assertEqual(self.prs, [stopped])

    def test_a_warning_stays_in_a_conflict_until_the_fit_is_checked(self):
        self.shara_is_open()
        person = self.person()
        (person / "adapter.rs").write_text("fixed", encoding="utf-8")
        self.commit(person, "adapt", "person@example.com")
        self.git(person, "push", "--quiet")
        self.nosos_files(kit="v0.9.42")
        with self.assertRaisesRegex(Problem, "waits for Nosos"):
            self.update("Shara2e7")
        self.conflict()
        # Neither the conflict nor a newer release on top of it says that it would build.
        self.in_web["Shara2e7", NEWEST] = "v0.9.43"
        for version, commit in [("0.1.3", NEWER), ("0.1.4", NEWEST)]:
            self.releases["Shara2e7"] = (f"v{version}", commit)
            self.assertIn("in conflict with main", self.update("Shara2e7"))
            pr = self.prs[0]
            self.assertEqual((pr["title"], pr["isDraft"]), (f"{UNFIT}Use the Shara2e7 {version} engine on the web", True))
            self.assertEqual(pr["body"].count("Do not merge"), 1)
            self.assertIn(f"Shara2e7 v{version} is released", pr["body"])
            self.assertEqual(self.pinned(self.BRANCH)["Shara2e7"], commit)
        # The person puts both together, and now it can be checked.
        self.on_main("Cargo.toml", lambda text: text.replace(NOSOS, NEWER).replace("v0.9.42", "v0.9.43"))
        self.git(person, "pull", "--quiet", "--ff-only")
        self.git(person, "-c", "user.name=x", "-c", "user.email=person@example.com",
                 "merge", "--quiet", "--no-edit", "-X", "ours", "origin/main")
        self.git(person, "push", "--quiet")
        self.update("Shara2e7")
        self.assertEqual((self.prs[0]["title"], self.prs[0]["isDraft"]), ("Use the Shara2e7 0.1.4 engine on the web", False))
        self.assertNotIn("Do not merge", self.prs[0]["body"])

    def test_what_a_person_made_a_draft_stays_one_after_a_warning(self):
        self.shara_is_open()
        self.prs[0]["isDraft"] = True
        before = dict(self.prs[0])
        self.nosos_files(kit="v0.9.42")
        for _ in range(2):
            with self.assertRaisesRegex(Problem, "waits for Nosos"):
                self.update("Shara2e7")
            self.assertTrue(self.prs[0]["title"].startswith(UNFIT))
        self.on_main("Cargo.toml", lambda text: text.replace(NOSOS, NEWER).replace("v0.9.42", "v0.9.43"))
        self.update("Shara2e7")
        self.assertEqual(self.prs, [before])
        # The same for a release that is withdrawn and comes back.
        for release in [("v0.1.2", NEW), ("v0.1.3", NEWER)]:
            self.releases["Shara2e7"] = release
            self.update("Shara2e7")
            self.assertTrue(self.prs[0]["isDraft"])
        self.assertEqual(self.prs, [before])

    def test_an_answer_that_does_not_come_stops_no_pull_request(self):
        self.shara_is_open()
        before = dict(self.prs[0])
        with mock.patch.object(engines, "api", mock.Mock(side_effect=Problem("no answer"))), self.assertRaises(Problem):
            self.update("Shara2e7")
        self.assertEqual(self.prs, [before])

    def test_a_tag_of_maktab_kit_that_somebody_moved_moves_nothing(self):
        self.nosos_files(kit="v0.9.41")
        self.releases["Nosos"] = ("v0.1.2", NEW)
        self.moved_tags["v0.9.42"] = "f" * 40
        self.refuses(rf'v0\.9\.42" is ffffffff now, but Nosos was built with {kit_commit("v0.9.42")[:8]}')

    def test_a_lock_file_without_that_maktab_kit_moves_nothing(self):
        self.nosos_files(kit="v0.9.41")
        self.releases["Nosos"] = ("v0.1.2", NEW)
        real = self.api

        def other_lock(app: str, path: str) -> dict:
            answer = real(app, path)
            if "Cargo.lock" in path:
                text = base64.b64decode(answer["content"]).replace(b"tag=v0.9.42", b"tag=v0.9.40")
                answer = {"content": base64.b64encode(text).decode()}
            return answer

        with mock.patch.object(engines, "api", other_lock):
            self.refuses("Nosos bbbbbbbb does not lock Maktab Kit at")

    def test_the_line_and_the_test_of_maktab_kit_can_be_read(self):
        """In the files of this repository: neither is there, or both are and fit together."""
        lines = engines.KIT.findall((REPO / "crates/maktab-wasm/Cargo.toml").read_text(encoding="utf-8"))
        guard = (REPO / GUARD).read_text(encoding="utf-8")
        tags = [found[1] for found in engines.GUARD_TAG.findall(guard)]
        self.assertEqual([names for _, names in lines], [f'tag = "{tag}"' for tag in tags])
        self.assertEqual(len(engines.GUARD_COMMIT.findall(guard)), len(tags))

    def test_an_engine_without_a_crate_of_the_web_moves_nothing(self):
        self.nosos_files()
        self.releases["Nosos"] = ("v0.1.2", NEW)
        self.on_main("Cargo.toml", lambda text: text.replace("nosos-render =", "nosos-gone ="))
        self.refuses("has no nosos-gone, which the web uses")

    def refuses(self, why: str) -> None:
        """Nosos cannot move, says why, and leaves everything as it was."""
        with self.assertRaisesRegex(Problem, why):
            self.update("Nosos")
        self.assertEqual(self.git(self.root, "status", "--porcelain"), "")
        self.assertEqual(self.git(self.root, "rev-parse", "HEAD"), self.git(self.root, "rev-parse", "origin/main"))
        self.assertEqual(self.git(self.origin, "branch", "--list", "automation/*"), "")
        self.assertEqual((self.prs, self.started), ([], []))

    def test_a_nosos_without_fonts_moves_nothing(self):
        self.nosos_files()
        self.releases["Nosos"] = ("v0.1.2", NEW)
        empty = lambda source, commit, folder: (folder / "nosos-text/fonts").mkdir(parents=True)
        with mock.patch.object(engines, "fetch", empty):
            self.refuses("has no fonts")

    def test_a_font_that_nosos_no_longer_has_moves_nothing(self):
        self.nosos_files()
        self.releases["Nosos"] = ("v0.1.2", NEW)

        def without_one(source: str, commit: str, folder: Path) -> None:
            self.fetch(source, commit, folder)
            (folder / "nosos-text/fonts/Same.ttf").unlink()

        with mock.patch.object(engines, "fetch", without_one):
            self.refuses(r"has no Same\.ttf, which")

    def test_a_list_of_fonts_that_cannot_be_read_moves_nothing(self):
        self.nosos_files()
        self.releases["Nosos"] = ("v0.1.2", NEW)
        self.on_main(PACK, lambda text: text.replace("sha256:", "checksum:"))
        self.refuses("names no fonts")

    def test_one_font_whose_checksum_cannot_be_read_moves_nothing(self):
        self.nosos_files()
        self.releases["Nosos"] = ("v0.1.2", NEW)
        self.on_main(PACK, lambda text: text.replace("sha256:", "checksum:", 1))
        self.refuses("names a font without a checksum")

    def test_a_nosos_without_maktab_kit_moves_nothing_where_the_web_uses_it(self):
        self.nosos_files(kit="v0.9.41")
        self.releases["Nosos"] = ("v0.1.4", NEWEST)
        self.refuses(r"names no Maktab Kit, but Cargo\.toml uses it")

    def test_a_maktab_kit_without_a_tag_moves_nothing(self):
        self.nosos_files(kit="v0.9.41")
        self.releases["Nosos"] = ("v0.1.2", NEW)
        self.on_main("Cargo.toml", lambda text: text.replace('tag = "v0.9.41"', 'branch = "main"'))
        self.refuses("names Maktab Kit without a tag or commit")

    def test_the_same_maktab_kit_as_before_is_no_error(self):
        self.nosos_files(kit=self.KITS[NEW])
        self.releases["Nosos"] = ("v0.1.2", NEW)
        self.update("Nosos")
        self.assertEqual(self.pinned("automation/engine-nosos")["Nosos"], NEW)
        self.assertIn(self.KITS[NEW], self.git(self.origin, "show", "automation/engine-nosos:Cargo.toml"))

    def test_another_app_moves_after_nosos_could_not(self):
        self.nosos_files(kit="v0.9.41")
        self.releases |= {"Nosos": ("v0.1.4", NEWEST), "Jadawel": ("v0.1.2", NEW)}
        self.refuses("names no Maktab Kit")
        self.update()
        self.assertEqual(self.pinned(self.BRANCH), self.pinned("main") | {"Jadawel": NEW})

    def test_fonts_that_do_not_come_leave_everything_as_it_was(self):
        self.nosos_files()
        self.releases["Nosos"] = ("v0.1.2", NEW)
        with mock.patch.object(engines, "fetch", mock.Mock(side_effect=SystemExit("no answer"))), self.assertRaises(Problem):
            self.update("Nosos")
        self.assertEqual(self.git(self.root, "status", "--porcelain"), "")
        self.assertEqual(self.prs, [])
        self.update("Nosos")
        self.assertEqual(len(self.prs), 1)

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

    def test_the_checksums_of_all_fonts_are_found(self):
        text = (REPO / PACK).read_text(encoding="utf-8")
        self.assertGreater(len(engines.FACE.findall(text)), 1)
        self.assertEqual([face[1] for face in engines.FACE.findall(text)], re.findall(r'file: "(.+?)"', text))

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
