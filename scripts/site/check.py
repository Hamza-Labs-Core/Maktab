"""Website-only checks. Run from the repo root with Playwright Chromium installed."""
import json
import os
from pathlib import Path
import re
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor

from playwright.sync_api import sync_playwright
from crops import bounds
from downloads import APPS, DATA, PAGE, SYSTEMS, render

html = PAGE.read_text(encoding="utf8")
data = json.loads(DATA.read_text())
assert render(html, data) == html
assert not re.search(r'\.(msi|deb|rpm|appimage|dmg)\b|notarized|portable|universal|(?:windows|linux)[ -]arm64', html, re.I)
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


def pictures(browser):
    import base64
    page = browser.new_page()
    paths = list((PAGE.parent / "assets/ui").glob("*.webp"))
    assets = Path(__file__).with_name("assets")
    paths.extend(assets.glob("*-??-*.webp"))
    paths.extend((assets / "extra").glob("*.webp"))
    paths.extend((assets / "hero").glob("*.webp"))
    finished = (assets / "hero/nosos-ar-dark.webp").is_file()
    for path in sorted(paths):
        app, lang, mode = path.stem.split("-")
        detail = path.parent == assets
        if finished and path.parent.name != "ui" and app in ("nosos", "shara2e7", "wathaeq"):
            # Prove the paper or slide came from the matching theme and language.
            # Test the chrome on that full window below, not white paper or slide art.
            parent = PAGE.parent / "assets/ui" / path.name
            kind = "detail" if detail else path.parent.name
            box = bounds(app.capitalize(), lang, kind)
            assert page.evaluate("""async ([sources, [x,y,w,h]]) => {
              const canvas = document.createElement("canvas");
              canvas.width = w; canvas.height = h;
              const context = canvas.getContext("2d");
              const [original, crop] = await Promise.all(sources.map(async data => {
                const img = new Image();
                img.src = "data:image/webp;base64," + data;
                await img.decode();
                return img;
              }));
              if (crop.width !== w || crop.height !== h) return false;
              context.drawImage(original,-x,-y);
              const pixels = context.getImageData(0,0,w,h).data;
              context.drawImage(crop,0,0);
              const actual = context.getImageData(0,0,w,h).data;
              return pixels.every((v,i) => v === actual[i]);
            }""", [[base64.b64encode(f.read_bytes()).decode() for f in (parent, path)], box]), path
            continue
        # Measure the real window chrome around paper, never the paper itself.
        region = "all"
        if app == "shara2e7" or (app == "nosos" and not detail):
            region = "toolbar"
        if not detail and app == "wathaeq":
            region = "right" if lang == "ar" else "left"
        mean = page.evaluate("""async ([src, region]) => {
          const img = new Image();
          img.src = 'data:image/webp;base64,' + src;
          await img.decode();
          const c = document.createElement('canvas');
          c.width = img.width; c.height = img.height;
          const ctx = c.getContext('2d');
          ctx.drawImage(img,0,0);
          const side = ['left','right'].includes(region);
          const pixels = ctx.getImageData(region === 'right' ? img.width-85 : 0, 0,
            side ? 85 : img.width, side ? 34 : region === 'toolbar' ? 80 : img.height).data;
          let sum = 0;
          for(let i=0;i<pixels.length;i+=4)
            sum += .299*pixels[i] + .587*pixels[i+1] + .114*pixels[i+2];
          return sum * 4 / pixels.length;
        }""", [base64.b64encode(path.read_bytes()).decode(), region])
        print(path.parent.name, path.stem, region, round(mean, 2))
        assert mean < 70 if mode == "dark" else mean > 200, (path, mean)
    page.close()


def check_measurements(page, app, lang, width):
    source = json.loads(Path(__file__).with_name("measurements.json").read_text(encoding="utf8"))
    ar = lang == "ar"
    if not app:
        expected = [f"https://{key.lower()}.hamzalabs.dev/{'ar/' if ar else ''}#measurements"
                    for key in source["apps"]]
        assert page.locator(".results-links a:visible").evaluate_all("a => a.map(x => x.href)") == expected
        return

    cases = source["apps"][app]
    maximum = max(ms for case in cases for ms in case["ms"].values())
    charts = page.locator(".timing:visible").evaluate_all("""sections => sections.map(s => ({
      title: s.querySelector("h2").innerText,
      method: s.querySelector(".method")?.innerText,
      rows: [...s.querySelectorAll("li")].map(row => {
        const track = row.querySelector(".track"), bar = track.firstElementChild.getBoundingClientRect();
        const frame = track.getBoundingClientRect();
        const bold = [".program", ".elapsed"].every(sel => Number(getComputedStyle(row.querySelector(sel)).fontWeight) >= 700);
        return [row.querySelector(".program").innerText, row.querySelector(".elapsed").innerText,
                bold, getComputedStyle(track.firstElementChild).backgroundColor,
                track.clientWidth, bar.width, bar.left - frame.left, frame.right - bar.right];
      })
    }))""")
    assert len(charts) == len(cases)
    assert page.locator(".method:visible").count() == len(cases)
    scales = set()
    for chart, case in zip(charts, cases):
        title = chart["title"]
        assert case["format"] in title
        assert re.findall(r"[0-9]+(?:[,.][0-9]+)*", title.removeprefix(app)) == [
            f'{case["count"]:,}', f'{case["ms"][app] / 1000:g}']
        assert f'{case["ms"][app] / 1000:g}' + (" ثانية" if ar else " s") in title
        if case.get("first_sample"):
            assert ("أول قياس" if ar else "first check") in title
        method = chart["method"]
        if "export" in case:
            terms = ["مستقلة", "الوسيط"] if ar else ["Separate", "median"]
            terms.append(str(case["count"]))
        else:
            terms = ["لينكس", "الوسيط", "تجريبي", "للتحرير", "تمهيدي", "أول محتوى"] if ar else [
                "Linux", "Median", "warm", "synthetic", "showed the first content", "editing"]
            terms.append(str(source["launches"]))
            if "LibreOffice" in case["ms"]:
                terms += ["LibreOffice", "وضع العرض" if ar else "view mode"]
        assert method and all(term in method for term in terms), (app, method)
        assert len(chart["rows"]) == len(case["ms"])
        colors = set()
        for row, (name, value) in zip(chart["rows"], case["ms"].items()):
            label, elapsed, bold, color, span, length, left, right = row
            assert label == (APPS.get(name, name) if ar else name)
            assert bold == (name == app)
            colors.add(color)
            expected = f"{value / 1000:g}" + (" ثانية" if ar else " s")
            if name == case.get("first_sample"):
                expected = ("عند أول قياس، " if ar else "At the first check, ") + expected
            assert elapsed == expected, (name, elapsed)
            assert span > 0 and abs(length - span * value / maximum) < 1
            assert abs((right if ar else left) - 2) < 1
            scales.add(span)
        assert len(colors) == 2
    assert len(scales) == 1
    if width == 390:
        summary = page.locator("#measurements summary")
        summary.press("Enter")
        link = page.locator("#measurements details a")
        assert link.is_visible() and link.get_attribute("href") == source["source"]
        assert page.evaluate("document.documentElement.scrollWidth <= innerWidth")
        summary.press("Enter")



def browser_checks(browser):
    from apps import COPY, OUTPUT, build
    build(check=True)
    pictures(browser)
    assert render(render(html, dict(data, setupRepo="Example")), data) == html
    axe = Path(os.environ.get("AXE_PATH", "node_modules/axe-core/axe.min.js"))
    measure = Path(__file__).with_name("measure.js").read_text()
    for ua, platform, arch, expected in [
        ("Mozilla/5.0 (X11; Linux x86_64) Chrome/131.0", "Linux", "x86", "linux"),
        ("Mozilla/5.0 (Windows NT 10.0; Win64; x64)", "Windows", "arm", None),
        ("Windows NT 10.0 Win64", "Windows", "x86", "windows"),
        ("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) Chrome/131.0", "macOS", "arm", "macos"),
        ("Macintosh", "macOS", "x86", None),
        ("Linux x86_64 Android Mobile", "Android", "arm", None),
        ("iPhone like Mac OS X Mobile", "macOS", "arm", None),
        ("iPad Macintosh", "macOS", "arm", None),
        ("Unknown", "Unknown", "x86", None),
    ]:
        page = browser.new_page(user_agent=ua)
        page.add_init_script(f"""Object.defineProperty(navigator, 'userAgentData', {{value: {{
            getHighEntropyValues: async () => ({{platform:'{platform}', architecture:'{arch}', bitness:'64'}})
        }}}})""")
        for app in COPY:
            for ar in (True, False):
                path = OUTPUT / app.lower() / ("ar/index.html" if ar else "index.html")
                page.goto(path.as_uri())
                target = data["apps"][app]["files"][expected]["url"] if expected else "#downloads"
                primary = page.locator("#primary")
                assert primary.get_attribute("href") == target, (app, ua)
                label = primary.inner_text()
                if expected:
                    assert SYSTEMS[expected][0] in label, label
                else:
                    assert label == (f"تنزيل تطبيق {APPS[app]} ↓" if ar else f"Download {app} ↓"), label
                if ar:
                    assert not re.search(r"\.[a-z]+\.", page.locator("main").inner_text())
                    for ext in page.locator("bdi").all():
                        if ext.inner_text().startswith("."):
                            assert ext.get_attribute("dir") == "ltr"
        page.close()

    for app in [None, *COPY]:
        slug = app.lower() if app else "home"
        for mode in ("dark", "light"):
            ratios = []
            for lang in ("ar", "en"):
                path = OUTPUT / slug / ("ar/index.html" if lang == "ar" else "index.html") if app else PAGE
                apps = [app] if app else APPS
                page = browser.new_page(java_script_enabled=False)
                page.goto(path.as_uri())
                assert page.locator(".platform:visible").count() == len(apps) * 3
                page.close()
                errors = []
                page = browser.new_page(color_scheme=mode, user_agent="Linux x86_64", reduced_motion="reduce",
                                        viewport={"width": 360, "height": 900})
                page.on("pageerror", lambda exc: errors.append(str(exc)))
                page.route("https://**/*", lambda r: (errors.append(r.request.url), r.abort()))
                page.goto(path.as_uri())
                if not app and lang == "en":
                    page.locator("#language").click()
                assert page.locator("html").get_attribute("lang") == lang
                assert page.locator("html").get_attribute("dir") == ("rtl" if lang == "ar" else "ltr")
                assert page.locator("html").get_attribute("data-theme") == mode
                for key in apps:
                    info = data["apps"][key]
                    group = page.locator("#downloads" if app else "#get-" + key.lower())
                    for system, file in info["files"].items():
                        assert group.locator(f'[data-system="{system}"]').get_attribute("href") == file["url"]
                    assert group.locator(".checksum").get_attribute("href") == info["checksums"]
                if app:
                    assert page.locator("#primary").get_attribute("href") == "#downloads"
                    assert page.locator("nav a").count() == 5
                for href in page.locator("a").evaluate_all("els => els.map(a=>a.getAttribute('href'))"):
                    if href.startswith("#"):
                        assert page.locator(href).count() == 1
                    elif not href.startswith("https://"):
                        file = path.parent / href
                        assert file.is_file() or (file / "index.html").is_file()
                page.add_script_tag(path=axe)
                for width in [360, 390, 768, 1024, 1280, 1440, 1920]:
                    page.set_viewport_size(dict(width=width, height=900))
                    if width == 768 and app:
                        page.reload()
                        page.add_script_tag(path=axe)
                        assert page.locator("#primary").get_attribute("href") == info["files"]["linux"]["url"]
                    assert "?" not in page.locator("body").inner_text()
                    check_measurements(page, app, lang, width)
                    for index in range(len(apps)):
                        if not app:
                            if index == 0:
                                page.locator("#tab-nosos").press("Home")
                            else:
                                page.keyboard.press("ArrowLeft" if lang == "ar" else "ArrowRight")
                            panel = page.locator('[role=tabpanel]:visible')
                            assert panel.count() == 1 and panel.get_attribute("aria-labelledby") == page.locator(":focus").get_attribute("id")
                        page.evaluate("document.fonts.ready")
                        assert page.evaluate("document.documentElement.scrollWidth <= innerWidth"), (path, width)
                        shots = page.locator(".picture:visible img")
                        missing = not app and index == 5 and lang == "ar" and mode == "dark"
                        if not app:
                            visible = panel.locator(".picture:visible").count()
                            assert visible == 0 if missing else visible >= 1
                            active = panel.get_attribute("id").removeprefix("show-")
                            action = page.locator("#choices .btn:visible")
                            assert action.get_attribute("href") == "#get-" + active
                            expected = 5 if lang == "ar" and mode == "dark" else 6
                            assert page.locator(".product .picture:visible").count() == expected
                            if width in (390, 1440):
                                assert page.evaluate("document.body.scrollHeight") <= (9500 if width == 390 else 6500)
                        else:
                            assert page.locator(".story .picture:visible").count() == 1
                            assert page.locator("kbd").count() == 3
                            assert page.locator(".license").evaluate("""el =>
                              getComputedStyle(el).direction === 'ltr' && el.getClientRects().length === 1""")
                            if width in (1280, 1440):
                                lines = page.locator("h1").evaluate("h => h.offsetHeight / parseFloat(getComputedStyle(h).lineHeight)")
                                assert lines < 2.1, (path, width, lines)
                        assert shots.evaluate_all("""async (imgs, [mode,lang,home]) => {
                          for(const img of imgs){
                            img.loading='eager'; await img.decode();
                            if(!img.alt || !img.src.endsWith(mode+'.webp') ||
                              (home && !img.src.includes('-'+lang+'-')) ||
                              img.naturalWidth != img.getAttribute('width') ||
                              img.naturalHeight != img.getAttribute('height')) return false;
                          }
                          return true;
                        }""", [mode, lang, not app])
                        ratios.append(page.evaluate(measure))
                        if width in (390, 768, 1440) and not index:
                            page.evaluate("document.activeElement.blur(); scrollTo(0,0)")
                            page.screenshot(path=f"shots/{slug}-{width}-{mode}-{lang}.png", full_page=True)
                            violations = page.evaluate("""async () => (await axe.run(document, {
                              runOnly:['wcag2a','wcag2aa','wcag21a','wcag21aa']
                            })).violations.map(v=>[v.id,v.nodes.map(n=>n.target)])""")
                            assert not violations, (path, violations)
                            if not app:
                                page.locator("#tab-nosos").focus()
                page.locator("#theme").click()
                assert page.locator("html").get_attribute("data-theme") != mode
                assert not errors, errors
                page.close()
            print(slug, mode, {k: round(min(r[k] for r in ratios), 3) for k in ratios[0]})



if __name__ == "__main__":
    with ThreadPoolExecutor(5) as pool:
        sources = [f"https://github.com/Hamza-Labs-Core/{app}" for app in APPS if app != "Bareed"]
        notes = [f"{repo}/releases/tag/{data['apps'][repo.split('/')[-1]]['tag']}" for repo in sources]
        checks = pool.map(head, urls + sources + notes)
        with sync_playwright() as playwright:
            browser = playwright.chromium.launch(headless=True)
            browser_checks(browser)
            browser.close()
        list(checks)
