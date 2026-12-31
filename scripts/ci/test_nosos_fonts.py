"""The fonts come from exactly the pinned commit, or the build stops."""
import contextlib
from pathlib import Path
import os
import stat
import subprocess
import tempfile
import unittest
from unittest import mock

import nosos_fonts
from nosos_fonts import MANIFEST, fetch, is_link, pinned, remove

GOOD, OTHER = "a" * 40, "b" * 40


def manifest(core: str = GOOD, render: str = GOOD, text: str = GOOD, git: str = "https://github.com/Hamza-Labs-Core/Nosos") -> str:
    return "[dependencies]\n" + "".join(
        f'nosos-{name} = {{ git = "{git}", rev = "{rev}" }}\n' for name, rev in [("core", core), ("render", render), ("text", text)]
    )


class Pinned(unittest.TestCase):
    def test_the_commit_that_all_crates_have(self):
        self.assertEqual(pinned(manifest()), GOOD)
        self.assertRegex(pinned(MANIFEST.read_text(encoding="utf-8")), "^[0-9a-f]{40}$")

    def test_anything_else_stops(self):
        whole = manifest()
        for why, text in {
            "different commits": manifest(text=OTHER),
            "short": manifest(GOOD[:12], GOOD[:12], GOOD[:12]),
            "too long": manifest(GOOD + "a", GOOD + "a", GOOD + "a"),
            "a branch name": manifest("main", "main", "main"),
            "empty": manifest("", "", ""),
            "no commit": whole.replace(f', rev = "{GOOD}"', ""),
            "one without a commit": whole.replace(f', rev = "{GOOD}"', "", 1),
            "a tag instead": whole.replace("rev =", "tag ="),
            "another repository": manifest(git="https://github.com/somebody/Nosos"),
            "a crate is missing": "".join(whole.splitlines(True)[:-1]),
            "no crates": "[dependencies]\n",
        }.items():
            with self.subTest(why), self.assertRaises(SystemExit):
                pinned(text)


def files(folder: Path) -> dict:
    return {path.relative_to(folder).as_posix(): path.read_bytes() for path in folder.rglob("*") if path.is_file()}


def junction(target: Path, name: Path) -> None:
    subprocess.run(["cmd", "/c", "mklink", "/J", str(name), str(target)], check=True, stdout=subprocess.DEVNULL)


def python_3_11():
    """Python 3.11 has no Path.is_junction, so nothing there says that a folder is a junction."""
    return mock.patch.object(Path, "is_junction", lambda _path: False, create=True)


def link(target: Path, name: Path) -> None:
    try:
        name.symlink_to(target, target_is_directory=True)
    except OSError:
        if os.name != "nt":
            raise
        # Windows lets everybody make a junction, but not a symbolic link.
        junction(target, name)


class Fetch(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        folder = tempfile.TemporaryDirectory(ignore_cleanup_errors=True)
        cls.addClassCleanup(folder.cleanup)
        source = Path(folder.name, "nosos")

        def git(*command: str) -> str:
            who = ["-c", "user.name=x", "-c", "user.email=x@example.com"]
            return subprocess.run(["git", "-C", source, *who, *command], check=True, text=True, stdout=subprocess.PIPE).stdout.strip()

        (source / "nosos-text/fonts").mkdir(parents=True)
        (source / "nosos-text/src").mkdir()
        for name in ("Cargo.toml", "nosos-text/Cargo.toml"):
            (source / name).write_text("[package]")
        git("init", "--quiet", "--initial-branch=main")
        git("config", "uploadpack.allowFilter", "true")
        git("config", "uploadpack.allowAnySHA1InWant", "true")
        cls.source, cls.commits = source.as_uri(), []
        for words in ("old", "new"):
            (source / "nosos-text/fonts/a.ttf").write_text(words)
            (source / "nosos-text/src/code.rs").write_text(words)
            git("add", "--all")
            git("commit", "--quiet", "-m", words)
            cls.commits.append(git("rev-parse", "HEAD"))

    def setUp(self):
        folder = tempfile.TemporaryDirectory(ignore_cleanup_errors=True)
        self.addCleanup(folder.cleanup)
        self.fonts = Path(folder.name, "deep/fonts")

    def assert_fonts(self, words: str):
        self.assertEqual((self.fonts / "nosos-text/fonts/a.ttf").read_text(), words)
        self.assertEqual([name for name in files(self.fonts) if not name.startswith(".git/")], ["nosos-text/fonts/a.ttf"])
        self.assert_only("fonts")

    def assert_only(self, *names: str):
        """Nothing half-done stays beside the fonts."""
        self.assertEqual(sorted(path.name for path in self.fonts.parent.iterdir()), sorted(names))

    def test_the_files_are_those_of_the_commit_and_not_of_the_branch(self):
        fetch(self.source, self.commits[0], self.fonts)
        self.assert_fonts("old")

    def test_the_fonts_of_an_earlier_run_are_replaced(self):
        fetch(self.source, self.commits[0], self.fonts)
        (self.fonts / "nosos-text/fonts/left.ttf").write_text("left over")
        kept = [path for path in (self.fonts / ".git").rglob("*") if path.is_file()]
        self.assertTrue(kept)
        for path in kept:
            path.chmod(0o444)
        fetch(self.source, self.commits[1], self.fonts)
        self.assert_fonts("new")

    def test_the_empty_folders_that_the_build_cache_keeps_are_replaced(self):
        # rust-cache deletes the files in target/ before it saves, and keeps the folders.
        for name in (".git/info", ".git/objects/pack", "nosos-text/fonts"):
            (self.fonts / name).mkdir(parents=True)
        fetch(self.source, self.commits[1], self.fonts)
        self.assert_fonts("new")

    def test_a_failed_fetch_changes_nothing(self):
        with self.assertRaises(subprocess.CalledProcessError):
            fetch(self.source, OTHER, self.fonts)
        self.assert_only()
        fetch(self.source, self.commits[0], self.fonts)
        before = files(self.fonts)
        with self.assertRaises(subprocess.CalledProcessError):
            fetch(self.source, OTHER, self.fonts)
        self.assertEqual(files(self.fonts), before)
        self.assert_only("fonts")

    def test_the_old_fonts_come_back_when_the_new_ones_cannot_take_their_place(self):
        fetch(self.source, self.commits[0], self.fonts)
        before, move, failures = files(self.fonts), os.replace, [PermissionError("in use")]

        def replace(source, target):
            if Path(target) == self.fonts and failures:
                raise failures.pop()
            move(source, target)

        with mock.patch.object(nosos_fonts.os, "replace", replace), self.assertRaisesRegex(PermissionError, "in use"):
            fetch(self.source, self.commits[1], self.fonts)
        self.assertEqual(failures, [])
        self.assertEqual(files(self.fonts), before)
        self.assert_only("fonts")

    def test_the_old_fonts_go_only_when_the_new_ones_are_in_place(self):
        fetch(self.source, self.commits[0], self.fonts)
        seen = []

        def look(folder: Path) -> None:
            seen.append([(place / "nosos-text/fonts/a.ttf").read_text() for place in (self.fonts, folder)])
            remove(folder)

        with mock.patch.object(nosos_fonts, "remove", look):
            fetch(self.source, self.commits[1], self.fonts)
        self.assertEqual(seen, [["new", "old"]])
        self.assert_fonts("new")

    def test_a_folder_of_something_else_is_refused(self):
        config, sparse, font = ".git/config", ".git/info/sparse-checkout", "nosos-text/fonts/a.ttf"
        ours = {config: "[core]", sparse: "nosos-text/fonts\n", font: "font"}
        for why, content in {
            "a file": {"mine.txt": "mine"},
            "a file deep in folders": {"a/b/mine.txt": "mine"},
            "another repository": {config: "[core]", "mine.txt": "mine"},
            "another sparse repository": {**ours, sparse: "/mine/\n"},
            "a folder with a longer name": {config: "[core]", sparse: "nosos-text/fonts-backup\n", "nosos-text/fonts-backup/a.ttf": "mine"},
            "more than the fonts": {**ours, sparse: "nosos-text/fonts\ndocs\n"},
            "nothing chosen": {**ours, sparse: "\n"},
            "no repository": {sparse: ours[sparse], font: "font"},
            "a file beside the fonts": {**ours, "nosos-text/mine.txt": "mine"},
            "a file at the top": {**ours, "mine.txt": "mine"},
        }.items():
            with self.subTest(why):
                self.fonts = self.fonts.parent.parent / why / "fonts"
                for name, text in content.items():
                    (self.fonts / name).parent.mkdir(parents=True, exist_ok=True)
                    (self.fonts / name).write_bytes(text.encode())
                # No commit is needed: the folder is refused before anything is fetched.
                with self.assertRaises(FileExistsError):
                    fetch(self.source, OTHER, self.fonts)
                self.assertEqual(files(self.fonts), {name: text.encode() for name, text in content.items()})
                self.assert_only("fonts")

    def test_a_file_is_refused(self):
        self.fonts.parent.mkdir()
        self.fonts.write_text("mine")
        with self.assertRaises(FileExistsError):
            fetch(self.source, self.commits[0], self.fonts)
        self.assertEqual(self.fonts.read_text(), "mine")
        self.assert_only("fonts")

    def test_a_link_is_refused_and_its_target_stays_as_it_is(self):
        # The target is a folder that would be replaced if it were not behind a link.
        target = self.fonts.parent / "target"
        fetch(self.source, self.commits[0], target)
        target.chmod(0o755)
        self.addCleanup(target.chmod, 0o755)
        link(target, self.fonts)
        mode, before = stat.S_IMODE(target.stat().st_mode), files(target)
        for why, call in {
            "fetch": lambda: fetch(self.source, self.commits[1], self.fonts),
            "remove": lambda: remove(self.fonts),
        }.items():
            with self.subTest(why):
                with self.assertRaises(OSError):
                    call()
                self.assertEqual(stat.S_IMODE(target.stat().st_mode), mode)
                self.assertEqual(files(target), before)
                self.assertTrue(os.path.lexists(self.fonts))
                self.assert_only("fonts", "target")

    @unittest.skipUnless(os.name == "nt", "only Windows has junctions")
    def test_a_junction_to_empty_folders_is_refused(self):
        # Without the junction these folders would be replaced.
        target = self.fonts.parent / "target"
        for name in (".git/info", "nosos-text/fonts"):
            (target / name).mkdir(parents=True)
        junction(target, self.fonts)
        before = sorted(target.rglob("*"))
        for why, version in {"this Python": contextlib.nullcontext(), "Python 3.11": python_3_11()}.items():
            with self.subTest(why), version:
                with self.assertRaises(FileExistsError):
                    fetch(self.source, self.commits[0], self.fonts)
                self.assertTrue(os.path.samefile(self.fonts, target))
                self.assertEqual(sorted(target.rglob("*")), before)
                self.assert_only("fonts", "target")


class IsLink(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory(ignore_cleanup_errors=True)
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name)

    @unittest.skipUnless(os.name == "nt", "only Windows has junctions")
    def test_a_junction_is_a_link_also_for_python_3_11(self):
        target, name = self.folder / "target", self.folder / "junction"
        target.mkdir()
        junction(target, name)
        self.assertTrue(is_link(name))
        with python_3_11():
            self.assertTrue(is_link(name))
            self.assertFalse(is_link(target))
            target.rmdir()
            self.assertTrue(is_link(name), "a junction to nothing")

    def test_a_folder_a_file_and_nothing_are_no_links(self):
        (self.folder / "file").write_text("x")
        with python_3_11():
            for path in (self.folder, self.folder / "file", self.folder / "none"):
                with self.subTest(path.name):
                    self.assertFalse(is_link(path))


class Remove(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory(ignore_cleanup_errors=True)
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name)
        self.file = self.folder / "file"
        self.file.write_text("x")

    def failing(self, path: Path, error: OSError) -> mock.Mock:
        """Remove a folder in which the deletion of the path fails once with the error."""
        again = mock.Mock()

        def rmtree(_folder, onexc=None, onerror=None):
            onexc(again, str(path), error) if onexc else onerror(again, str(path), (type(error), error, None))

        with mock.patch.object(nosos_fonts.shutil, "rmtree", rmtree):
            remove(self.folder)
        return again

    def test_a_read_only_file_is_deleted_at_the_second_try(self):
        self.file.chmod(0o444)
        before = stat.S_IMODE(self.file.stat().st_mode)
        self.failing(self.file, PermissionError("read-only")).assert_called_once_with(str(self.file))
        after = stat.S_IMODE(self.file.stat().st_mode)
        self.assertTrue(after & stat.S_IWRITE)
        self.assertEqual(after & before, before)

    def test_any_other_error_stops_and_changes_no_mode(self):
        for why, path, mode, error in [
            ("a read-only file, but another error", self.file, 0o444, OSError("disk")),
            ("a file that can be written", self.file, 0o644, PermissionError("in use")),
            ("a folder", self.folder, 0o755, PermissionError("in use")),
        ]:
            with self.subTest(why):
                path.chmod(mode)
                before = path.stat().st_mode
                with self.assertRaises(OSError) as raised:
                    self.failing(path, error)
                self.assertIs(raised.exception, error)
                self.assertEqual(path.stat().st_mode, before)


if __name__ == "__main__":
    unittest.main()
