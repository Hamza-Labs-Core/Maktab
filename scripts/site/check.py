# -*- coding: utf-8 -*-
"""Website checks run in CI (downloads.yml) and locally.

Checks:
1. Generated website/ and sites/ match scripts/site/apps.py (--check).
2. All 24 release package URLs + source repos + release notes return HTTP 200 via HEAD.
3. Every .webp image passes center document-area luminance (dark < 100, light > 190).
4. Static lint (no banned filler words, no Arabic-Indic digits, no iframes, SHA-256 on downloads only).
5. Headless Playwright matrix across website/ and all 5 sites/<app>/ (AR/EN, dark/light, 390/768/1440 px):
   zero JS errors, zero broken/wrong-theme images, zero horizontal overflow,
   contrast >= 7:1 body and >= 4.5:1 all, optional axe-core WCAG 2.1 AA, and screenshots in shots/*.png.
"""
import ast
from concurrent.futures import ThreadPoolExecutor
import http.server
import json
import os
from pathlib import Path
import re
import socketserver
import subprocess
import sys
import threading
import time

from PIL import Image, ImageStat
from playwright.sync_api import sync_playwright

import apps
from downloads import APPS, DATA, SITE
import pictures

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[1]
SITES_DIR = REPO / "sites"
SHOTS_DIR = REPO / "shots"

CONTRAST_JS = """() => {
  function parseRgb(c) {
    const m = c.match(/rgba?\\((\\d+),\\s*(\\d+),\\s*(\\d+)(?:,\\s*([\\d.]+))?\\)/);
    if (!m) return null;
    return [Number(m[1]), Number(m[2]), Number(m[3]), m[4] === undefined ? 1 : Number(m[4])];
  }
  function blend(fg, bg) {
    const a = fg[3];
    return [fg[0]*a + bg[0]*(1-a), fg[1]*a + bg[1]*(1-a), fg[2]*a + bg[2]*(1-a), 1];
  }
  function effectiveBg(el) {
    const layers = [];
    let cur = el;
    while (cur && cur.nodeType === 1) {
      const c = parseRgb(getComputedStyle(cur).backgroundColor);
      if (c && c[3] > 0) layers.push(c);
      if (c && c[3] >= 0.999) break;
      cur = cur.parentElement;
    }
    let acc = [13, 17, 23, 1];
    for (let i = layers.length - 1; i >= 0; i--) acc = blend(layers[i], acc);
    return acc;
  }
  function lum(rgb) {
    const v = rgb.slice(0,3).map(x => {
      const s = x / 255;
      return s <= 0.04045 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
    });
    return 0.2126*v[0] + 0.7152*v[1] + 0.0722*v[2];
  }
  function ratio(a, b) {
    const l1 = lum(a) + 0.05, l2 = lum(b) + 0.05;
    return Math.max(l1/l2, l2/l1);
  }
  let minBody = 21, minOther = 21;
  const failures = [];
  for (const el of document.querySelectorAll("body *")) {
    const style = getComputedStyle(el);
    if (style.display === "none" || style.visibility === "hidden" || parseFloat(style.opacity) === 0) continue;
    if (!el.getClientRects().length || el.closest(".sr-only, .skip-link, [hidden]")) continue;
    const hasDirectText = [...el.childNodes].some(n => n.nodeType === 3 && n.textContent.trim().length > 0);
    if (!hasDirectText) continue;
    const fg = parseRgb(style.color);
    if (!fg) continue;
    const bg = effectiveBg(el);
    const r = ratio(blend(fg, bg), bg);
    const isMeta = Boolean(el.closest("a, button, .version-pill, .eyebrow, .dev-pill, .nav-dev-tag, .status-tag, .section-kicker, .info-card-num, kbd, figcaption, .plat-arch, .format-tag, .brand-sep"));
    if (isMeta) {
      minOther = Math.min(minOther, r);
      if (r < 4.5) failures.push({kind: "other", r: +r.toFixed(2), text: el.innerText.trim().slice(0, 50)});
    } else {
      minBody = Math.min(minBody, r);
      if (r < 7.0) failures.push({kind: "body", r: +r.toFixed(2), text: el.innerText.trim().slice(0, 50)});
    }
  }
  return {minBody: +minBody.toFixed(2), minOther: +minOther.toFixed(2), failures};
}"""


def head(url: str) -> None:
    status = subprocess.check_output(
        [
            "curl", "--head", "--location", "--silent", "--show-error", "--retry", "2",
            "--max-time", "45", "--output", "NUL" if sys.platform == "win32" else "/dev/null",
            "--write-out", "%{http_code}", url,
        ],
        text=True,
    )
    print(status, url.split("/")[-1], url.split("/")[4])
    assert status == "200", url


def check_images() -> None:
    for path in sorted((HERE / "img").glob("*.webp")):
        im = Image.open(path).convert("RGB")
        w, h = im.size
        box = (int(w * 0.22), int(h * 0.22), int(w * 0.78), int(h * 0.78))
        luma = ImageStat.Stat(im.crop(box).convert("L")).mean[0]
        mode = "dark" if "-dark." in path.name else "light"
        assert (mode == "dark" and luma < 100) or (mode == "light" and luma > 190), (path.name, mode, luma)


def check_pictures_guard() -> None:
    """Enforce that detail pictures are only made by one uncut crop() + resize from a single table."""
    src = (HERE / "pictures.py").read_text(encoding="utf-8")
    tree = ast.parse(src, filename="pictures.py")
    forbidden_calls = {"paste", "new", "alpha_composite", "composite", "blend", "ImageDraw"}
    for node in ast.walk(tree):
        if isinstance(node, ast.Attribute) and node.attr in forbidden_calls:
            raise AssertionError(f"pictures.py must not composite or retouch images (found .{node.attr})")
        if isinstance(node, ast.Name) and node.id in forbidden_calls:
            raise AssertionError(f"pictures.py must not composite or retouch images (found {node.id})")
    crop_fn = next(
        (n for n in tree.body if isinstance(n, ast.FunctionDef) and n.name == "crop_detail"),
        None,
    )
    assert crop_fn is not None, "pictures.py must define crop_detail()"
    crop_calls = [
        n for n in ast.walk(crop_fn)
        if isinstance(n, ast.Call) and isinstance(n.func, ast.Attribute) and n.func.attr == "crop"
    ]
    assert len(crop_calls) == 1, f"crop_detail() must perform exactly one crop() call, found {len(crop_calls)}"
    assert isinstance(pictures.DETAIL_CROPS, dict) and pictures.DETAIL_CROPS, "DETAIL_CROPS table required"
    for name, entry in pictures.DETAIL_CROPS.items():
        src_name, rect = entry
        src_path = HERE / "img" / src_name
        assert src_path.is_file(), f"DETAIL_CROPS[{name!r}] missing source {src_name}"
        x0, y0, x1, y1 = rect
        with Image.open(src_path) as im:
            assert 0 <= x0 < x1 <= im.width and 0 <= y0 < y1 <= im.height, (name, rect, im.size)


def check_iso() -> None:
    assert apps.iso("ملفات DOCX و.drawio.") == 'ملفات <bdi class="ltr">DOCX</bdi> و<bdi class="ltr">.drawio</bdi>.'
    assert apps.iso("اختصار Ctrl+Shift+R في Windows.") == 'اختصار <bdi class="ltr">Ctrl+Shift+R</bdi> في <bdi class="ltr">Windows</bdi>.'
    assert apps.iso("على bareed.hamzalabs.dev.") == 'على <bdi class="ltr">bareed.hamzalabs.dev</bdi>.'
    hostile = "A+" + "++" * 50_000 + "!"
    t0 = time.perf_counter()
    out = apps.iso(hostile)
    elapsed = time.perf_counter() - t0
    assert elapsed < 0.5, f"iso() took too long on hostile input: {elapsed:.3f}s"
    assert out.startswith('<bdi class="ltr">A+') and out.endswith("</bdi>!")


def check_lint() -> None:
    banned = [
        r"\bpowerful\b", r"\bseamless\b", r"\binstant\b", r"\bfastest\b",
        r"كمبيوتر", r"حاسوب", r"عميل بريد", r"[٠١٢٣٤٥٦٧٨٩]", r"<iframe",
        r"\.(msi|deb|rpm|appimage|dmg)\b",
    ]
    pages = list(SITE.rglob("*.html")) + list(SITES_DIR.rglob("*.html"))
    for p in pages:
        text = p.read_text(encoding="utf-8")
        for pat in banned:
            m = re.search(pat, text, re.I)
            assert not m, f"{p}: matched banned pattern {pat!r}: {m.group(0)!r}"
        if p.parent.name != "downloads":
            assert not re.search(r"SHA-?256", text, re.I), f"{p}: SHA-256 belongs on downloads only"
        shots = re.findall(r'data-shot="([^"]+)"', text)
        assert len(shots) == len(set(shots)), f"{p}: duplicate data-shot on one page: {shots}"
    for js_file in [HERE / "site.js", SITE / "site.js"] + [SITES_DIR / s / "site.js" for s in apps.STANDALONE_SLUGS]:
        js_text = js_file.read_text(encoding="utf-8")
        assert "innerHTML" not in js_text, f"{js_file}: must not use innerHTML"


def serve(directory: Path):
    class Quiet(http.server.SimpleHTTPRequestHandler):
        def __init__(self, *args, **kwargs):
            super().__init__(*args, directory=str(directory), **kwargs)
        def log_message(self, format, *args):
            pass

    httpd = socketserver.TCPServer(("127.0.0.1", 0), Quiet)
    port = httpd.server_address[1]
    threading.Thread(target=httpd.serve_forever, daemon=True).start()
    return httpd, f"http://127.0.0.1:{port}"


def browser_checks() -> None:
    SHOTS_DIR.mkdir(parents=True, exist_ok=True)
    axe_path = os.environ.get("AXE_PATH") or str(REPO / "node_modules/axe-core/axe.min.js")
    has_axe = Path(axe_path).is_file()

    servers = []
    try:
        suite_srv, suite_base = serve(SITE)
        servers.append(suite_srv)
        app_bases = {}
        for slug in apps.STANDALONE_SLUGS:
            srv, base = serve(SITES_DIR / slug)
            servers.append(srv)
            app_bases[slug] = base

        with sync_playwright() as pw:
            browser = pw.chromium.launch(headless=True)
            for width, height in [(1440, 900), (768, 1024), (390, 844)]:
                ctx = browser.new_context(viewport={"width": width, "height": height})
                page = ctx.new_page()
                errors = []
                page.on("pageerror", lambda e: errors.append(str(e)))

                # Check suite pages
                for route, label in [("", "home"), ("web/", "web"), ("downloads/", "downloads"), ("help/", "help"), ("bareed/", "bareed")]:
                    for lang in ("ar", "en"):
                        for theme in ("dark", "light"):
                            errors.clear()
                            resp = page.goto(f"{suite_base}/{route}?lang={lang}&theme={theme}", wait_until="load")
                            assert resp.status == 200, (route, resp.status)
                            assert not errors, (route, errors)
                            assert page.evaluate("document.documentElement.scrollWidth <= window.innerWidth + 1"), (route, lang, theme, width)
                            bad_imgs = page.evaluate("""async ([theme]) => {
                              const bad = [];
                              for (const img of document.querySelectorAll('img')) {
                                if (getComputedStyle(img).display === 'none' || !img.getClientRects().length || img.closest('[hidden]')) continue;
                                img.loading = 'eager'; try { await img.decode(); } catch {}
                                if (!img.naturalWidth) bad.push('broken:' + img.src);
                                if (img.src.endsWith('.webp') && !img.src.endsWith('-' + theme + '.webp')) bad.push('theme:' + img.src);
                              }
                              return bad;
                            }""", [theme])
                            assert not bad_imgs, (route, lang, theme, bad_imgs)
                            if width in (1440, 390):
                                c = page.evaluate(CONTRAST_JS)
                                assert not c["failures"], (route, lang, theme, width, c["failures"][:5])
                            if width in (390, 768, 1440) and route == "":
                                page.screenshot(path=str(SHOTS_DIR / f"maktab-{width}-{theme}-{lang}.png"), full_page=True)
                                if has_axe and width == 1440:
                                    page.add_script_tag(path=axe_path)
                                    v = page.evaluate("""async () => (await axe.run(document, {runOnly:['wcag2a','wcag2aa','wcag21a','wcag21aa']})).violations.map(x => x.id)""")
                                    assert not v, (route, lang, theme, v)

                # Check 5 standalone app sites
                for slug, base in app_bases.items():
                    for lang, sub in [("en", ""), ("ar", "ar/")]:
                        for theme in ("dark", "light"):
                            errors.clear()
                            resp = page.goto(f"{base}/{sub}?theme={theme}", wait_until="load")
                            assert resp.status == 200, (slug, sub, resp.status)
                            assert not errors, (slug, sub, errors)
                            assert page.locator("html").get_attribute("lang") == lang
                            assert page.evaluate("document.documentElement.scrollWidth <= window.innerWidth + 1"), (slug, lang, theme, width)
                            bad_imgs = page.evaluate("""async ([theme]) => {
                              const bad = [];
                              for (const img of document.querySelectorAll('img')) {
                                if (getComputedStyle(img).display === 'none' || !img.getClientRects().length || img.closest('[hidden]')) continue;
                                img.loading = 'eager'; try { await img.decode(); } catch {}
                                if (!img.naturalWidth) bad.push('broken:' + img.src);
                                if (img.src.endsWith('.webp') && !img.src.endsWith('-' + theme + '.webp')) bad.push('theme:' + img.src);
                              }
                              return bad;
                            }""", [theme])
                            assert not bad_imgs, (slug, lang, theme, bad_imgs)
                            if width in (1440, 390):
                                c = page.evaluate(CONTRAST_JS)
                                assert not c["failures"], (slug, lang, theme, width, c["failures"][:5])
                            if width in (390, 1440):
                                page.screenshot(path=str(SHOTS_DIR / f"{slug}-{width}-{theme}-{lang}.png"), full_page=True)
                                if has_axe and width == 1440:
                                    page.add_script_tag(path=axe_path)
                                    v = page.evaluate("""async () => (await axe.run(document, {runOnly:['wcag2a','wcag2aa','wcag21a','wcag21aa']})).violations.map(x => x.id)""")
                                    assert not v, (slug, lang, theme, v)
                ctx.close()
            browser.close()
    finally:
        for s in servers:
            s.shutdown()


def main() -> None:
    check_iso()
    check_pictures_guard()
    apps.build(check=True)
    check_images()
    check_lint()
    data = json.loads(DATA.read_text(encoding="utf-8"))
    urls = []
    for app_name, info in data["apps"].items():
        urls.append(info["checksums"])
        for f in info["files"].values():
            urls.append(f["url"])
        if app_name != "Bareed":
            urls.append(f"https://github.com/Hamza-Labs-Core/{app_name}")
            urls.append(f"https://github.com/Hamza-Labs-Core/{app_name}/releases/tag/{info['tag']}")
    with ThreadPoolExecutor(6) as pool:
        list(pool.map(head, urls))
    browser_checks()
    print("ALL WEBSITE CHECKS PASSED!")


if __name__ == "__main__":
    main()
