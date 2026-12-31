"""The fonts come from exactly the pinned commit, or the build stops."""
from pathlib import Path
import os
import stat
import subprocess
import tempfile
import unittest

from nosos_fonts import MANIFEST, fetch, pinned, remove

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


def link(target: Path, name: Path) -> None:
    try:
        name.symlink_to(target, target_is_directory=True)
    except OSError:
        if os.name != "nt":
            raise
        # Windows lets everybody make a junction, but not a symbolic link.
        subprocess.run(["cmd", "/c", "mklink", "/J", str(name), str(target)], check=True, stdout=subprocess.DEVNULL)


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
        self.assertFalse((self.fonts / "nosos-text/src/code.rs").exists())
        self.assertFalse((self.fonts / "nosos-text/fonts/left.ttf").exists())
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

    def test_a_folder_of_something_else_is_refused(self):
        for why, names in {
            "a file": ["mine.txt"],
            "a file deep in folders": ["a/b/mine.txt"],
            "another repository": [".git/config", "mine.txt"],
            "another sparse repository": [".git/info/sparse-checkout", "mine.txt"],
        }.items():
            with self.subTest(why):
                self.fonts = self.fonts.parent.parent / why / "fonts"
                for name in names:
                    (self.fonts / name).parent.mkdir(parents=True, exist_ok=True)
                    (self.fonts / name).write_text("/mine/")
                with self.assertRaises(FileExistsError):
                    fetch(self.source, self.commits[0], self.fonts)
                self.assertEqual(files(self.fonts), dict.fromkeys(names, b"/mine/"))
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


if __name__ == "__main__":
    unittest.main()
