"""Website-only checks. Run from the repo root with Playwright Chromium installed."""
import json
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


if __name__ == "__main__":
    with ThreadPoolExecutor(5) as pool:
        checks = pool.map(head, urls)
        with sync_playwright() as playwright:
            browser = playwright.chromium.launch()
            browser_checks(browser)
            browser.close()
        list(checks)
