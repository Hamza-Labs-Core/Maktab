# -*- coding: utf-8 -*-
"""Website checks run in CI (downloads.yml) and locally.

Checks:
1. iso() linear-time & correctness check.
2. Single-crop image guard: pictures.py never pastes/retouches; DETAIL_CROPS rectangles valid.
3. Generated website/ and sites/ match scripts/site/apps.py (--check).
4. Every .webp image passes center document-area luminance (dark < 100, light > 190),
   excluding transparent 3D icons and opaque dark 3D cover art.
5. Static lint (no banned words, no Arabic-Indic digits, no iframes, SHA-256 on downloads only,
   no duplicate data-shot on one page, zero innerHTML, always-Arabic claim check, OG tags present).
6. All release package URLs, with Maktab Setup, + source repos + release notes return HTTP 200 via HEAD.
7. Headless Playwright matrix across website/ and all 5 sites/<app>/
   at (390, 768, 1440) x dpr(1, 2) and (1920) x dpr(1):
   - zero JS errors, zero broken/wrong-theme images, zero horizontal overflow
   - zero upscaling: naturalWidth >= floor(rect.width * dpr) for every image with 2x (and 3D art),
     and for ALL images at dpr=1; close-ups respect data-max-display-w
   - light mode NEVER displays cover-3d-*.webp; dark mode displays cover-3d-*.webp
   - every [data-arabic-claim="true"] image stays -ar- on both AR and EN and after language toggle
   - contrast >= 7:1 body and >= 4.5:1 all
8. What search engines and share previews read, in check_seo.py.
9. The user guides, in check_guides.py.
"""
import ast
from concurrent.futures import ThreadPoolExecutor
from html.parser import HTMLParser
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
import check_guides
import check_seo
import seo
from downloads import APPS, DATA, SETUP, SITE
import pictures

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[1]
SITES_DIR = REPO / "sites"
SHOTS_DIR = REPO / "shots"

CONTRAST_JS = """() => {
  function parseRgb(c) {
    // color-mix() is reported as color(srgb r g b / a), each from 0 to 1.
    const s = c.match(/color\\(srgb ([\\d.]+) ([\\d.]+) ([\\d.]+)(?: \\/ ([\\d.]+))?\\)/);
    if (s) return [s[1] * 255, s[2] * 255, s[3] * 255, s[4] === undefined ? 1 : Number(s[4])];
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

IMG_CHECK_JS = """async ([theme, dpr, pending2x, fileWidths]) => {
  const pending = new Set(pending2x);
  const bad = [];
  for (const img of document.querySelectorAll('img')) {
    const st = getComputedStyle(img);
    if (st.display === 'none' || st.visibility === 'hidden' || !img.getClientRects().length || img.closest('[hidden]')) continue;
    const rect = img.getBoundingClientRect();
    if (rect.width < 1 || rect.height < 1) continue;
    img.loading = 'eager';
    try { await img.decode(); } catch {}
    const cur = img.currentSrc || img.src;
    if (!img.naturalWidth) { bad.push('broken:' + cur); continue; }
    if (cur.includes('cover-3d-') && theme === 'light') {
      bad.push('dark-cover-in-light:' + cur);
    }
    const shot = img.getAttribute('data-shot');
    if (shot && cur.endsWith('.webp')) {
      const okTheme = cur.endsWith('-' + theme + '.webp') || cur.endsWith('-' + theme + '@2x.webp');
      if (!okTheme) bad.push('theme:' + cur);
      const lang = img.closest('[data-arabic-claim="true"]') ? 'ar' : document.documentElement.lang;
      if (!cur.includes('-' + lang + '-')) bad.push('language:' + cur);
    }
    const maxW = Number(img.getAttribute('data-max-display-w') || 0);
    if (maxW && rect.width > maxW + 1) {
      bad.push(`closeup-cap:${shot || cur} rendered=${rect.width.toFixed(1)} > max=${maxW}`);
    }
    if (cur.endsWith('.webp')) {
      const fname = cur.split('/').pop().split('?')[0];
      const physW = fileWidths[fname] || img.naturalWidth;
      const needed = Math.floor(rect.width * dpr);
      const isPending = Boolean(shot && pending.has(shot)) || (img.id === 'stage-img' && pending.has((cur.match(/img\\/([a-z0-9-]+)-(?:ar|en)-/) || [])[1]));
      if (dpr === 1 || !isPending) {
        if (physW < needed) {
          bad.push(`upscaled:${fname} physical=${physW} < needed=${needed} (css=${rect.width.toFixed(1)} @${dpr}x)`);
        }
      }
    }
  }
  // Arabic-claim runtime check
  for (const claim of document.querySelectorAll('[data-arabic-claim="true"]')) {
    if (claim.closest('[hidden]') || claim.hasAttribute('hidden')) continue;
    const imgs = claim.querySelectorAll('img[data-shot]');
    if (!imgs.length) bad.push('arabic-claim-no-img:' + (claim.id || claim.className));
    for (const img of imgs) {
      const cur = img.currentSrc || img.src;
      if (!cur.includes('-ar-')) bad.push('arabic-claim-not-ar:' + cur);
      if (img.srcset && img.srcset.includes('-en-')) bad.push('arabic-claim-srcset-en:' + img.srcset);
    }
  }
  return bad;
}"""


MOBILE_LAYOUT_JS = r"""() => {
  const issues = [];
  const grid = document.querySelector('.hero-grid');
  if (grid && grid.children.length >= 2) {
    const gr = grid.getBoundingClientRect();
    const r0 = grid.children[0].getBoundingClientRect();
    const r1 = grid.children[1].getBoundingClientRect();
    if (r1.top < r0.bottom - 2) {
      issues.push(`hero-not-stacked: r0.bottom=${r0.bottom.toFixed(1)} r1.top=${r1.top.toFixed(1)}`);
    }
    if (r0.width < gr.width * 0.85 || r1.width < gr.width * 0.85) {
      issues.push(`hero-child-narrow: grid=${gr.width.toFixed(1)} r0=${r0.width.toFixed(1)} r1=${r1.width.toFixed(1)}`);
    }
  }
  for (const pill of document.querySelectorAll('.eyebrow, .dev-pill, .version-pill, .nav-dev-tag, .status-tag')) {
    const st = getComputedStyle(pill);
    if (st.display === 'none' || st.visibility === 'hidden' || !pill.getClientRects().length || pill.closest('[hidden]')) continue;
    const pr = pill.getBoundingClientRect();
    const lh = parseFloat(st.lineHeight) || (parseFloat(st.fontSize) * 1.4);
    const padY = (parseFloat(st.paddingTop) || 0) + (parseFloat(st.paddingBottom) || 0) + (parseFloat(st.borderTopWidth) || 0) + (parseFloat(st.borderBottomWidth) || 0);
    const maxH = lh * 2.25 + padY + 2;
    if (pr.height > maxH) {
      issues.push(`pill-too-tall:${pill.className} h=${pr.height.toFixed(1)} > max=${maxH.toFixed(1)} text=${pill.innerText.trim().slice(0, 40)}`);
    }
  }
  for (const sz of document.querySelectorAll('.btn .btn-size')) {
    const st = getComputedStyle(sz);
    if (st.display === 'none' || st.visibility === 'hidden' || !sz.getClientRects().length || sz.closest('[hidden]')) continue;
    const rects = Array.from(sz.getClientRects());
    const tops = rects.map(r => Math.round(r.top));
    if (Math.max(...tops) - Math.min(...tops) > 2) {
      issues.push(`btn-size-wrapped:${sz.textContent.trim()}`);
    }
  }
  for (const btn of document.querySelectorAll('.btn')) {
    const st = getComputedStyle(btn);
    if (st.display === 'none' || st.visibility === 'hidden' || !btn.getClientRects().length || btn.closest('[hidden]')) continue;
    const walker = document.createTreeWalker(btn, NodeFilter.SHOW_TEXT);
    let node;
    while ((node = walker.nextNode())) {
      const parentEl = node.parentElement;
      if (!parentEl || getComputedStyle(parentEl).display === 'none') continue;
      const txt = node.nodeValue || '';
      const re = /\([^)]+\)/g;
      let m;
      while ((m = re.exec(txt)) !== null) {
        const range = document.createRange();
        range.setStart(node, m.index);
        range.setEnd(node, m.index + m[0].length);
        const rects = Array.from(range.getClientRects()).filter(r => r.width > 0 && r.height > 0);
        if (rects.length > 1) {
          const tops = rects.map(r => r.top);
          if (Math.max(...tops) - Math.min(...tops) > 2) {
            issues.push(`btn-bracket-split:${m[0]}`);
          }
        }
      }
    }
  }
  return issues;
}"""


def link_answers(item: tuple[str, str]) -> None:
    """Every link must answer. The website.yml run names the apps that it already reports and
    fails for. A dead link of those must not hold back the other apps, so it only warns."""
    name, url = item
    try:
        head(url)
    except (AssertionError, subprocess.CalledProcessError):
        if name not in os.environ.get("SITE_TROUBLED", "").split():
            raise
        print(f"::warning::{name}: {url} does not answer")


def head(url: str) -> None:
    status = subprocess.check_output(
        [
            "curl", "--head", "--location", "--silent", "--show-error", "--retry", "2",
            "--max-time", "45", "--output", "NUL" if sys.platform == "win32" else "/dev/null",
            "--write-out", "%{http_code}", url,
        ],
        text=True,
    )
    print(status, url)
    assert status == "200", url


def check_images() -> None:
    for path in sorted((HERE / "img").glob("*.webp")):
        if path.name.startswith(("icon3d-", "cover-3d-")):
            continue
        im = Image.open(path).convert("RGB")
        w, h = im.size
        box = (int(w * 0.22), int(h * 0.22), int(w * 0.78), int(h * 0.78))
        luma = ImageStat.Stat(im.crop(box).convert("L")).mean[0]
        mode = "dark" if ("-dark." in path.name or "-dark@" in path.name) else "light"
        assert (mode == "dark" and luma < 100) or (mode == "light" and luma > 190), (path.name, mode, luma)


def check_pictures_guard() -> None:
    """Enforce single-crop detail rule and valid PICTURES / DETAIL_CROPS tables."""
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
    assert isinstance(pictures.DETAIL_CROPS, dict)
    # Full-window captures need no crops. Every published view must support 2x.
    for shot in pictures.PICTURES:
        if not (HERE / "img" / f"{shot}-ar-dark.webp").exists():
            continue
        for lang in ("ar", "en"):
            for theme in ("dark", "light"):
                stem = HERE / "img" / f"{shot}-{lang}-{theme}"
                with Image.open(f"{stem}.webp") as small, Image.open(f"{stem}@2x.webp") as large:
                    assert large.width >= 2 * small.width, stem
    for name, (src_stem, rect, base_w) in pictures.DETAIL_CROPS.items():
        src_path = HERE / "img" / f"{src_stem}.webp"
        assert src_path.is_file(), f"DETAIL_CROPS[{name!r}] missing source {src_stem}.webp"
        x0, y0, x1, y1 = rect
        with Image.open(src_path) as im:
            scale = im.width / base_w
            bx0, by0, bx1, by1 = (round(c * scale) for c in rect)
            assert 0 <= bx0 < bx1 <= im.width and 0 <= by0 < by1 <= im.height, (name, rect, im.size)
            det_path = HERE / "img" / f"{name}.webp"
            if det_path.is_file():
                with Image.open(det_path) as dim:
                    assert dim.width <= (bx1 - bx0), f"{name}.webp was enlarged ({dim.width} > {bx1 - bx0})"


def check_iso() -> None:
    assert apps.iso("ملفات DOCX و.drawio.") == 'ملفات <bdi dir="ltr">DOCX</bdi> و<bdi dir="ltr">.drawio</bdi>.'
    assert apps.iso("اختصار Ctrl+Shift+R في Windows.") == 'اختصار <bdi dir="ltr">Ctrl+Shift+R</bdi> في <bdi dir="ltr">Windows</bdi>.'
    assert apps.iso("على bareed.hamzalabs.dev.") == 'على <bdi dir="ltr">bareed.hamzalabs.dev</bdi>.'
    assert apps.iso("سيظهر مثبّت Maktab Setup هنا.") == 'سيظهر مثبّت <bdi dir="ltr">Maktab Setup</bdi> هنا.'
    assert apps.iso("يدعم Microsoft 365 وProton Mail Bridge.") == 'يدعم <bdi dir="ltr">Microsoft 365</bdi> و<bdi dir="ltr">Proton Mail Bridge</bdi>.'
    assert apps.iso("بأنماط مثل *reservation* أو invoice-??.pdf.") == 'بأنماط مثل <bdi dir="ltr">*reservation*</bdi> أو <bdi dir="ltr">invoice-??.pdf</bdi>.'
    hostile = "A+" + "++" * 50_000 + "!"
    t0 = time.perf_counter()
    out = apps.iso(hostile)
    elapsed = time.perf_counter() - t0
    assert elapsed < 0.5, f"iso() took too long on hostile input: {elapsed:.3f}s"
    assert out.startswith('<bdi dir="ltr">A+') and out.endswith("</bdi>!")


def check_arabic_bidi() -> None:
    """Ensure Arabic pages wrap leading-dot extensions, wildcard patterns, and multi-word Latin names in <bdi dir='ltr'>."""
    dot_re = re.compile(r"(?<![A-Za-z0-9_])\.[A-Za-z]{2,}")
    multi_latin_re = re.compile(r"\b[A-Za-z][A-Za-z0-9._+-]*(?:\s+[A-Za-z0-9][A-Za-z0-9._+-]*)+\b")
    wildcard_re = re.compile(r"[*?]")

    class BidiScanner(HTMLParser):
        def __init__(self, is_bilingual: bool):
            super().__init__()
            self.is_bilingual = is_bilingual
            self.skip_stack: list[bool] = []
            self.ar_depth = 0
            self.hits: list[str] = []

        def handle_starttag(self, tag, attrs):
            amap = dict(attrs)
            cls = set((amap.get("class") or "").split())
            skip = (
                tag in ("script", "style", "pre", "kbd", "code", "title", "head")
                or (tag == "bdi" and amap.get("dir") == "ltr")
                or amap.get("dir") == "ltr"
                or amap.get("lang") == "en"
                or bool(cls & {"en", "ltr", "mono", "version-pill"})
            )
            self.skip_stack.append(skip)
            if "ar" in cls:
                self.ar_depth += 1

        def handle_endtag(self, tag):
            if self.skip_stack:
                self.skip_stack.pop()
            if tag == "span" and self.ar_depth > 0:
                self.ar_depth -= 1

        def handle_data(self, data):
            if any(self.skip_stack):
                return
            txt = data.strip()
            if not txt:
                return
            # On fixed-Arabic pages check all non-skipped text; on bilingual pages check shared text and .ar spans
            m1 = dot_re.search(txt)
            if m1:
                self.hits.append(f"unwrapped-dot:{m1.group(0)!r} in {txt!r}")
            m2 = multi_latin_re.search(txt)
            if m2:
                self.hits.append(f"unwrapped-latin:{m2.group(0)!r} in {txt!r}")
            m3 = wildcard_re.search(txt)
            if m3:
                self.hits.append(f"unwrapped-wildcard:{m3.group(0)!r} in {txt!r}")

    ar_pages = [p for p in SITES_DIR.glob("*/ar/**/*.html")] + [
        p for p in SITE.rglob("*.html") if not p.is_relative_to(SITE / "en")]
    for p in ar_pages:
        scanner = BidiScanner(is_bilingual=(SITE in p.parents))
        scanner.feed(p.read_text(encoding="utf-8"))
        assert not scanner.hits, f"{p}: Arabic bidi violations: {scanner.hits[:8]}"


def check_lint() -> None:
    banned = [
        r"\bpowerful\b", r"\bseamless\b", r"\binstant\b", r"\bfastest\b",
        r"كمبيوتر", r"حاسوب", r"عميل بريد", r"[٠١٢٣٤٥٦٧٨٩]", r"<iframe",
        r"\.(msi|deb|rpm|appimage|dmg)\b",
    ]
    always_ar_shots = {k for k, v in pictures.PICTURES.items() if v.get("always_ar")}
    pages = list(SITE.rglob("*.html")) + list(SITES_DIR.rglob("*.html"))
    for p in pages:
        text = p.read_text(encoding="utf-8")
        # The words of a guide are the app's own; its repository reviews them.
        is_guide = p.is_relative_to(SITES_DIR) and "guide" in p.parts
        for pat in [r"<iframe"] if is_guide else banned:
            m = re.search(pat, text, re.I)
            assert not m, f"{p}: matched banned pattern {pat!r}: {m.group(0)!r}"
        if p.parent.name != "downloads" and not is_guide:
            assert not re.search(r"SHA-?256", text, re.I), f"{p}: SHA-256 belongs on downloads only"
        shots = re.findall(r'data-shot="([^"]+)"', text)
        assert len(shots) == len(set(shots)), f"{p}: duplicate data-shot on one page: {shots}"
        # Check always_ar shots always carry data-shot-lang="ar" and -ar- src/srcset
        for img_m in re.finditer(r'<img\b[^>]*data-shot="([^"]+)"[^>]*>', text):
            tag = img_m.group(0)
            shot = img_m.group(1)
            if shot in always_ar_shots or 'data-shot-lang="ar"' in tag:
                assert 'data-shot-lang="ar"' in tag, f"{p}: always_ar shot {shot} missing data-shot-lang='ar'"
                assert "-ar-" in tag and "-en-" not in tag, f"{p}: always_ar shot {shot} must reference -ar- only: {tag}"
        # Check OG image tags present
        assert 'property="og:image"' in text and 'name="twitter:image"' in text, f"{p}: missing OG/Twitter image tags"
    for js_file in [HERE / "site.js", SITE / "site.js"] + [SITES_DIR / s / "site.js" for s in apps.STANDALONE_SLUGS]:
        js_text = js_file.read_text(encoding="utf-8")
        assert "innerHTML" not in js_text, f"{js_file}: must not use innerHTML"


def serve(directory: Path):
    """Serve a folder the way Cloudflare does: /page is page.html, and a missing
    address gets the nearest 404.html."""
    class Quiet(http.server.SimpleHTTPRequestHandler):
        def translate_path(self, path):
            found = super().translate_path(path)
            return found + ".html" if not os.path.exists(found) and os.path.isfile(found + ".html") else found
        def send_error(self, code, message=None, explain=None):
            folder = Path(super().translate_path(self.path)).parent
            page = next((f / "404.html" for f in (folder, *folder.parents)
                         if f.is_relative_to(directory) and (f / "404.html").is_file()), None)
            if code != 404 or not page:
                return super().send_error(code, message, explain)
            body = page.read_bytes()
            self.send_response(404)
            self.send_header("Content-Type", "text/html")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
        def __init__(self, *args, **kwargs):
            super().__init__(*args, directory=str(directory), **kwargs)
        def log_message(self, format, *args):
            pass

    httpd = socketserver.ThreadingTCPServer(("127.0.0.1", 0), Quiet)
    httpd.daemon_threads = True
    port = httpd.server_address[1]
    threading.Thread(target=httpd.serve_forever, daemon=True).start()
    return httpd, f"http://127.0.0.1:{port}"


def check_showcase_frames(page, width, dpr, file_widths):
    """Switch all tabs and check both the frame and the actual image slot."""
    page.evaluate("document.fonts.ready")
    lang = page.locator("html").get_attribute("lang")
    for section, selector in (("#live-stage", "#stage-img"), ("#jobs", ".job-panel:not([hidden]) .job-frame img")):
        tabs = page.locator(f"{section} [role=tab]")
        assert tabs.count() == 5
        sizes = []
        for tab in tabs.all():
            tab.evaluate("el => el.click()")
            assert tab.get_attribute("aria-selected") == "true"
            img = page.locator(selector)
            box, name = img.evaluate("""async img => {
              img.loading = 'eager';
              // Decoding also fails when the page picks another file meanwhile. Only a
              // picture that has finished loading with nothing in it is broken.
              for (const end = performance.now() + 10000; ;) {
                const src = img.currentSrc;
                try {
                  await img.decode();
                  if (src === img.currentSrc) break;
                } catch (e) {
                  if (img.complete && !img.naturalWidth || performance.now() > end) throw e;
                }
                await new Promise(requestAnimationFrame);
              }
              const rect = img.getBoundingClientRect();
              const frame = img.closest('figure').getBoundingClientRect();
              const top = img.closest('section').getBoundingClientRect().top;
              return [[rect.width, rect.height, rect.y - top, frame.height].map(Math.round),
                      img.currentSrc.split('/').pop()];
            }""")
            assert f"-{lang}-" in name, (section, lang, name)
            sizes.append(box)
            assert file_widths[name] >= box[0] * dpr, (name, box, dpr)
            assert abs(box[1] - box[0] * 5 / 8) <= 1, (section, box)
            if width >= 1440:
                assert box[:2] == [1078, 674], (section, box)
        assert all(box == sizes[0] for box in sizes), (section, width, sizes)
        tabs.first.evaluate("el => el.click()")


def save_shot(page, name: str, lang: str, theme: str, width: int) -> None:
    path = SHOTS_DIR / f"{name}-{lang}-{theme}-{width}.png"
    page.evaluate("document.fonts.ready")
    page.screenshot(path=path, animations="disabled")


def browser_checks() -> None:
    SHOTS_DIR.mkdir(parents=True, exist_ok=True)
    axe_path = os.environ.get("AXE_PATH") or str(REPO / "node_modules/axe-core/axe.min.js")
    has_axe = Path(axe_path).is_file()
    pending_list = sorted(pictures.PENDING_2X)
    file_widths = {}
    for wp in (HERE / "img").glob("*.webp"):
        with Image.open(wp) as im:
            file_widths[wp.name] = im.width

    servers = []
    try:
        suite_srv, suite_base = serve(SITE)
        servers.append(suite_srv)
        app_bases = {}
        for slug in apps.STANDALONE_SLUGS:
            srv, base = serve(SITES_DIR / slug)
            servers.append(srv)
            app_bases[slug] = base

        matrix = [
            (390, 844, 1), (390, 844, 2),
            (768, 1024, 1), (768, 1024, 2),
            (1440, 900, 1), (1440, 900, 2),
            (1920, 1080, 1),
        ]

        with sync_playwright() as pw:
            browser = pw.chromium.launch(headless=True)
            for width, height, dpr in matrix:
                ctx = browser.new_context(viewport={"width": width, "height": height}, device_scale_factor=dpr)
                page = ctx.new_page()
                errors = []
                page.on("pageerror", lambda e: errors.append(str(e)))

                # Suite pages
                for route, label in [("", "home"), ("web/", "web"), ("downloads/", "downloads"), ("help/", "help"), ("bareed/", "bareed")]:
                    for lang in ("ar", "en"):
                        for theme in ("dark", "light"):
                            errors.clear()
                            resp = page.goto(f"{suite_base}/{"en/" if lang == "en" else ""}{route}?theme={theme}", wait_until="load")
                            assert resp.status == 200, (route, resp.status)
                            assert page.locator("html").get_attribute("lang") == lang, (route, lang)
                            assert not errors, (route, errors)
                            assert page.evaluate("document.documentElement.scrollWidth <= window.innerWidth + 1"), (route, lang, theme, width, dpr)
                            if dpr == 1 and width in (390, 768):
                                m_issues = page.evaluate(MOBILE_LAYOUT_JS)
                                assert not m_issues, (route, lang, theme, width, m_issues)
                            bad_imgs = page.evaluate(IMG_CHECK_JS, [theme, dpr, pending_list, file_widths])
                            assert not bad_imgs, (route, lang, theme, width, f"@{dpr}x", bad_imgs)
                            if dpr == 1 and width in (1440, 390):
                                c = page.evaluate(CONTRAST_JS)
                                assert not c["failures"], (route, lang, theme, width, c["failures"][:5])
                            if route == "" and (dpr == 2 or width == 1920):
                                check_showcase_frames(page, width, dpr, file_widths)
                            if dpr == 1 and width in (390, 1440) and route == "":
                                save_shot(page, label, lang, theme, width)
                                if has_axe and width == 1440:
                                    page.add_script_tag(path=axe_path)
                                    v = page.evaluate("""async () => (await axe.run(document, {runOnly:['wcag2a','wcag2aa','wcag21a','wcag21aa']})).violations.map(x => x.id)""")
                                    assert not v, (route, lang, theme, v)

                # Verify outermost perimeter of home .hero-art-box equals page background at 390/768/1440 dark (AR & EN)
                if dpr == 1 and width in (390, 768, 1440):
                    for lang in ("ar", "en"):
                        page.goto(f"{suite_base}/{"en/" if lang == "en" else ""}?theme=dark", wait_until="load")
                        page.evaluate("async () => { for (const i of document.querySelectorAll('img')) { i.loading='eager'; try { await i.decode(); } catch {} } }")
                        hero_el = page.locator("section.hero")
                        box = page.locator(".hero-art-box").bounding_box()
                        hbox = hero_el.bounding_box()
                        assert box and hbox, (width, lang)
                        raw_png = hero_el.screenshot()
                        from io import BytesIO
                        im = Image.open(BytesIO(raw_png)).convert("RGB")
                        rx0 = max(2, int(round(box["x"] - hbox["x"])))
                        ry0 = max(2, int(round(box["y"] - hbox["y"])))
                        rx1 = min(im.width - 3, int(round(box["x"] + box["width"] - hbox["x"])) - 1)
                        ry1 = min(im.height - 3, int(round(box["y"] + box["height"] - hbox["y"])) - 1)
                        # Compare every outermost pixel along the 4 edges of .hero-art-box against pixel 2px outside
                        max_diff = 0
                        for x in range(rx0, rx1 + 1, 2):
                            for edge_y, out_y in ((ry0, max(0, ry0 - 2)), (ry1, min(im.height - 1, ry1 + 2))):
                                p_in, p_out = im.getpixel((x, edge_y)), im.getpixel((x, out_y))
                                max_diff = max(max_diff, max(abs(a - b) for a, b in zip(p_in, p_out)))
                        for y in range(ry0, ry1 + 1, 2):
                            for edge_x, out_x in ((rx0, max(0, rx0 - 2)), (rx1, min(im.width - 1, rx1 + 2))):
                                p_in, p_out = im.getpixel((edge_x, y)), im.getpixel((out_x, y))
                                max_diff = max(max_diff, max(abs(a - b) for a, b in zip(p_in, p_out)))
                        assert max_diff <= 12, f"Visible edge around home .hero-art-box at {width}px {lang} dark: max_diff={max_diff}"

                # Interactive 2x srcset + always-Arabic toggle check on home at 1440@2x
                if width == 1440 and dpr == 2:
                    # The invoice grid follows the page language through a theme change.
                    for lang in ("ar", "en"):
                        page.goto(f"{suite_base}/{"en/" if lang == "en" else ""}?theme=dark", wait_until="load")
                        page.click('[data-job="sales"]')
                        invoice = page.locator('[data-job-panel="sales"] img[data-shot]')
                        for mode in ("dark", "light"):
                            if mode == "light":
                                page.click("#theme-toggle")
                            invoice.evaluate("img => img.decode()")
                            src = invoice.evaluate("img => img.currentSrc")
                            assert src.endswith(f"/jadawel-hijri-detail-{lang}-{mode}@2x.webp"), src
                            assert file_widths[src.split("/")[-1]] == 2632, src
                        page.click('[data-job="approval"]')
                        diagram = page.locator('[data-job-panel="approval"] img[data-shot]')
                        assert diagram.is_visible()
                        for mode in ("light", "dark"):
                            if mode == "dark":
                                page.click("#theme-toggle")
                            diagram.evaluate("img => img.decode()")
                            src = diagram.evaluate("img => img.currentSrc")
                            assert src.endswith(f"/rosoom-detail-{lang}-{mode}@2x.webp"), src
                    # Switch stage to Rosoom (which has real 2x) -> verify srcset & currentSrc load @2x
                    page.click('.dock-tab[data-stage-app="rosoom"]')
                    stage_info = page.evaluate("""async () => {
                      const img = document.getElementById('stage-img');
                      img.loading = 'eager'; try { await img.decode(); } catch {}
                      return {src: img.src, srcset: img.srcset, cur: img.currentSrc};
                    }""")
                    assert "@2x.webp" in stage_info["srcset"] and "@2x.webp" in stage_info["cur"], stage_info
                    assert stage_info["cur"].endswith("/rosoom-en-dark@2x.webp"), stage_info
                    assert file_widths[stage_info["cur"].split("/")[-1]] == 2560, stage_info
                    # Verify #arabic-first stays -ar- in EN dark AND after switching to AR light!
                    af_en = page.evaluate("""() => {
                      const i = document.querySelector('#arabic-first img');
                      return {src: i.src, srcset: i.srcset};
                    }""")
                    assert "-ar-dark" in af_en["src"] and "-ar-dark@2x.webp" in af_en["srcset"], af_en
                    page.click("#theme-toggle")
                    af_en_light = page.evaluate("""() => {
                      const i = document.querySelector('#arabic-first img');
                      return {src: i.src, srcset: i.srcset};
                    }""")
                    assert "-ar-light" in af_en_light["src"] and "-ar-light@2x.webp" in af_en_light["srcset"], af_en_light

                # 5 standalone app sites
                for slug, base in app_bases.items():
                    for lang, sub in [("en", ""), ("ar", "ar/")]:
                        for theme in ("dark", "light"):
                            errors.clear()
                            resp = page.goto(f"{base}/{sub}?theme={theme}", wait_until="load")
                            assert resp.status == 200, (slug, sub, resp.status)
                            assert not errors, (slug, sub, errors)
                            assert page.locator("html").get_attribute("lang") == lang
                            assert page.evaluate("document.documentElement.scrollWidth <= window.innerWidth + 1"), (slug, lang, theme, width, dpr)
                            if dpr == 1 and width in (390, 768):
                                m_issues = page.evaluate(MOBILE_LAYOUT_JS)
                                assert not m_issues, (slug, lang, theme, width, m_issues)
                            bad_imgs = page.evaluate(IMG_CHECK_JS, [theme, dpr, pending_list, file_widths])
                            assert not bad_imgs, (slug, lang, theme, width, f"@{dpr}x", bad_imgs)
                            if dpr == 1 and width in (1440, 390):
                                c = page.evaluate(CONTRAST_JS)
                                assert not c["failures"], (slug, lang, theme, width, c["failures"][:5])
                                if slug == "jadawel":
                                    save_shot(page, slug, lang, theme, width)
                            if dpr == 1 and has_axe and width == 1440:
                                page.add_script_tag(path=axe_path)
                                v = page.evaluate("""async () => (await axe.run(document, {runOnly:['wcag2a','wcag2aa','wcag21a','wcag21aa']})).violations.map(x => x.id)""")
                                assert not v, (slug, lang, theme, v)
                ctx.close()
            check_system_theme(browser, suite_base, app_bases)
            check_old_addresses(browser, suite_base)
            check_chosen_language(browser, suite_base)
            browser.close()
    finally:
        for s in servers:
            s.shutdown()


def check_old_addresses(browser, base: str) -> None:
    """The language was ?lang= before each language had its address. Those links still work."""
    page = browser.new_page()
    for old, new in (
        ("/?lang=en", "/en/"), ("/?lang=ar", "/"), ("/downloads/?lang=en&theme=light#verify", "/en/downloads/?theme=light#verify"),
        ("/help/?lang=en", "/en/help/"), ("/bareed/?lang=en", "/en/bareed/"), ("/web/?lang=en", "/en/web/"),
        ("/en/downloads/?lang=ar", "/downloads/"), ("/en/?lang=ar", "/"),
    ):
        page.goto(base + old, wait_until="load")
        page.wait_for_url(base + new, timeout=5000)
    # The language link leads to the same page.
    for path in ("", "web/", "downloads/", "help/", "bareed/"):
        page.goto(f"{base}/{path}", wait_until="load")
        page.click("#lang-toggle")
        page.wait_for_url(lambda url: url.split("?")[0] == f"{base}/en/{path}", timeout=5000)
        page.click("#lang-toggle")
        page.wait_for_url(lambda url: url.split("?")[0] == f"{base}/{path}", timeout=5000)
    for path, lang in (("/no-such-page", "ar"), ("/en/no-such-page", "en")):
        assert page.goto(base + path).status == 404 and page.locator("html").get_attribute("lang") == lang, path
    page.close()


def check_chosen_language(browser, base: str) -> None:
    """The home page opens in the language that someone chose. Nobody else is sent on."""
    def opens(page, path: str, at: str) -> None:
        page.goto(base + path, wait_until="load")
        page.wait_for_url(base + at, timeout=5000)
        page.wait_for_timeout(150)  # It must also stay there.
        assert page.url == base + at, (path, page.url)

    for locale in ("ar", "en-US", "fr"):
        ctx = browser.new_context(locale=locale)
        page = ctx.new_page()
        moves = []
        page.on("framenavigated", lambda frame: moves.append(frame.url))
        for path in ("/", "/en/", "/downloads/", "/en/downloads/"):
            moves.clear()
            opens(page, path, path)
            assert set(moves) == {base + path}, (locale, moves)
        assert page.evaluate("localStorage.getItem('maktab_lang')") is None, "a visit is not a choice"
        ctx.close()

    ctx = browser.new_context()
    page = ctx.new_page()
    page.goto(base + "/", wait_until="load")
    for chosen, here, other in (("en", "/en/", "/"), ("ar", "/", "/en/")):
        page.click("#lang-toggle")
        page.wait_for_url(base + here, timeout=5000)
        assert page.evaluate("localStorage.getItem('maktab_lang')") == chosen
        opens(page, other, here)
        opens(page, here, here)
        opens(page, other + "?theme=light#faq", here + "?theme=light#faq")
        # Only the home page. A link to another page, or one that names a language, is followed as it is.
        opens(page, other + "help/", other + "help/")
        opens(page, other + "?lang=" + ("ar" if chosen == "en" else "en"), other)
        opens(page, here + "?lang=" + ("ar" if chosen == "en" else "en"), other)
        opens(page, here, here)
        # A click on the site itself leads where it says: the Maktab name, in the language of the page.
        for path in ("help/", "downloads/"):
            page.goto(base + other + path, wait_until="load")
            page.click(".site-header .brand")
            page.wait_for_url(base + other, timeout=5000)
            page.wait_for_timeout(150)
            assert page.url == base + other, (chosen, path, page.url)
        # So does a link on an app site. From anywhere else, the choice counts.
        for site, at in (("https://nosos.hamzalabs.dev/", other), ("https://example.com/", here), ("https://nosos.hamzalabs.dev.example.com/", here)):
            page.goto(base + other, referer=site, wait_until="load")
            page.wait_for_url(base + at, timeout=5000)
            page.wait_for_timeout(150)
            assert page.url == base + at, (chosen, site, page.url)
        opens(page, here, here)
    # A menu on the language link is not a choice. Opening it in a new tab is.
    saved = "localStorage.getItem('maktab_lang')"
    before = page.evaluate(saved)
    page.click("#lang-toggle", button="right")
    assert page.evaluate(saved) == before, "a right-click is not a choice"
    page.click("#lang-toggle", button="middle")
    assert page.evaluate(saved) != before, "the middle button opens the other language"
    ctx.close()


def check_system_theme(browser, suite_base: str, app_bases: dict[str, str]) -> None:
    """Verify theme priority (?theme= > localStorage > prefers-color-scheme > dark), live updates, images/srcset, and zero load flash."""
    init_probe = """(() => {
      window.__themeAtBody = null;
      const obs = new MutationObserver(() => {
        if (document.body && window.__themeAtBody === null) {
          window.__themeAtBody = document.documentElement.getAttribute('data-theme');
          obs.disconnect();
        }
      });
      obs.observe(document, { childList: true, subtree: true });
    })();"""

    shot_check_js = """async (expectedTheme) => {
      const bad = [];
      const token = '-' + expectedTheme;
      const imgs = [...document.querySelectorAll('img[data-shot]'), ...document.querySelectorAll('#stage-img')];
      for (const img of imgs) {
        if (img.closest('[hidden]')) continue;
        img.loading = 'eager';
        try { await img.decode(); } catch {}
        const src = img.getAttribute('src') || '';
        const srcset = img.getAttribute('srcset') || '';
        const cur = img.currentSrc || '';
        if (!src.includes(token) || (srcset && !srcset.includes(token)) || (cur && !cur.includes(token))) {
          bad.push({ id: img.id || img.getAttribute('data-shot'), src, srcset, cur });
        }
      }
      return { theme: document.documentElement.getAttribute('data-theme'), hasThemeInit: document.documentElement.classList.contains('theme-init'), bad };
    }"""

    # 1. prefers-color-scheme: light with no ?theme= and no saved choice (suite home + standalone app)
    ctx_l = browser.new_context(viewport={"width": 1440, "height": 900}, device_scale_factor=2, color_scheme="light")
    ctx_l.add_init_script(init_probe)
    p_l = ctx_l.new_page()
    for url in (f"{suite_base}/", f"{app_bases['jadawel']}/"):
        p_l.goto(url, wait_until="load")
        assert p_l.evaluate("window.__themeAtBody") == "light", (url, "flash: data-theme was not light when <body> parsed")
        assert "theme=" not in p_l.url, (url, "must not stamp ?theme= when following system setting", p_l.url)
        res = p_l.evaluate(shot_check_js, "light")
        assert res["theme"] == "light" and not res["hasThemeInit"] and not res["bad"], (url, res)

    # Live system change while no choice is saved (light -> dark -> light) on suite home
    p_l.goto(f"{suite_base}/", wait_until="load")
    p_l.emulate_media(color_scheme="dark")
    p_l.wait_for_function("document.documentElement.getAttribute('data-theme') === 'dark'", timeout=2000)
    res_d = p_l.evaluate(shot_check_js, "dark")
    assert res_d["theme"] == "dark" and not res_d["bad"], ("live light->dark failed", res_d)
    p_l.emulate_media(color_scheme="light")
    p_l.wait_for_function("document.documentElement.getAttribute('data-theme') === 'light'", timeout=2000)
    res_l = p_l.evaluate(shot_check_js, "light")
    assert res_l["theme"] == "light" and not res_l["bad"], ("live dark->light failed", res_l)

    # Saved choice overrides live system changes and persists on reload
    p_l.click("#theme-toggle")
    assert p_l.evaluate("localStorage.getItem('maktab_theme')") == "dark"
    res_saved = p_l.evaluate(shot_check_js, "dark")
    assert res_saved["theme"] == "dark" and not res_saved["bad"], ("toggle to dark failed", res_saved)
    p_l.emulate_media(color_scheme="dark")
    p_l.evaluate("() => new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)))")
    p_l.emulate_media(color_scheme="light")
    p_l.evaluate("() => new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)))")
    assert p_l.evaluate("document.documentElement.getAttribute('data-theme')") == "dark", "saved choice must ignore live system change"
    p_l.goto(f"{suite_base}/", wait_until="load")
    assert p_l.evaluate("window.__themeAtBody") == "dark", "saved choice must beat system light at body parse"
    res_reload = p_l.evaluate(shot_check_js, "dark")
    assert res_reload["theme"] == "dark" and not res_reload["bad"], ("saved reload failed", res_reload)

    # ?theme= overrides saved choice without clobbering saved localStorage
    p_l.goto(f"{suite_base}/?theme=light", wait_until="load")
    assert p_l.evaluate("window.__themeAtBody") == "light", "?theme=light must beat saved dark at body parse"
    res_q = p_l.evaluate(shot_check_js, "light")
    assert res_q["theme"] == "light" and not res_q["bad"], ("?theme= override failed", res_q)
    assert p_l.evaluate("localStorage.getItem('maktab_theme')") == "dark", "?theme= must not overwrite saved choice"
    ctx_l.close()

    # 2. prefers-color-scheme: dark with no ?theme= and no saved choice
    ctx_d = browser.new_context(viewport={"width": 1440, "height": 900}, device_scale_factor=2, color_scheme="dark")
    ctx_d.add_init_script(init_probe)
    p_d = ctx_d.new_page()
    for url in (f"{suite_base}/", f"{app_bases['jadawel']}/"):
        p_d.goto(url, wait_until="load")
        assert p_d.evaluate("window.__themeAtBody") == "dark", (url, "dark system check failed at body parse")
        assert "theme=" not in p_d.url, (url, "must not stamp ?theme= when following dark system setting", p_d.url)
        res = p_d.evaluate(shot_check_js, "dark")
        assert res["theme"] == "dark" and not res["hasThemeInit"] and not res["bad"], (url, res)
    ctx_d.close()

    # 3. When system states nothing (neither light nor dark matches) -> falls back to dark
    ctx_np = browser.new_context(viewport={"width": 1440, "height": 900}, device_scale_factor=2)
    ctx_np.add_init_script(
        "window.matchMedia = (q) => ({ matches: false, media: q, addEventListener() {}, removeEventListener() {} });"
    )
    ctx_np.add_init_script(init_probe)
    p_np = ctx_np.new_page()
    p_np.goto(f"{suite_base}/", wait_until="load")
    assert p_np.evaluate("window.__themeAtBody") == "dark", "unspecified system setting must fall back to dark"
    res_np = p_np.evaluate(shot_check_js, "dark")
    assert res_np["theme"] == "dark" and not res_np["bad"], ("unspecified fallback failed", res_np)
    ctx_np.close()


def main() -> None:
    check_iso()
    check_pictures_guard()
    apps.build(check=True)
    check_images()
    check_lint()
    check_arabic_bidi()
    check_seo.main()
    data = json.loads(DATA.read_text(encoding="utf-8"))
    urls = [("Web", seo.WEB_APP)]
    for app_name, info in [*data["apps"].items(), (SETUP, data["setup"])]:
        sums = info["checksums"]
        urls += [(app_name, u) for u in (sorted(set(sums.values())) if app_name == SETUP else [sums])]
        urls += [(app_name, f["url"]) for f in info["files"].values()]
        if app_name not in ("Bareed", SETUP):
            urls.append((app_name, f"https://github.com/Hamza-Labs-Core/{app_name}"))
            urls.append((app_name, f"https://github.com/Hamza-Labs-Core/{app_name}/releases/tag/{info['tag']}"))
    with ThreadPoolExecutor(6) as pool:
        list(pool.map(link_answers, urls))
    browser_checks()
    check_guides.main()
    print("ALL WEBSITE CHECKS PASSED!")


if __name__ == "__main__":
    main()
