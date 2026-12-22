"""Run with --refresh to query releases, or without arguments to rebake the page."""
import json
import re
import subprocess
import sys
from pathlib import Path
from concurrent.futures import ThreadPoolExecutor

SITE = Path(__file__).resolve().parents[2] / "website"
DATA = SITE / "downloads.json"
PAGE = SITE / "index.html"
APPS = dict(Nosos="نصوص", Jadawel="جداول", Shara2e7="شرائح", Wathaeq="وثائق", Rosoom="رسوم", Bareed="بريد")
SYSTEMS = {
    "windows": ("Windows x64", "windows-x64.exe"),
    "macos": ("macOS arm64", "macos-arm64.tar.gz"),
    "linux": ("Linux x64", "linux-x64.tar.gz"),
}
BASE = "https://github.com/Hamza-Labs-Core/"


def filenames(app, tag):
    assert re.fullmatch(r"v\d+\.\d+\.\d+", tag), tag
    return {os: app + ("Setup" if os == "windows" or app == "Bareed" else "")
            + "-" + tag[1:] + "-" + suffix for os, (_, suffix) in SYSTEMS.items()}


def latest(app):
    release = json.loads(subprocess.check_output([
        "gh", "release", "view", "-R", "Hamza-Labs-Core/" + app, "--json", "tagName,assets"]))
    tag = release["tagName"]
    assets = {a["name"]: a for a in release["assets"]}
    print(app, tag, list(assets))
    return dict(tag=tag, checksums=assets["SHA256SUMS.txt"]["url"],
                files={os: dict(url=assets[name]["url"], bytes=assets[name]["size"])
                       for os, name in filenames(app, tag).items()})


def bilingual(en, ar):
    return f'<span class="ar">{ar}</span><span class="en">{en}</span>'


def platforms(app, info, tr):
    tag = info["tag"]
    root = f"{BASE}{app}/releases/download/{tag}/"
    assert info["checksums"] == root + "SHA256SUMS.txt"
    assert info["files"].keys() == SYSTEMS.keys()
    links = []
    for system, name in filenames(app, tag).items():
        file = info["files"][system]
        assert file["url"] == root + name and file["bytes"] > 0
        label = SYSTEMS[system][0]
        size = file["bytes"] / 1_000_000
        package = "EXE" if system == "windows" else "tar.gz"
        action = tr(f"Download {app}", f"تنزيل تطبيق {APPS[app]}")
        links.append(f'''<a class="platform" data-system="{system}" href="{root}{name}">
          <span class="sr">{action}</span><strong dir="ltr">{label}</strong>
          <span dir="ltr">{package} · {size:.1f} MB ↓</span></a>''')
    checksum = tr(f"{app} checksums", f"بصمات تطبيق {APPS[app]}")
    return ('<div class="platforms">' + "\n".join(links) + '</div>'
            f'<a class="checksum" href="{info["checksums"]}">{checksum} <bdi>SHA-256 · {tag}</bdi></a>')


def render(html, data):
    assert set(data["apps"]) == set(APPS)
    blocks = {app: platforms(app, info, bilingual) for app, info in data["apps"].items()}
    blocks["setup"] = ""
    if setup := data["setupRepo"]:
        assert re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9_.-]*", setup)
        url = BASE + setup + "/releases/latest/download/MaktabSetup-windows-x64.exe"
        label = bilingual("Download Maktab", "تنزيل مكتب")
        blocks["setup"] = f'<a href="{url}">{label} <bdi>Windows x64</bdi></a>'
    for marker, content in blocks.items():
        start, end = f"<!-- {marker} -->", f"<!-- /{marker} -->"
        assert html.count(start) == html.count(end) == 1
        html = html.split(start)[0] + start + "\n" + content + "\n" + end + html.split(end)[1]
    return html



if __name__ == "__main__":
    data = json.loads(DATA.read_text())
    if "--refresh" in sys.argv:
        with ThreadPoolExecutor(4) as pool:
            data["apps"] = dict(zip(APPS, pool.map(latest, APPS)))
    page = render(PAGE.read_text(encoding="utf8"), data)
    DATA.write_text(json.dumps(data, indent=2) + "\n")
    PAGE.write_text(page, encoding="utf8")
