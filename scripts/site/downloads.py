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
    "macos": ("macOS Apple Silicon", "macos-arm64.tar.gz"),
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


def render(html, data):
    assert set(data["apps"]) == set(APPS)
    cards = []
    for app, ar in APPS.items():
        key = app.lower()
        info = data["apps"][app]
        tag = info["tag"]
        root = f"{BASE}{app}/releases/download/{tag}/"
        assert info["checksums"] == root + "SHA256SUMS.txt"
        assert info["files"].keys() == SYSTEMS.keys()
        links = []
        for os, name in filenames(app, tag).items():
            file = info["files"][os]
            assert file["url"] == root + name and file["bytes"] > 0
            label = SYSTEMS[os][0]
            size = file["bytes"] / 1_000_000
            links.append(f'''              <a class="dl-app-btn" data-system="{os}" href="{root}{name}">
                <span><span data-i18n="dl_verb">تحميل</span> <bdi>{label}</bdi></span><small dir="ltr">{tag} · {size:.1f} MB</small>
              </a>''')
        cards.append(f'''            <article class="dl-app-card" id="get-{key}" data-repo="{app}" style="--app-accent: var(--app-{key})">
              <div class="dl-app-top">
                <div class="dl-app-ident">
                  <img src="icons/{key}.svg" alt="" width="32" height="32">
                  <h4 class="dl-app-name" data-i18n="app_{key}">{ar}</h4>
                </div>
                <a class="checksum icon-btn" href="{info['checksums']}" data-label="checksums" aria-label="بصمات SHA-256">
                  <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" aria-hidden="true"><path d="M10 3 6 21M18 3l-4 18M3 9h18M2 15h18"/></svg>
                </a>
              </div>
              <noscript><a href="{BASE}{app}/releases/latest">أحدث إصدار · Latest release</a></noscript>
{chr(10).join(links)}
            </article>''')
    setup = data["setupRepo"]
    action = ""
    if setup is not None:
        assert re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9_.-]*", setup)
        url = BASE + setup + "/releases/latest/download/MaktabSetup-windows-x64.exe"
        action = f'<a class="btn-primary" data-system="windows" href="{url}" data-i18n="setup_dl">تحميل مثبّت مكتب</a>'
    for marker, content in [("setup", action), ("cards", "\n".join(cards))]:
        start, end = f"<!-- {marker} -->", f"<!-- /{marker} -->"
        html = html.split(start)[0] + start + "\n" + content + "\n          " + end + html.split(end)[1]
    html = re.sub(r'data-i18n="setup_(pending|ready)"[^>]*>[^<]*</p>',
                  'data-i18n="setup_ready">مثبّت واحد لجميع التطبيقات الستة لنظام Windows x64.</p>' if setup else
                  'data-i18n="setup_pending">مثبّت Windows x64 قيد الإعداد. حمّل التطبيقات منفردة أدناه.</p>', html)
    web = 'data-web href="https://maktab.hamzalabs.dev"' if data["web"] else "data-web hidden"
    html = re.sub(r'id="mode-web"( hidden)?', 'id="mode-web"' + ("" if data["web"] else " hidden"), html)
    return re.sub(r'data-web (hidden|href="[^"]+")', web, html)


if __name__ == "__main__":
    data = json.loads(DATA.read_text())
    if "--refresh" in sys.argv:
        with ThreadPoolExecutor(4) as pool:
            data["apps"] = dict(zip(APPS, pool.map(latest, APPS)))
    page = render(PAGE.read_text(encoding="utf8"), data)
    DATA.write_text(json.dumps(data, indent=2) + "\n")
    PAGE.write_text(page, encoding="utf8")
