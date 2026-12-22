"""Run with --refresh to query GitHub releases, then regenerate website/ and sites/."""
import json
import re
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

SITE = Path(__file__).resolve().parents[2] / "website"
DATA = SITE / "downloads.json"
APPS = dict(Nosos="نصوص", Jadawel="جداول", Shara2e7="شرائح", Wathaeq="وثائق", Rosoom="رسوم", Bareed="بريد")
SYSTEMS = {
    "windows": ("Windows x64", "windows-x64.exe"),
    "macos": ("macOS arm64", "macos-arm64.tar.gz"),
    "linux": ("Linux x64", "linux-x64.tar.gz"),
}
BASE = "https://github.com/Hamza-Labs-Core/"


def filenames(app: str, tag: str) -> dict[str, str]:
    assert re.fullmatch(r"v\d+\.\d+\.\d+", tag), tag
    return {
        os_key: app + ("Setup" if os_key == "windows" or app == "Bareed" else "") + "-" + tag[1:] + "-" + suffix
        for os_key, (_, suffix) in SYSTEMS.items()
    }


def latest(app: str) -> dict:
    release = json.loads(
        subprocess.check_output([
            "gh", "release", "view", "-R", "Hamza-Labs-Core/" + app, "--json", "tagName,assets"
        ])
    )
    tag = release["tagName"]
    assets = {a["name"]: a for a in release["assets"]}
    print(app, tag, list(assets))
    return dict(
        tag=tag,
        checksums=assets["SHA256SUMS.txt"]["url"],
        files={
            os_key: dict(url=assets[name]["url"], bytes=assets[name]["size"])
            for os_key, name in filenames(app, tag).items()
        },
    )


def main() -> None:
    data = json.loads(DATA.read_text(encoding="utf-8"))
    if "--refresh" in sys.argv:
        with ThreadPoolExecutor(4) as pool:
            data["apps"] = dict(zip(APPS, pool.map(latest, APPS)))
        DATA.write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8")
    import apps
    apps.build(check="--check" in sys.argv)


if __name__ == "__main__":
    main()
