"""Fetch the document fonts of Nosos at the commit whose engine the web uses.

    nosos_fonts.py <folder>

The commit is written in one place, crates/maktab-wasm/Cargo.toml. Web and native lay out
with one set of fonts, so anything but one full commit for all Nosos crates stops the build.
"""
from pathlib import Path
import os
import re
import shutil
import stat
import subprocess
import sys
import tempfile
import tomllib

NOSOS = "https://github.com/Hamza-Labs-Core/Nosos"
CRATES = {"nosos-core", "nosos-render", "nosos-text"}
FONTS = "nosos-text/fonts"
MANIFEST = Path(__file__).resolve().parents[2] / "crates/maktab-wasm/Cargo.toml"


def pinned(manifest: str) -> str:
    crates = {name: value for name, value in tomllib.loads(manifest)["dependencies"].items() if name.startswith("nosos")}
    if set(crates) != CRATES:
        raise SystemExit(f"The Nosos crates are {sorted(crates)} instead of {sorted(CRATES)}")
    commits = set()
    for name, value in crates.items():
        if not isinstance(value, dict) or value.get("git") != NOSOS or {"branch", "tag"} & set(value):
            raise SystemExit(f"{name} is not pinned to a commit of {NOSOS}")
        commit = value.get("rev")
        if not isinstance(commit, str) or not re.fullmatch("[0-9a-f]{40}", commit):
            raise SystemExit(f"{name} has no full commit: {commit}")
        commits.add(commit)
    if len(commits) != 1:
        raise SystemExit(f"The Nosos crates have different commits: {sorted(commits)}")
    return commits.pop()


def has_reparse_point(path: Path) -> bool:
    """Whether Windows leads the path somewhere else, as a junction does. Other systems have no such paths."""
    try:
        attributes = getattr(os.lstat(path), "st_file_attributes", 0)
    except OSError:
        return False
    return bool(attributes & stat.FILE_ATTRIBUTE_REPARSE_POINT)


def is_link(path: Path) -> bool:
    # Path.is_junction came with Python 3.12.
    return path.is_symlink() or getattr(path, "is_junction", lambda: False)() or has_reparse_point(path)


def check_replaceable(folder: Path) -> None:
    """Stop unless the folder is absent, has the fonts of an earlier run, or has no files."""
    if not os.path.lexists(folder):
        return
    if is_link(folder) or not folder.is_dir():
        raise FileExistsError(f"{folder} is not a folder of its own")
    files = [path for path in folder.rglob("*") if is_link(path) or not path.is_dir()]
    # rust-cache deletes the files in target/ before it saves, and keeps the folders.
    if not files:
        return
    git = folder / ".git"
    sparse = git / "info/sparse-checkout"
    if (git / "config").is_file() and sparse.is_file():
        lines = {line.strip() for line in sparse.read_text(encoding="utf-8", errors="replace").splitlines()} - {""}
        ours = lines and lines <= {FONTS, f"/{FONTS}"}
        if ours and all(git in path.parents or folder / FONTS in path.parents for path in files):
            return
    raise FileExistsError(f"{folder} has files that are not the fonts of an earlier run")


def remove(folder: Path) -> None:
    """Remove a folder with a Git repository. Windows does not delete the files that Git made read-only."""
    def retry(func, path, error) -> None:
        error = error[1] if isinstance(error, tuple) else error
        if not isinstance(error, PermissionError):
            raise error
        # Not for a link, which would pass its new mode on to its target.
        mode = os.lstat(path).st_mode
        if not stat.S_ISREG(mode) or mode & stat.S_IWRITE:
            raise error
        os.chmod(path, stat.S_IMODE(mode) | stat.S_IWRITE)
        func(path)

    # Python 3.12 has a new name for the handler, and warns about the old one.
    shutil.rmtree(folder, **{"onexc" if sys.version_info >= (3, 12) else "onerror": retry})


def fetch(source: str, commit: str, folder: Path) -> None:
    check_replaceable(folder)
    folder.parent.mkdir(parents=True, exist_ok=True)
    # Beside the folder, so the move stays on one disk. A fetch that fails changes nothing.
    with tempfile.TemporaryDirectory(dir=folder.parent, prefix=".nosos-fonts-") as beside:
        staged = Path(beside, "fonts")
        staged.mkdir()

        def git(*command: str) -> str:
            return subprocess.run(["git", "-C", staged, *command], check=True, text=True, stdout=subprocess.PIPE).stdout.strip()

        git("init", "--quiet")
        # Without --no-cone the files at the top and in nosos-text/ come too.
        git("sparse-checkout", "set", "--no-cone", FONTS)
        # By commit, so a branch or tag that moves changes nothing.
        git("remote", "add", "origin", source)
        git("fetch", "--quiet", "--depth=1", "--filter=blob:none", "origin", commit)
        git("checkout", "--quiet", "--detach", commit)
        if git("rev-parse", "HEAD") != commit:
            raise SystemExit(f"{folder} is not at {commit}")
        # Not in the temporary folder, which is deleted even if the old fonts could not come back.
        old = folder.with_name(f"{Path(beside).name}-old")
        replaces = folder.exists()
        if replaces:
            os.replace(folder, old)
        try:
            os.replace(staged, folder)
        except BaseException:
            if replaces:
                os.replace(old, folder)
            raise
        if replaces:
            remove(old)
    print(f"Fonts of Nosos at {commit}")


if __name__ == "__main__":
    if len(sys.argv) != 2:
        raise SystemExit(__doc__)
    fetch(NOSOS, pinned(MANIFEST.read_text(encoding="utf-8")), Path(sys.argv[1]))
