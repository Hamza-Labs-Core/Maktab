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
import tomllib

NOSOS = "https://github.com/Hamza-Labs-Core/Nosos"
CRATES = {"nosos-core", "nosos-render", "nosos-text"}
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


def remove(folder: Path) -> None:
    """Remove a folder with a Git repository. Windows does not delete the files that Git made read-only."""
    def retry(func, path, _error) -> None:
        os.chmod(path, stat.S_IWRITE)
        func(path)

    # Python 3.12 has a new name for the handler, and warns about the old one.
    shutil.rmtree(folder, **{"onexc" if sys.version_info >= (3, 12) else "onerror": retry})


def fetch(source: str, commit: str, folder: Path) -> None:
    def git(*command: str) -> str:
        return subprocess.run(["git", "-C", folder, *command], check=True, text=True, stdout=subprocess.PIPE).stdout.strip()

    # The build cache keeps target/, and with it the fonts of an earlier run.
    if folder.exists():
        remove(folder)
    folder.mkdir(parents=True)
    git("init", "--quiet")
    git("sparse-checkout", "set", "nosos-text/fonts")
    # By commit, so a branch or tag that moves changes nothing.
    git("remote", "add", "origin", source)
    git("fetch", "--quiet", "--depth=1", "--filter=blob:none", "origin", commit)
    git("checkout", "--quiet", "--detach", commit)
    if git("rev-parse", "HEAD") != commit:
        raise SystemExit(f"{folder} is not at {commit}")
    print(f"Fonts of Nosos at {commit}")


if __name__ == "__main__":
    if len(sys.argv) != 2:
        raise SystemExit(__doc__)
    fetch(NOSOS, pinned(MANIFEST.read_text(encoding="utf-8")), Path(sys.argv[1]))
