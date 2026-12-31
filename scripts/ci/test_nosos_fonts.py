"""The fonts come from exactly the pinned commit, or the build stops."""
from pathlib import Path
import subprocess
import tempfile
import unittest

from nosos_fonts import MANIFEST, fetch, pinned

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


class Fetch(unittest.TestCase):
    def test_the_files_are_those_of_the_commit_and_not_of_the_branch(self):
        with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as folder:
            source, fonts = Path(folder, "nosos"), Path(folder, "deep/fonts")

            def git(*command: str) -> str:
                who = ["-c", "user.name=x", "-c", "user.email=x@example.com"]
                return subprocess.run(["git", "-C", source, *who, *command], check=True, text=True, stdout=subprocess.PIPE).stdout.strip()

            (source / "nosos-text/fonts").mkdir(parents=True)
            (source / "nosos-text/src").mkdir()
            git("init", "--quiet", "--initial-branch=main")
            git("config", "uploadpack.allowFilter", "true")
            git("config", "uploadpack.allowAnySHA1InWant", "true")
            commits = []
            for words in ("old", "new"):
                (source / "nosos-text/fonts/a.ttf").write_text(words)
                (source / "nosos-text/src/code.rs").write_text(words)
                git("add", "--all")
                git("commit", "--quiet", "-m", words)
                commits.append(git("rev-parse", "HEAD"))
            fetch(source.as_uri(), commits[0], fonts)
            self.assertEqual((fonts / "nosos-text/fonts/a.ttf").read_text(), "old")
            self.assertFalse((fonts / "nosos-text/src/code.rs").exists())
            with self.assertRaises(subprocess.CalledProcessError):
                fetch(source.as_uri(), OTHER, Path(folder, "none"))
            # The cache of a job brings the folder of an earlier run back, with the files that Git
            # made read-only. The next commit starts from nothing.
            (fonts / "nosos-text/fonts/left.ttf").write_text("left over")
            kept = [path for path in (fonts / ".git").rglob("*") if path.is_file()]
            self.assertTrue(kept)
            for path in kept:
                path.chmod(0o444)
            fetch(source.as_uri(), commits[1], fonts)
            self.assertEqual((fonts / "nosos-text/fonts/a.ttf").read_text(), "new")
            self.assertFalse((fonts / "nosos-text/src/code.rs").exists())
            self.assertFalse((fonts / "nosos-text/fonts/left.ttf").exists())


if __name__ == "__main__":
    unittest.main()
