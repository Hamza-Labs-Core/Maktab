"""Run with --refresh to read the latest GitHub releases, then regenerate website/ and sites/.

A release counts only when it is complete: published, not a prerelease, every file
answers with its size, and SHA256SUMS.txt (and release.json, where the app has one)
agree with what GitHub stored. Anything else raises Problem.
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


def latest(repo: str) -> dict:
    """The newest release of an app or of Maktab Setup, once every part of it is there."""
    _, body = get(f"https://api.github.com/repos/Hamza-Labs-Core/{repo}/releases/latest", token=os.environ.get("GH_TOKEN"))
    try:
        release = json.loads(body)
        return check_release(repo, release)
    except (KeyError, TypeError, ValueError, AttributeError) as e:
        raise Problem(f"unexpected answer: {type(e).__name__} {e}") from e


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


def resolve(base: dict) -> tuple[dict, list[str]]:
    """The newest complete releases. An app keeps its version from base when its latest
    release is older, incomplete or does not answer, and the reason is in the list."""
    def one(repo: str, old: dict) -> tuple[dict, str | None]:
        try:
            found = latest(repo)
            if newer(found, old) is not found:
                raise Problem(f"the latest release is {found['tag']}, which is older")
            return found, None
        except Problem as e:
            return old, f"{repo} stays at {old['tag']}: {e}"

    entries = {**base["apps"], SETUP: base["setup"]}
    with ThreadPoolExecutor(4) as pool:
        results = dict(zip(entries, pool.map(one, entries, entries.values())))
    data = {"web": base["web"], "apps": {app: results[app][0] for app in APPS}, "setup": results[SETUP][0]}
    return data, [problem for _, problem in results.values() if problem]


def read() -> dict:
    return json.loads(DATA.read_text(encoding="utf-8"))


def write(data: dict) -> None:
    if not valid(data):
        raise SystemExit("The download data is not complete")
    DATA.write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8", newline="\n")


def main() -> None:
    if "--refresh" in sys.argv:
        data, problems = resolve(read())
        for app, entry in [*data["apps"].items(), (SETUP, data["setup"])]:
            print(app, entry["tag"])
        if problems:
            raise SystemExit("\n".join(problems))
        write(data)
    import apps
    apps.build(check="--check" in sys.argv)


if __name__ == "__main__":
    main()
