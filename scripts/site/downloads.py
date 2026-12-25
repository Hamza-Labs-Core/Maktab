"""Run with --refresh to read the latest GitHub releases, then regenerate website/ and sites/.

A release counts only when it is complete: published, not a prerelease, every file
answers with its size, and SHA256SUMS.txt (and release.json, where the app has one)
agree with what GitHub stored. Anything else raises Problem.

The version on offer never goes back, unless GitHub says that it was withdrawn: deleted,
made a draft or a prerelease, or without one of its files in two runs, because a file can
be missing for a moment while it is replaced. Then the newest complete older one is
offered. An error, a rate limit or a timeout says nothing about a release.
"""
import hashlib
from http.client import HTTPException
import json
import os
import re
import sys
import time
import urllib.error
import urllib.request
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from typing import NamedTuple

SITE = Path(__file__).resolve().parents[2] / "website"
DATA = SITE / "downloads.json"
APPS = dict(Nosos="نصوص", Jadawel="جداول", Shara2e7="شرائح", Wathaeq="وثائق", Rosoom="رسوم", Bareed="بريد")
SETUP = "Maktab-Kit"
SYSTEMS = {
    "windows": ("Windows x64", "windows-x64.exe"),
    "macos": ("macOS arm64", "macos-arm64.tar.gz"),
    "linux": ("Linux x64", "linux-x64.tar.gz"),
}
BASE = "https://github.com/Hamza-Labs-Core/"
ERRORS = (urllib.error.URLError, HTTPException, OSError)


class Problem(Exception):
    """A release that must not be offered, or an answer that did not come."""


def filenames(repo: str, tag: str) -> dict[str, str]:
    if repo == SETUP:
        return dict(windows="MaktabSetup-windows-x64.exe", macos="MaktabSetup-macos-arm64.zip", linux="MaktabSetup-linux-x64.tar.gz")
    return {
        os_key: repo + ("Setup" if os_key == "windows" or repo == "Bareed" else "") + "-" + tag[1:] + "-" + suffix
        for os_key, (_, suffix) in SYSTEMS.items()
    }


def sums_files(repo: str) -> dict[str, str]:
    """The checksum file of each system."""
    if repo == SETUP:
        unix = "MaktabSetup-unix-SHA256SUMS.txt"
        return dict(windows="MaktabSetup-SHA256SUMS.txt", macos=unix, linux=unix)
    return dict.fromkeys(SYSTEMS, "SHA256SUMS.txt")


def version(tag: str) -> tuple[int, ...]:
    if not re.fullmatch(r"v\d{1,6}\.\d{1,6}\.\d{1,6}", tag):
        raise Problem(f"{tag!r} is not a version")
    return tuple(map(int, tag[1:].split(".")))


def get(url: str, method: str = "GET", token: str | None = None) -> tuple[dict, bytes]:
    """Headers (lower case) and body of an address that must answer 200."""
    headers = {"User-Agent": "maktab-website"}
    if token:
        headers["Authorization"] = "Bearer " + token
    for attempt in range(3):
        try:
            with urllib.request.urlopen(urllib.request.Request(url, headers=headers, method=method), timeout=30) as answer:
                return {k.lower(): v for k, v in answer.headers.items()}, answer.read()
        except ERRORS as e:
            code = getattr(e, "code", None)
            if attempt == 2 or (code and code < 500 and code != 429):
                raise Problem(f"{url} does not answer: {code or e}") from e
            time.sleep(2 * attempt + 1)


class Lost(Problem):
    """A file of the release on offer is gone, and GitHub does not list it either."""

    def __init__(self, tag: str, name: str):
        super().__init__(f"{tag} has lost {name}")
        self.sighting = f"{tag} {name}"


class StillListed(Problem):
    """A file does not answer, but GitHub lists it."""


def missing(problem: Problem) -> bool:
    """The answer was that there is no such thing, and not that something went wrong."""
    return getattr(problem.__cause__, "code", None) == 404


def api(repo: str, path: str):
    _, body = get(f"https://api.github.com/repos/Hamza-Labs-Core/{repo}/{path}", token=os.environ.get("GH_TOKEN"))
    try:
        return json.loads(body)
    except ValueError as e:
        raise Problem(f"unexpected answer about {repo}: {e}") from e


def latest(repo: str) -> dict:
    """The newest release of an app or of Maktab Setup, once every part of it is there."""
    release = api(repo, "releases/latest")
    try:
        return check_release(repo, release)
    except (KeyError, TypeError, ValueError, AttributeError) as e:
        raise Problem(f"unexpected answer: {type(e).__name__} {e}") from e


def withdrawn(repo: str, entry: dict) -> str | None:
    """Why the release on offer must go, when GitHub clearly says so. Raises Lost when only
    a file is gone, and another Problem when the answer is not clear."""
    tag = entry["tag"]
    try:
        release = api(repo, "releases/tags/" + tag)
    except Problem as e:
        if not missing(e):
            raise
        # The repository must answer, and its list must not have the release either.
        if any(r["tag_name"] == tag and not r["draft"] for r in listed(repo)):
            raise Problem(f"GitHub gives two answers about {tag}") from e
        return "was deleted or is a draft"
    if not isinstance(release, dict) or release.get("tag_name") != tag:
        raise Problem(f"unexpected answer about {tag}")
    if release["draft"] or release["prerelease"]:
        return "is a draft" if release["draft"] else "is a prerelease"
    there = {a["name"] for a in release["assets"]}
    unclear = None
    for file in entry["files"].values():
        name = file["url"].rsplit("/", 1)[-1]
        try:
            get(file["url"], "HEAD")
        except Problem as e:
            if not missing(e):
                raise
            if name not in there:
                raise Lost(tag, name) from e
            unclear = StillListed(f"{name} does not answer, but GitHub lists it")
    if unclear:
        raise unclear
    return None


def listed(repo: str) -> list[dict]:
    found = api(repo, "releases?per_page=100")
    if not isinstance(found, list) or not all(isinstance(r, dict) and {"tag_name", "draft", "prerelease"} <= set(r) for r in found):
        raise Problem(f"unexpected list of releases of {repo}")
    return found


def older(repo: str, tag: str) -> dict:
    """The newest complete release before tag."""
    found = []
    for release in listed(repo):
        if release["draft"] or release["prerelease"] or not re.fullmatch(r"v\d{1,6}\.\d{1,6}\.\d{1,6}", release["tag_name"]):
            continue
        if version(release["tag_name"]) < version(tag):
            found.append(release)
    for release in sorted(found, key=lambda r: version(r["tag_name"]), reverse=True)[:5]:
        try:
            return check_release(repo, release)
        except (Problem, KeyError, TypeError, ValueError, AttributeError) as e:
            print(f"{repo} {release['tag_name']} cannot replace {tag}: {e}")
    raise Problem(f"there is no complete older release to replace {tag}")


def check_release(repo: str, release: dict) -> dict:
    tag = release["tag_name"]
    version(tag)
    if release["draft"] or release["prerelease"]:
        raise Problem(f"{tag} is a draft or a prerelease")
    assets = {a["name"]: a for a in release["assets"]}
    names, sums = filenames(repo, tag), sums_files(repo)
    root = f"{BASE}{repo}/releases/download/{tag}/"

    def digest(name: str) -> str:
        asset = assets.get(name)
        if not asset or asset["state"] != "uploaded" or not asset["size"]:
            raise Problem(f"{tag} has no {name}")
        if asset["browser_download_url"] != root + name or not re.fullmatch(r"sha256:[0-9a-f]{64}", asset["digest"] or ""):
            raise Problem(f"{tag}: unexpected address or checksum of {name}")
        return asset["digest"].removeprefix("sha256:")

    def text(name: str) -> str:
        """A small file of the release, which must be the one GitHub has a checksum of."""
        expected = digest(name)
        _, data = get(root + name)
        if hashlib.sha256(data).hexdigest() != expected:
            raise Problem(f"{tag}: {name} differs from its checksum")
        return data.decode("utf-8")

    listed = {}
    for name in sorted(set(sums.values())):
        for line in text(name).splitlines():
            if m := re.fullmatch(r"([0-9a-f]{64}) [ *](\S+)", line.strip()):
                listed[m[2]] = m[1]
    for name in names.values():
        if listed.get(name) != digest(name):
            raise Problem(f"{tag}: the checksum of {name} is not the one in its checksum file")

    if repo not in ("Bareed", SETUP):
        manifest = json.loads(json.loads(text("release.json"))["body"])
        if manifest["version"] != tag[1:]:
            raise Problem(f"{tag}: release.json is for {manifest['version']}")
        for os_key, name in names.items():
            entry = manifest["assets"][SYSTEMS[os_key][1].split(".")[0]]
            if (entry["filename"], entry["sha256"], entry["size"]) != (name, digest(name), assets[name]["size"]):
                raise Problem(f"{tag}: release.json does not agree on {name}")

    for name in names.values():
        headers, _ = get(root + name, "HEAD")
        if int(headers.get("content-length", -1)) != assets[name]["size"]:
            raise Problem(f"{tag}: {name} does not have its full size")
    return dict(
        tag=tag,
        checksums={os_key: root + name for os_key, name in sums.items()} if repo == SETUP else root + "SHA256SUMS.txt",
        files={
            os_key: dict(url=root + name, bytes=assets[name]["size"], sha256=digest(name))
            for os_key, name in names.items()
        },
    )


def valid(data) -> bool:
    """Whether data has everything the pages show, with addresses of our releases only."""
    try:
        if set(data) != {"web", "apps", "setup"} or data["web"] is not False or list(data["apps"]) != list(APPS):
            return False
        for repo, entry in [*data["apps"].items(), (SETUP, data["setup"])]:
            version(entry["tag"])
            root = f"{BASE}{repo}/releases/download/{entry['tag']}/"
            sums = {os_key: root + name for os_key, name in sums_files(repo).items()}
            if entry["checksums"] != (sums if repo == SETUP else sums["windows"]):
                return False
            names = filenames(repo, entry["tag"])
            if set(entry["files"]) != set(names):
                return False
            for os_key, name in names.items():
                file = entry["files"][os_key]
                if file["url"] != root + name or type(file["bytes"]) is not int or file["bytes"] <= 0:
                    return False
                if not re.fullmatch(r"[0-9a-f]{64}", file["sha256"]):
                    return False
        return True
    except (Problem, KeyError, TypeError, AttributeError):
        return False


def newer(a: dict, b: dict) -> dict:
    """The entry with the higher version. The first one when they are equal."""
    return b if version(b["tag"]) > version(a["tag"]) else a


class Resolved(NamedTuple):
    data: dict
    problems: list[str]
    back: dict[str, str]  # Versions that were withdrawn, by repository
    lost: dict[str, str]  # Files that were gone in this run: "version name"


def resolve(base: dict, seen: dict[str, str] | None = None) -> Resolved:
    """The newest complete releases. An app keeps its version from base when its latest
    release is older, incomplete or does not answer, and the reason is in the list. It goes
    back only when its version was withdrawn. seen has what was lost in an earlier run: a
    lost file counts as a withdrawal only when it was seen before."""
    seen = seen or {}

    def one(repo: str, old: dict) -> tuple[dict, str | None, str | None, str | None]:
        lost = None
        try:
            found = latest(repo)
            if newer(found, old) is found:
                return found, None, None, None
            reason, behind = f"the latest release is {found['tag']}, which is older", True
        except Problem as e:
            reason, behind = str(e), False
        try:
            try:
                why = withdrawn(repo, old)
            except Lost as e:
                lost = e.sighting
                if seen.get(repo) != lost:
                    raise Problem(f"{e}. The next run goes back if it is still gone") from e
                why = str(e).removeprefix(old["tag"] + " ") + " in two runs"
            except StillListed:
                raise
            except Problem:
                # Not clear, so what an earlier run saw still stands.
                lost = seen.get(repo) if seen.get(repo, "").startswith(old["tag"] + " ") else None
                raise
            if why:
                found = older(repo, old["tag"])
                print(f"{repo} goes back to {found['tag']}: {old['tag']} {why}")
                # An older latest release is what a withdrawal looks like. Anything else is a problem of its own.
                return found, None if behind else f"{repo} went back to {found['tag']}: {old['tag']} {why}, and {reason}", old["tag"], None
        except (Problem, KeyError, TypeError) as e:
            reason += f"; {e}"
        return old, f"{repo} stays at {old['tag']}: {reason}", None, lost

    entries = {**base["apps"], SETUP: base["setup"]}
    with ThreadPoolExecutor(4) as pool:
        results = dict(zip(entries, pool.map(one, entries, entries.values())))
    data = {"web": base["web"], "apps": {app: results[app][0] for app in APPS}, "setup": results[SETUP][0]}
    return Resolved(
        data, [r[1] for r in results.values() if r[1]],
        {repo: r[2] for repo, r in results.items() if r[2]}, {repo: r[3] for repo, r in results.items() if r[3]},
    )


def read() -> dict:
    return json.loads(DATA.read_text(encoding="utf-8"))


def write(data: dict) -> None:
    if not valid(data):
        raise SystemExit("The download data is not complete")
    DATA.write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8", newline="\n")


def main() -> None:
    if "--refresh" in sys.argv:
        data, problems, *_ = resolve(read())
        for app, entry in [*data["apps"].items(), (SETUP, data["setup"])]:
            print(app, entry["tag"])
        if problems:
            raise SystemExit("\n".join(problems))
        write(data)
    import apps
    apps.build(check="--check" in sys.argv)


if __name__ == "__main__":
    main()
