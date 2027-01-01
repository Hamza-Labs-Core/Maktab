# -*- coding: utf-8 -*-
"""Checks of the user guide pages. check.py runs them; run this file for the guides alone,
or with app names for some of them.

- the Markdown reader escapes everything and refuses links, pictures or markup that would break
- a refresh prefers the released version, and keeps the old copy when a new one is broken
- every page is there in both languages with the same structure, language, direction and address tags
- no dead links or anchors, no .md links, page weight
- in the browser: contrast, overflow, console, search in both languages, the language link and the theme

Copies from pull requests are not on a site yet. They are built in a temporary folder and
get the same checks.
"""
from collections import Counter
from concurrent.futures import ProcessPoolExecutor
from contextlib import redirect_stdout
from html.parser import HTMLParser
from io import BytesIO, StringIO
import json
import os
from pathlib import Path
import re
import shutil
import sys
import tempfile
from urllib.parse import unquote, urljoin, urlsplit

from PIL import Image
from playwright.sync_api import sync_playwright

import apps
import guides

MAX_HTML, MAX_SEARCH, MAX_OWN = 90_000, 150_000, 40_000
STRUCTURE = ("h1", "h2", "h3", "h4", "li", "table", "tr", "th", "td", "figure", "pre", "blockquote")


class Html(HTMLParser):
    def __init__(self, text: str):
        super().__init__()
        self.links, self.ids, self.article = [], [], []
        self.html, self.head, self.lang_link = {}, [], None
        self.inside = 0
        self.feed(text)

    def handle_starttag(self, tag, attrs):
        a = dict(attrs)
        if tag == "html":
            self.html = a
        if tag in ("link", "meta"):
            self.head.append(a)
        if "id" in a:
            self.ids.append(a["id"])
            if a["id"] == "lang-toggle":
                self.lang_link = a.get("href")
        for key in ("href", "src"):
            if key in a:
                self.links.append(a[key])
        if tag == "article":
            self.inside += 1
        elif self.inside and tag in STRUCTURE:
            self.article.append(tag)

    def handle_endtag(self, tag):
        if tag == "article":
            self.inside -= 1


def fails(fn) -> str:
    try:
        fn()
    except guides.GuideError as e:
        return str(e)
    raise AssertionError("this guide must be refused")


def sample(en: str, ar: str | None = None, **files: bytes) -> dict[str, bytes]:
    return {"en/01-one.md": en.encode(), "ar/01-one.md": (en if ar is None else ar).encode(), **files}


def check_reader() -> None:
    def body(text: str, lang: str = "en", **files) -> str:
        guide = guides.Guide("nosos", sample(text, **files))
        return guides.Renderer(guide, lang, guide.pages[lang][0]).body()

    out = body('# T\n\n<script>alert(1)</script> <img src=x onerror=y> & "q" <kbd>Ctrl+<b></kbd> <kbd>F1</kbd> `<i>`\n')
    assert "<script" not in out and "<img" not in out and "<b>" not in out and "<i>" not in out, out
    assert "&lt;script&gt;" in out and "<kbd>F1</kbd>" in out and '<code dir="ltr">&lt;i&gt;</code>' in out, out
    out = body("# T\n\n1. a\n   - **b**\n\n   more\n2. c\n\n| K | V |\n| --- | --- |\n| `a\\|b` | *d* |\n\n```\n<x>\n```\n")
    assert "<ol><li>" in out and "<ul><li><strong>b</strong></li></ul>" in out and "&lt;x&gt;" in out, out
    assert '<td><code dir="ltr">a|b</code></td>' in out and "<em>d</em>" in out, out
    assert body("# T\n\nافتح report.docx الآن\n", "ar").count('<bdi dir="ltr">report.docx</bdi>') == 1
    for bad in (
        "# T\n\n[a](javascript:alert(1))\n", "# T\n\n[a](http://example.com)\n", '# T\n\n[a](https://x.y/"onclick)\n',
        "# T\n\n[a](02-two.md)\n", "# T\n\n[a](#none)\n", "# T\n\n[a](../README.md)\n", "# T\n\n**open\n",
        "# T\n\n```\nopen\n", "T\n", "# T\n\n# U\n", "# T\n\n| a |\n| --- |\n| b | c |\n", "# T\n\n![a](img/x-dark.png)\n",
        "# T\n\n![a](../../../x-dark.png)\n",
    ):
        fails(lambda: guides.Guide("nosos", sample(bad)))
    fails(lambda: guides.Guide("nosos", sample("# T\n\na\n", "# T\n\n- a\n")))
    fails(lambda: guides.Guide("nosos", {"en/01-one.md": b"# T\n"}))
    assert guides.Page("11-fixing-problems.md", "# T\n").slug == guides.Page("11-fix-problems.md", "# T\n").slug == "fix-problems"

    def png(w: int, h: int) -> bytes:
        data = BytesIO()
        Image.new("RGB", (w, h)).save(data, "PNG")
        return data.getvalue()

    pictures = {f"img/x-{t}{s}.png": png(40 * n, 30 * n) for t in ("dark", "light") for s, n in (("", 1), ("@2x", 2))}
    text = "# T\n\n![A window](../img/x-dark.png)\n"
    out = body(text, **pictures)
    assert out.count("<img") == 2 and 'src="img/img/x-light.png"' in out and 'x-dark@2x.png 2x"' in out and "<figure>" in out, out
    fails(lambda: guides.Guide("nosos", sample(text, **{**pictures, "img/x-light@2x.png": png(40, 30)})))
    fails(lambda: guides.Guide("nosos", sample(text.replace("A window", " "), **pictures)))

    # A long page gives its sections to pages of their own. Old addresses and links still lead to them.
    for slug, file, split, order, sections in (
        ("nosos", "03-write-and-format.md", ("tables-and-pages", "Tables, pictures and pages", "الجداول والصور والصفحات"),
         ["write-and-format", "tables-and-pages", "sections-and-review", "references-and-tools"], (
             ("Type", "الكتابة", "write-and-format"),
             ("Edit a table inside a cell", "تعديل جدول داخل خلية", "tables-and-pages"),
             ("Set up the page", "إعداد الصفحة", "tables-and-pages"),
             ("Insert and update a field", "إدراج حقل وتحديثه", "sections-and-review"),
             ("Charts, text boxes and shapes", "المخططات ومربعات النص والأشكال", "references-and-tools"),
         )),
        ("jadawel", "06-sort-filter-and-charts.md",
         ("summaries-and-analysis", "Pivot tables, queries and analysis", "الجداول المحورية والاستعلامات والتحليل"),
         ["sort-filter-and-charts", "charts-and-shapes", "summaries-and-analysis"], (
             ("Sort and filter", "الفرز والتصفية", "sort-filter-and-charts"),
             ("Insert a chart", "إدراج مخطط", "charts-and-shapes"),
             ("Sales by month as a percentage of the total", "مبيعات كل شهر كنسبة من الإجمالي", "summaries-and-analysis"),
             ("Forecast a series", "توقع سلسلة", "summaries-and-analysis"),
         )),
    ):
        files = {}
        for n, lang in enumerate(guides.LANGS):
            heads = [x[n] for x in sections]
            links = "".join(f"- [{h}]({file}#{guides.slugify(h)})\n" for h in heads)
            files[f"{lang}/{file}"] = ("# T\n\n" + "\n".join(f"## {h}\n\nwords {i}\n" for i, h in enumerate(heads))).encode()
            files[f"{lang}/12-links.md"] = f"# L\n\n{links}".encode()
        guide = guides.Guide(slug, files)
        for n, lang in enumerate(guides.LANGS):
            pages = {p.slug: p for p in guide.pages[lang]}
            assert list(pages) == [*order, "links"], (slug, lang, list(pages))
            assert pages[split[0]].title == split[1 + n], (slug, lang, pages[split[0]].title)
            for name in order:
                heads = [x[n] for x in sections if x[2] == name]
                assert [h[2] for h in pages[name].heads[1:]] == heads, (slug, lang, name)
            old = guides.Renderer(guide, lang, pages[order[0]]).body()
            linked = guides.Renderer(guide, lang, pages["links"]).body()
            for x in sections:
                anchor = guides.slugify(x[n])
                assert old.count(f' id="{anchor}"') == 1, (slug, lang, anchor)
                assert f'href="{x[2]}#{anchor}"' in linked, (slug, lang, anchor)
                assert x[2] == order[0] or f'<li id="{anchor}"><a href="{x[2]}#{anchor}">' in old, (slug, lang, anchor)


def check_refresh() -> None:
    """The rules of --refresh, on invented repositories."""
    good, newer = sample("# One\n"), sample("# Two\n")
    broken = sample("# One\n\n[a](gone.md)\n")
    trees = {guides.tree_hash(f): f for f in (good, newer, broken)}
    remote: dict[str, dict] = {}
    kept = guides.COPIES, guides.RECORD, guides.find, guides.fetch
    with tempfile.TemporaryDirectory() as folder, redirect_stdout(StringIO()) as said:
        guides.COPIES, guides.RECORD = Path(folder), Path(folder) / "guides.json"
        guides.find = lambda app, ref: (ref + "-commit", guides.tree_hash(remote[ref])) if ref in remote else None
        guides.fetch = lambda app, tree: trees[tree]
        try:
            def run(tag: str, old: dict | None, override: str | None = None):
                return guides.update("Nosos", tag, old, override)
            assert run("v1", None) is None
            remote["refs/pull/7/head"] = good
            entry = run("v1", None, "refs/pull/7/head")
            assert entry["ref"] == "refs/pull/7/head" and entry["after"] == "v1"
            remote["main"] = good
            entry = run("v1", entry, "refs/pull/7/head")
            assert entry == {"ref": "main", "commit": "main-commit", "tree": guides.tree_hash(good), "after": "v1"}
            assert run("v1", {**entry, "commit": "earlier"})["commit"] == "earlier"
            remote["main"] = broken
            assert run("v1", entry) is entry and "::warning::" in said.getvalue()
            remote["v2"], remote["main"] = newer, good
            entry = run("v2", entry)
            assert entry == {"ref": "v2", "commit": "v2-commit", "tree": guides.tree_hash(newer)}
            assert (guides.COPIES / "nosos/en/01-one.md").read_bytes() == b"# Two\n"
        finally:
            guides.COPIES, guides.RECORD, guides.find, guides.fetch = kept


def built_sites(temp: Path) -> dict[str, Path]:
    """The folder of every app that has a guide, published or not."""
    out = {}
    for slug in guides.record():
        if guides.published(slug):
            out[slug] = apps.SITES_DIR / slug
            continue
        out[slug] = temp / slug
        if slug == "bareed":
            dl = json.loads(apps.DATA.read_text(encoding="utf-8"))
            apps.write_files(out[slug], apps.bareed_guide_files(dl, preview=True), check=False)
        else:
            shutil.copytree(apps.SITES_DIR / slug, out[slug])
            apps.write_files(out[slug], guides.site_files(slug, preview=True), check=False, only=("guide/",))
    return out


def find_file(folder: Path, path: str) -> Path | None:
    """The file Cloudflare serves at this address."""
    name = unquote(path).lstrip("/")
    for option in ((name + "index.html",) if name == "" or name.endswith("/") else (name, name + ".html")):
        if (folder / option).is_file():
            return folder / option
    return None


def check_static(slug: str, folder: Path) -> None:
    guide, host = guides.load(slug), guides.host(slug)
    routes = {"en": "/guide/", "ar": "/ar/guide/"}
    names = [""] + [p.slug for p in guide.pages["en"]]
    pages: dict[Path, Html] = {}

    def read(file: Path) -> Html:
        if file not in pages:
            pages[file] = Html(file.read_text(encoding="utf-8"))
        return pages[file]

    def check_links(file: Path, url: str) -> None:
        for link in read(file).links:
            target = urlsplit(urljoin(url, link))
            where = f"{slug}{urlsplit(url).path} -> {link}"
            assert target.scheme == "https", where
            assert not target.path.endswith(".md") or target.hostname == "github.com", where
            if "/guide/" in target.path and target.hostname.endswith(".hamzalabs.dev"):
                assert guides.published(target.hostname.split(".")[0]) or f"https://{target.hostname}" == host, where
            if f"https://{target.hostname}" != host:
                continue
            if slug == "bareed" and not re.match(r"/(ar/)?guide(/|$)", target.path):
                assert target.path in ("/", "/ar/"), where  # Its own site has these.
                continue
            found = find_file(folder, target.path)
            assert found, f"dead link: {where}"
            if target.fragment and found.suffix == ".html":
                assert unquote(target.fragment) in read(found).ids, f"dead anchor: {where}"

    for (app, name), places in guides.MOVED.items():
        if app == slug:
            known = [i for route in routes.values() for i in read(find_file(folder, route + name)).ids]
            assert set(places) <= set(known), (slug, name, "an old address leads nowhere")

    for name in names:
        built = {}
        for lang, route in routes.items():
            url = f"{host}{route}{name}"
            file = find_file(folder, route + name)
            assert file, url
            page = built[lang] = read(file)
            assert (page.html["lang"], page.html["dir"]) == (lang, "rtl" if lang == "ar" else "ltr"), url
            assert not [i for i, n in Counter(page.ids).items() if n > 1], (url, "repeated id")
            tags = {(a.get("rel"), a.get("hreflang")): a["href"] for a in page.head if a.get("rel") in ("canonical", "alternate")}
            both = {x: f"{host}{r}{name}" for x, r in routes.items()}
            assert tags == {("canonical", None): url, ("alternate", "x-default"): both["en"],
                            **{("alternate", x): u for x, u in both.items()}}, (url, tags)
            assert urljoin(url, page.lang_link) == both["ar" if lang == "en" else "en"], (url, page.lang_link)
            assert file.stat().st_size <= MAX_HTML, (url, file.stat().st_size)
            check_links(file, url)
        assert built["en"].article == built["ar"].article, (slug, name, "different structure")
        assert len(built["en"].links) == len(built["ar"].links), (slug, name, "different links")

    folder_404 = "guide/" if slug == "bareed" else ""
    for lang, path in (("en", folder_404 + "404.html"), ("ar", "ar/" + folder_404 + "404.html")):
        page = read(folder / path)
        assert page.html["lang"] == lang and any(a.get("content") == "noindex" for a in page.head), path
        # It is shown at any address, so no link may depend on the address.
        assert not [x for x in page.links if not re.match(r"/|https://|#main$", x)], path
        check_links(folder / path, f"{host}/{path}")

    for lang, route in routes.items():
        index = folder / route.strip("/") / "search.json"
        assert index.stat().st_size <= MAX_SEARCH, index
        data = json.loads(index.read_text(encoding="utf-8"))
        if "more" in data:
            rest = index.with_name(data["more"])
            assert rest.stat().st_size <= MAX_SEARCH, rest
            data["sections"].extend(json.loads(rest.read_text(encoding="utf-8")))
        assert data["sections"] == [[n, *s] for n, p in enumerate(guide.pages[lang]) for s in p.sections()]
        for number, heading, anchor, _ in data["sections"]:
            target = read(find_file(folder, route + data["pages"][number][1]))
            assert not anchor or anchor in target.ids, (slug, heading)
    if slug != "bareed" and guides.published(slug):
        for home, url in (("index.html", f"{host}/"), ("ar/index.html", f"{host}/ar/")):
            links = [urljoin(url, x) for x in read(folder / home).links]
            assert links.count(url + "guide/") == 3, (slug, home, "guide link in navigation, menu and footer")


SEARCH_JS = """async query => {
  const box = document.querySelector('.guide-search input');
  const list = document.querySelector('.guide-results');
  const status = document.querySelector('.guide-search [role=status]');
  list.replaceChildren(); status.textContent = '';
  box.value = query;
  box.dispatchEvent(new Event('input'));
  for (let i = 0; i < 200 && !status.textContent; i++) await new Promise(r => setTimeout(r, 10));
  return [...list.querySelectorAll('a')].map(a => [a.querySelector('strong').textContent, a.getAttribute('href'),
    [...a.querySelectorAll('mark')].map(m => m.textContent)]);
}"""


# Null when the page fits, otherwise the element that reaches furthest outside.
OVERFLOW_JS = r"""() => {
  const page = document.documentElement.scrollWidth;
  if (page <= window.innerWidth) return null;
  let worst = null, most = 0;
  for (const el of document.querySelectorAll('body *')) {
    const box = el.getBoundingClientRect();
    const over = box.width ? Math.max(box.right - window.innerWidth, -box.left) : 0;
    // Of a parent and a child that reach equally far, the child is the cause.
    if (over > 0.5 && over >= most) { worst = el; most = over; }
  }
  const name = !worst ? 'no single element' : worst.tagName.toLowerCase() + (worst.id ? '#' + worst.id : '')
    + [...worst.classList].map(c => '.' + c).join('') + ' "' + worst.textContent.trim().replace(/\s+/g, ' ').slice(0, 40) + '"';
  return `page is ${page} wide, ${name} is ${Math.round(most)}px outside`;
}"""


# Every box around a table: the keyboard reaches it, it has a name and shows the focus, and it scrolls only when
# the table cannot be narrower.
TABLES_JS = r"""() => [...document.querySelectorAll('.guide-article table')].flatMap(table => {
  const box = table.parentElement, bad = [];
  if (!box.matches('.guide-table[tabindex="0"][role="region"]')) return ['no box: ' + table.textContent.trim().slice(0, 40)];
  const name = box.getAttribute('aria-label') || '';
  const before = [...document.querySelectorAll('.guide-article :is(h1, h2, h3, h4, h5, h6)')]
    .filter(h => h.compareDocumentPosition(box) & Node.DOCUMENT_POSITION_FOLLOWING).pop();
  const title = before.cloneNode(true);
  title.querySelectorAll('.guide-anchor').forEach(a => a.remove());
  if (name.replace(/ \(\d+\)$/, '') !== title.textContent.trim()) bad.push('name: ' + name);
  box.focus({preventScroll: true});
  const style = getComputedStyle(box);
  if (document.activeElement !== box || style.outlineStyle === 'none' || parseFloat(style.outlineWidth) < 2) bad.push('focus: ' + name);
  box.blur();
  if (box.scrollWidth > box.clientWidth) {
    const width = table.offsetWidth;
    table.style.width = '1px';
    if (table.offsetWidth < width - 1) bad.push('scrolls too early: ' + name);
    table.style.width = '';
  }
  // The name of a key stays in one piece.
  for (const el of table.querySelectorAll(':is(th, td), :is(th, td) :not(kbd, kbd *)'))
    if (getComputedStyle(el).whiteSpace.includes('nowrap')) { bad.push('words do not wrap: ' + name); break; }
  return bad;
})"""


def check_browser(slug: str, folder: Path, shots: Path) -> list[tuple]:
    """Open every page of one guide. Each app runs in its own process. Returns the pages that are too wide."""
    from check import CONTRAST_JS, MOBILE_LAYOUT_JS, REPO, serve
    axe = Path(os.environ.get("AXE_PATH") or REPO / "node_modules/axe-core/axe.min.js")
    if not axe.is_file():
        print("No axe-core, so its accessibility rules are not checked:", slug, flush=True)
    guide = guides.load(slug)
    longest = max(guide.pages["en"], key=lambda p: len(p.sections())).slug
    server, base = serve(folder)
    # The first size of each group is checked in full, the others for overflow only.
    groups = (((1440, 900), 1276, 1200, 1024, 768), ((390, 844), 320))
    try:
        with sync_playwright() as pw:
            browser = pw.chromium.launch(headless=True)
            ctx = browser.new_context(color_scheme="dark", reduced_motion="reduce")
            page = ctx.new_page()
            errors, outside, too_wide = [], [], []
            page.on("pageerror", lambda e: errors.append(str(e)))
            page.on("console", lambda m: errors.append(m.text) if m.type == "error" else None)
            page.on("request", lambda r: None if r.url.startswith("http://127.0.0.1:") else outside.append(r.url))
            for lang, route in (("en", "/guide/"), ("ar", "/ar/guide/")):
                for name in ["", *(p.slug for p in guide.pages[lang])]:
                    response = page.goto(base + route + name, wait_until="load")
                    assert response.status == 200, (slug, lang, name)
                    for size, *others in groups:
                        page.set_viewport_size({"width": size[0], "height": size[1]})
                        where = (slug, lang, name, size[0])
                        for theme in ("dark", "light"):
                            page.evaluate("t => document.documentElement.setAttribute('data-theme', t)", theme)
                            found = page.evaluate(CONTRAST_JS)
                            assert not found["failures"], (*where, theme, found["failures"][:5])
                            if name in ("", longest):
                                if axe.is_file():
                                    page.add_script_tag(path=axe)
                                    bad = page.evaluate("async () => (await axe.run(document, {runOnly:['wcag2a','wcag2aa','wcag21a','wcag21aa']})).violations.map(x => x.id + ' ' + x.nodes[0].html)")
                                    assert not bad, (*where, theme, bad)
                                if slug == "nosos":
                                    page.screenshot(path=shots / f"guide-{name or 'contents'}-{lang}-{theme}-{size[0]}.png", animations="disabled")
                        assert not page.evaluate(MOBILE_LAYOUT_JS), where
                        assert not (bad := page.evaluate(TABLES_JS)), (*where, bad)
                        for width in (size[0], *others):
                            page.set_viewport_size({"width": width, "height": size[1]})
                            if wide := page.evaluate(OVERFLOW_JS):
                                too_wide.append((slug, lang, name or "contents", f"{width}px window", wide))
            page.set_viewport_size({"width": 1440, "height": 900})
            assert not errors, (slug, errors)
            check_behavior(page, slug, guide, base)
            assert not outside, (slug, outside)
            browser.close()
    finally:
        server.shutdown()
    return too_wide


def check_behavior(page, slug: str, guide: guides.Guide, base: str) -> None:
    # Titles that every guide has.
    for route, lang, queries in (
        ("/guide/", "en", ("keyboard shortcuts", "KEYBOARD short", "shortcuts keyboard")),
        ("/ar/guide/", "ar", ("اختصارات لوحة المفاتيح", "إختصارات لوحه المفاتيح", "اخْتِصَارَات لَوْحَةِ", "ٱختصارات المفاتيح")),
    ):
        title = next(p.title for p in guide.pages[lang] if p.slug == "keyboard-shortcuts")
        page.goto(base + route + "start-here", wait_until="load")
        assert page.locator(".guide-search").is_visible()
        for query in queries:
            results = page.evaluate(SEARCH_JS, query)
            assert results and results[0][0].startswith(title), (slug, query, results[:2])
        assert page.evaluate(SEARCH_JS, "zzqx") == [], slug
    page.evaluate(SEARCH_JS, "الإعدادات")
    settings = page.evaluate(SEARCH_JS, "اعدادات")
    assert any("إعدادات" in mark for _, _, marks in settings for mark in marks), (slug, settings[:3])
    # Enter opens the first result, which must exist.
    page.fill(".guide-search input", "اختصارات لوحة المفاتيح")
    page.locator(".guide-results a").first.wait_for()
    with page.expect_navigation(url=re.compile(r"/ar/guide/keyboard-shortcuts")):
        page.press(".guide-search input", "Enter")
    page.click("#lang-toggle")
    page.wait_for_url(re.compile(r"[^r]/guide/keyboard-shortcuts$"))
    # A chosen theme stays when moving through the guide.
    page.goto(base + "/guide/?theme=light", wait_until="load")
    page.click(".guide-card h2 a")
    page.wait_for_url(re.compile(r"/guide/start-here\?theme=light$"))
    assert page.evaluate("document.documentElement.getAttribute('data-theme')") == "light"
    page.emulate_media(media="print")
    assert not page.locator(".site-header").is_visible() and page.locator(".guide-article").is_visible()
    page.emulate_media(media="screen")
    for path, lang in (("/guide/none", "en"), ("/ar/guide/none", "ar"), ("/ar/guide/a/b", "ar")):
        response = page.goto(base + path, wait_until="load")
        assert response.status == 404 and page.locator("html").get_attribute("lang") == lang, (slug, path)
        assert page.locator(".guide-missing h1").is_visible(), (slug, path)
        background = page.evaluate("getComputedStyle(document.body).backgroundColor")
        assert background == "rgb(13, 17, 23)", (slug, path, "the style sheet is missing", background)


def main() -> None:
    check_reader()
    check_refresh()
    for file in (guides.HERE / "guide.css", guides.HERE / "guide.js"):
        assert file.stat().st_size <= MAX_OWN, file
    assert "innerHTML" not in (guides.HERE / "guide.js").read_text(encoding="utf-8")
    with tempfile.TemporaryDirectory() as temp:
        sites = built_sites(Path(temp))
        if only := [slug for slug in sites if slug in sys.argv[1:]]:
            sites = {slug: sites[slug] for slug in only}
        for slug, folder in sites.items():
            check_static(slug, folder)
        print("Guide pages and links are right:", ", ".join(sites))
        shots = guides.HERE.parents[1] / "shots"
        shots.mkdir(exist_ok=True)
        with ProcessPoolExecutor(3) as pool:
            jobs = {slug: pool.submit(check_browser, slug, folder, shots) for slug, folder in sites.items()}
            too_wide = []
            for slug, job in jobs.items():
                found = job.result()
                too_wide += found
                print("Guide is too wide:" if found else "Guide works in the browser:", slug, flush=True)
        # All of them at once, so one run is enough to fix them.
        assert not too_wide, "pages wider than the window:\n" + "\n".join(" | ".join(row) for row in too_wide)
    print("GUIDE CHECKS PASSED")


if __name__ == "__main__":
    main()
