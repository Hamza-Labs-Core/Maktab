"""Website-only checks. Run from the repo root with Playwright Chromium installed."""
import json
import os
from pathlib import Path
import re
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor

from playwright.sync_api import sync_playwright
from downloads import APPS, DATA, PAGE, SYSTEMS, render

html = PAGE.read_text(encoding="utf8")
data = json.loads(DATA.read_text())
assert render(html, data) == html
assert not re.search(r'#downloads["\x27]|\.(msi|deb|rpm|appimage|dmg)\b|notarized|portable|universal|(?:windows|linux)[ -]arm64', html, re.I)
urls = re.findall(r'href="(https://github.com/Hamza-Labs-Core/[^"]+/releases/[^"]+/[^"]+)"', html)
assert len(set(urls)) == len(urls) == 24 + int(bool(data["setupRepo"]))


def head(url):
    # curl -I keeps HEAD across redirects. Never request a file body.
    status = subprocess.check_output([
        "curl", "--head", "--location", "--silent", "--show-error", "--retry", "2",
        "--max-time", "45", "--output", "NUL" if sys.platform == "win32" else "/dev/null",
        "--write-out", "%{http_code}", url], text=True)
    print(status, url.split("/")[-1], url.split("/")[4])
    assert status == "200", url


def browser_checks(browser):
    page = browser.new_page(java_script_enabled=False)
    page.goto(PAGE.as_uri())
    assert page.locator(".dl-app-btn:visible").count() == 18
    assert page.locator(".checksum:visible").count() == 6
    page.close()
    errors = []
    for width in [1440, 390]:
        for theme in ["dark", "light"]:
            page = browser.new_page(viewport={"width": width, "height": 900}, color_scheme=theme)
            page.on("pageerror", lambda exc: errors.append(str(exc)))
            page.route("https://api.github.com/**", lambda route: route.fulfill(status=403))
            page.add_init_script("Object.defineProperty(navigator,'userAgentData',{value:undefined})")
            page.add_init_script("Object.defineProperty(navigator,'platform',{value:'Linux x86_64'})")
            page.goto(PAGE.as_uri())
            assert not errors, errors
            assert page.locator("html").get_attribute("data-theme") == theme
            assert page.locator('[data-os="linux"]').get_attribute("aria-selected") == "true"
            for lang in ["ar", "en"]:
                if lang == "en":
                    page.locator("#lang-toggle").click()
                assert page.locator("html").get_attribute("dir") == ("rtl" if lang == "ar" else "ltr")
                for app in APPS.keys() - {"Bareed"}:
                    slug = app.lower()
                    shot = page.locator(f"#{slug}-shot")
                    assert shot.get_attribute("src") == f"assets/ui/{slug}-{lang}-{theme}.webp"
                    assert shot.evaluate("async img => { img.loading = 'eager'; await img.decode(); return img.naturalWidth === 1440 && !!img.alt }")
                for os in SYSTEMS:
                    page.locator(f'[data-os="{os}"]').click()
                    assert page.locator(".dl-app-btn:visible").count() == 6
                    for app in APPS:
                        card = page.locator(f'[data-repo="{app}"]')
                        assert card.locator(".dl-app-name").inner_text() == (app if lang == "en" else APPS[app])
                        assert card.locator(".dl-app-btn:visible").get_attribute("href") == data["apps"][app]["files"][os]["url"]
                page.keyboard.press("Home")
                assert page.locator('[data-os="windows"]').get_attribute("aria-selected") == "true"
                page.keyboard.press("Tab")
                assert page.locator(".checksum:focus").count() == 1
                page.keyboard.press("Escape")
                page.evaluate("document.activeElement.blur()")
                page.evaluate("document.fonts.ready")
                style = page.add_style_tag(content=".site-header {visibility:hidden} html {scroll-behavior:auto}")
                page.locator("#download-center").screenshot(path=f"shots/{width}-{theme}-{lang}.png", animations="disabled")
                style.evaluate("el => el.remove()")
            page.close()

    # A complete release replaces all links together, including the checksum.
    page = browser.new_page()
    release = data["apps"]["Bareed"]
    assets = [release["checksums"], *(file["url"] for file in release["files"].values())]
    page.route("https://api.github.com/**", lambda route: route.fulfill(json={
        "tag_name": "v9.9.9", "assets": [
            {"browser_download_url": url.replace(release["tag"][1:], "9.9.9"), "size": 12300000}
            for url in assets]
    }))
    page.goto(PAGE.as_uri())
    page.locator('[data-os="macos"]').click()
    page.wait_for_selector('#get-bareed .checksum[href*="v9.9.9"]')
    assert "12.3 MB" in page.locator("#get-bareed .dl-app-btn:visible").inner_text()
    assert "9.9.9-macos-arm64" in page.locator(".btn-app-dl").last.get_attribute("href")
    assert "9.9.9" not in page.locator("#get-nosos .checksum").get_attribute("href")
    page.close()

    for enabled in [False, True]:
        fixture = render(html, dict(data, setupRepo="Example" if enabled else None, web=enabled))
        page = browser.new_page()
        page.route("https://api.github.com/**", lambda route: route.abort())
        page.add_init_script("""Object.defineProperty(navigator, 'userAgentData', {
            value: { platform:'Windows', getHighEntropyValues:async()=>({architecture:'arm'}) }
        })""")
        page.route(PAGE.as_uri(), lambda route: route.fulfill(body=fixture, content_type="text/html; charset=utf-8"))
        page.goto(PAGE.as_uri())
        assert page.locator("#availability").is_visible()
        assert page.locator("[data-system]:visible").count() == 0
        assert page.locator("[data-web][href]").count() == (8 if enabled else 0)
        for os in SYSTEMS:
            page.locator(f'[data-os="{os}"]').click()
            assert page.locator(".suite-bundle-box a:visible").count() == int(enabled and os == "windows")
        page.close()
    assert not errors, errors


def app_checks(browser):
    from apps import COPY, OUTPUT, build
    build(check=True)
    axe = Path(os.environ.get("AXE_PATH", "node_modules/axe-core/axe.min.js"))
    # Exercise a desktop browser with hardware hints and a phone without them.
    for ua, platform, arch, expected in [
        ("Windows NT 10.0 Win64", "Windows", "x86", "windows"),
        ("Macintosh", "macOS", "arm", "macos"),
        ("Macintosh", "macOS", "x86", None),
        ("Android Mobile", "Android", "arm", None),
        ("Unknown", "Unknown", "x86", None),
    ]:
        page = browser.new_page(user_agent=ua)
        page.add_init_script(f"""Object.defineProperty(navigator, 'userAgentData', {{value: {{
            getHighEntropyValues: async () => ({{platform:'{platform}', architecture:'{arch}', bitness:'64'}})
        }}}})""")
        page.goto((OUTPUT / "nosos/index.html").as_uri())
        target = data["apps"]["Nosos"]["files"][expected]["url"] if expected else "#downloads"
        assert page.locator("#primary").get_attribute("href") == target
        page.close()

    for app in COPY:
        slug = app.lower()
        directory = OUTPUT / slug
        info = data["apps"][app]
        for lang in ["en", "ar"]:
            path = directory / ("ar/index.html" if lang == "ar" else "index.html")
            for width in [390, 1440]:
                for theme in ["dark", "light"]:
                    errors = []
                    page = browser.new_page(viewport={"width": width, "height": 900},
                                            color_scheme=theme, user_agent="Android Mobile" if width == 390 else "Linux x86_64")
                    page.on("pageerror", lambda e: errors.append(str(e)))
                    page.on("console", lambda m: errors.append(m.text) if m.type == "error" else None)
                    page.on("requestfailed", lambda r: errors.append(r.url))
                    page.on("request", lambda r: errors.append(r.url) if not r.url.startswith("file:") else None)
                    page.goto(path.as_uri())
                    page.evaluate("document.fonts.ready")
                    assert page.locator("html").get_attribute("lang") == lang
                    assert page.locator("html").get_attribute("dir") == ("rtl" if lang == "ar" else "ltr")
                    assert page.evaluate("document.documentElement.scrollWidth <= innerWidth"), path
                    assert page.locator("img:not([alt]), .editor-frame > img[alt=''], .closeup img[alt='']").count() == 0
                    assert page.evaluate("Array.from(document.images).every(i => i.naturalWidth > 0)")
                    assert page.locator(f".editor-frame .{theme}").is_visible()
                    assert page.locator(f".closeup .{theme}").is_visible()
                    assert page.locator("img:not([width]), img:not([height])").count() == 0
                    assert page.evaluate("Array.from(document.images).filter(i => i.src.endsWith('.webp')).every(i => i.naturalWidth == i.getAttribute('width') && i.naturalHeight == i.getAttribute('height'))")
                    for system, file in info["files"].items():
                        assert page.locator("#" + system).get_attribute("href") == file["url"]
                    target = "#downloads" if width == 390 else info["files"]["linux"]["url"]
                    assert page.locator("#primary").get_attribute("href") == target
                    assert "  " not in page.locator("#primary span").text_content()
                    assert page.locator(".feature-copy").count() == 8
                    assert page.locator("kbd").count() == 3
                    assert page.locator(f'a[href="{info["checksums"]}"]').count() == 1
                    assert page.locator(".app-card").count() == 5
                    for other in APPS.keys() - {app}:
                        suffix = "ar/" if lang == "ar" and other != "Bareed" else ""
                        target = f"https://{other.lower()}.hamzalabs.dev/{suffix}"
                        assert page.locator(f'a[href="{target}"]').count() == 1
                    for href in page.locator("a").evaluate_all("links => links.map(a => a.getAttribute('href'))"):
                        if href.startswith("#"):
                            assert page.locator(href).count() == 1
                        elif not href.startswith("https://"):
                            assert (path.parent / href / "index.html").is_file()
                    page.screenshot(path=f"shots/{slug}-{width}-{theme}-{lang}.png", full_page=True)
                    page.add_script_tag(path=axe)
                    violations = page.evaluate("""async () => (await axe.run(document, {
                        runOnly: ['color-contrast', 'link-name', 'image-alt']
                    })).violations.map(v => v.nodes.map(n => [n.target, n.failureSummary]))""")
                    assert not violations, (path, theme, violations)
                    page.locator("#theme").check()
                    assert not page.locator(f".editor-frame .{theme}").is_visible()
                    assert not errors, errors
                    page.close()
            page = browser.new_page(java_script_enabled=False)
            page.goto(path.as_uri())
            assert page.locator(".platform-btn:visible").count() == 3
            assert page.locator("#primary").get_attribute("href") == "#downloads"
            page.close()



if __name__ == "__main__":
    with ThreadPoolExecutor(5) as pool:
        sources = [f"https://github.com/Hamza-Labs-Core/{app}" for app in APPS if app != "Bareed"]
        notes = [f"{repo}/releases/tag/{data['apps'][repo.split('/')[-1]]['tag']}" for repo in sources]
        checks = pool.map(head, urls + sources + notes)
        with sync_playwright() as playwright:
            browser = playwright.chromium.launch()
            app_checks(browser)
            browser_checks(browser)
            browser.close()
        list(checks)
