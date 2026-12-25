"""Check what search engines and share previews read, in the generated files.

Every page: one address per language with a canonical link, language pairs that point to
each other, its own title and description, one h1 and no skipped heading level, texts in
the page's language, a share picture that exists, true structured data without ratings,
and links that lead somewhere. Every site: robots.txt and sitemaps that name exactly its
pages, and an error page in each language that is the only thing search engines leave out.
"""
from collections import Counter
from html.parser import HTMLParser
import json
from pathlib import Path
import re
import sys
from urllib.parse import urljoin, urlsplit
import xml.etree.ElementTree as ET

from PIL import Image

import apps
import downloads
from downloads import APPS
import seo

ARABIC = re.compile(r"[\u0600-\u06FF]")
FOLDERS = {
    "maktab.hamzalabs.dev": apps.SITE,
    **{f"{slug}.hamzalabs.dev": apps.SITES_DIR / slug for slug in (*apps.STANDALONE_SLUGS, "bareed")},
}
TYPES = {"index": {"Organization", "WebSite", "FAQPage"}, "help": {"BreadcrumbList", "FAQPage"},
         "web": {"BreadcrumbList", "WebApplication"}, "downloads": {"BreadcrumbList", "SoftwareApplication"},
         "app": {"SoftwareApplication", "BreadcrumbList", "FAQPage"}, "guide": {"BreadcrumbList"}}


class Page(HTMLParser):
    def __init__(self, text: str):
        super().__init__()
        self.root, self.meta, self.links, self.hrefs, self.ids = {}, {}, {}, [], set()
        self.heads, self.images, self.labels, self.title, self.data = [], [], [], "", ""
        self.other = 0  # Inside an element in another language, such as the language link
        self.open, self.into = [], None
        self.feed(text)

    def handle_starttag(self, tag, attrs):
        a = dict(attrs)
        if tag == "html":
            self.root = a
        elif "lang" in a and a["lang"] != self.root.get("lang"):
            self.other += 1
        if tag not in ("meta", "link", "img", "input", "br", "hr", "path", "line", "circle", "polyline", "source", "wbr"):
            self.open.append("lang" in a and tag != "html" and a["lang"] != self.root.get("lang"))
        if "id" in a:
            self.ids.add(a["id"])
        if tag == "meta" and (a.get("name") or a.get("property")):
            key = a.get("name") or a["property"]
            assert key not in self.meta, f"{key} is there twice"
            self.meta[key] = a["content"]
        elif tag == "link" and a["rel"] in ("canonical", "alternate"):
            self.links[a.get("hreflang", "canonical")] = a["href"]
        elif tag == "a":
            self.hrefs.append(a.get("href", ""))
        elif tag == "img":
            self.images.append(a)
        elif re.fullmatch("h[1-6]", tag):
            self.heads.append([int(tag[1]), ""])
            self.into = "head"
        elif tag == "title":
            self.into = "title"
        elif tag == "script" and a.get("type") == "application/ld+json":
            self.into = "data"
        if not self.other:
            self.labels += [a[k] for k in ("aria-label", "alt", "title", "placeholder") if a.get(k)]

    def handle_startendtag(self, tag, attrs):
        depth = len(self.open), self.other
        self.handle_starttag(tag, attrs)
        del self.open[depth[0]:]
        self.other = depth[1]

    def handle_endtag(self, tag):
        if self.open and self.open.pop():
            self.other -= 1
        if tag in ("title", "script") or re.fullmatch("h[1-6]", tag):
            self.into = None

    def handle_data(self, data):
        if self.into == "head":
            self.heads[-1][1] += data
        elif self.into == "title":
            self.title += data
        elif self.into == "data":
            self.data += data


def pages() -> dict[str, tuple[Page, str]]:
    found = {}
    for host, folder in FOLDERS.items():
        texts = {p.relative_to(folder).as_posix(): p.read_text(encoding="utf-8") for p in folder.rglob("*.html")}
        for path, text in seo.pages(texts).items():
            found[f"https://{host}/{path}"] = Page(text), text
    return found


def kind(url: str) -> str:
    host, path = urlsplit(url).netloc, urlsplit(url).path.strip("/")
    if "guide" in path.split("/"):
        return "guide"
    if host != "maktab.hamzalabs.dev":
        return "app"
    name = path.removeprefix("en").strip("/")
    return {"": "index", "bareed": "app"}.get(name, name)


def check_page(url: str, page: Page, text: str, found: dict, data: dict) -> None:
    lang = page.root["lang"]
    path = urlsplit(url).path
    assert lang == ("en" if "maktab." in url and path.startswith("/en/") or "maktab." not in url and not path.startswith("/ar/") else "ar")
    assert page.root["dir"] == ("rtl" if lang == "ar" else "ltr"), "direction"
    assert "noindex" not in page.meta.get("robots", ""), "a page of the site must not be left out of search"

    # Addresses
    links = page.links
    assert links["canonical"] == links[lang] == page.meta["og:url"] == url, links
    assert set(links) == {"canonical", "ar", "en", "x-default"} and links["x-default"] == links["en"], links
    for code in ("ar", "en"):
        twin = found[links[code]][0]
        assert twin.root["lang"] == code and twin.links["ar"] == links["ar"] and twin.links["en"] == links["en"], links

    # Words
    desc = page.meta["description"]
    guide = kind(url) == "guide"
    assert 10 <= len(page.title) <= (90 if guide else 65), (len(page.title), page.title)
    assert (30 if guide else 90) <= len(desc) <= 170, (len(desc), desc)
    assert bool(ARABIC.search(page.title)) == (lang == "ar") or guide, page.title
    assert bool(ARABIC.search(desc)) == (lang == "ar") or guide, desc
    levels = [level for level, _ in page.heads]
    assert levels.count(1) == 1 and levels[0] == 1, page.heads[:4]
    assert all(b <= a + 1 for a, b in zip(levels, levels[1:])), page.heads
    assert all(words.strip() for _, words in page.heads), "an empty heading"
    if lang == "en" and not guide:
        assert not [t for t in page.labels if ARABIC.search(t)], [t for t in page.labels if ARABIC.search(t)][:3]
    if lang == "ar" and not guide:
        assert not [t for t in page.labels if not ARABIC.search(t)], [t for t in page.labels if not ARABIC.search(t)][:3]
    for img in page.images:
        assert "alt" in img and img.get("width") and img.get("height"), img

    # Share preview
    for key in ("title", "description", "image"):
        assert page.meta["og:" + key] == page.meta["twitter:" + key], key
    assert page.meta["og:title"] == page.title and page.meta["og:description"] == desc
    assert page.meta["og:image:alt"] and page.meta["og:site_name"] and page.meta["og:locale"].startswith(lang)
    image = urlsplit(page.meta["og:image"])
    assert image.path.endswith(f"-{lang}.png"), image.path
    with Image.open(FOLDERS[image.netloc] / image.path.lstrip("/")) as im:
        assert im.size == (1200, 630), image.path

    # Structured data
    graph = json.loads(page.data)["@graph"]
    assert {x["@type"] for x in graph} == TYPES[kind(url)], [x["@type"] for x in graph]
    assert not re.search(r"aggregateRating|reviewCount|\"Review\"", page.data), "no ratings: there are none"
    visible = seo.words(re.search(r"<main.*?</main>", text, re.S)[0])
    for item in graph:
        if item["@type"] == "SoftwareApplication":
            app = next(a for a in APPS if item["name"] in (a, apps.APPS_BY_SLUG[a.lower()]["ar"]))
            info = data["apps"][app]
            assert "v" + item["softwareVersion"] == info["tag"] and info["tag"] in visible, app
            assert item["downloadUrl"] == [f["url"] for f in info["files"].values()], app
            assert all(f'href="{u}"' in text for u in item["downloadUrl"]), "a download that is not on the page"
            assert item["offers"]["price"] == "0" and item["publisher"]["name"] == seo.ORG
        elif item["@type"] == "WebApplication":
            assert item["url"] == seo.WEB_APP and f'href="{seo.WEB_APP}"' in text and item["name"] in visible, item
        elif item["@type"] == "FAQPage":
            for q in item["mainEntity"]:
                assert q["name"] in visible and q["acceptedAnswer"]["text"] in visible, q["name"]
        elif item["@type"] == "BreadcrumbList":
            assert item["itemListElement"][-1]["item"] == url, item
            assert all(x["item"] in found or "bareed." in x["item"] for x in item["itemListElement"]), item


def check_links(url: str, page: Page, found: dict) -> None:
    for href in page.hrefs:
        if href.startswith("#"):
            assert href[1:] in page.ids, f"{href}: no such place"
            continue
        parts = urlsplit(urljoin(url, href))
        if parts.netloc not in FOLDERS:
            continue
        assert "lang=" not in parts.query, f"{href} is an old address"
        target = f"https://{parts.netloc}{parts.path}"
        if parts.netloc.startswith("bareed.") and "/guide" not in parts.path:
            continue  # From Bareed's repository
        assert target in found, f"{href} leads nowhere"
        assert not parts.fragment or parts.fragment in found[target][0].ids, f"{href}: no such place"


def check_site(host: str, folder: Path, found: dict) -> None:
    mine = {url for url in found if urlsplit(url).netloc == host}
    ns = {"s": "http://www.sitemaps.org/schemas/sitemap/0.9", "x": "http://www.w3.org/1999/xhtml"}
    listed = []
    maps = sorted(folder.rglob("sitemap.xml"))
    for path in maps:
        prefix = f"https://{host}/" + path.parent.relative_to(folder).as_posix().removeprefix(".")
        for entry in ET.parse(path).getroot().findall("s:url", ns):
            loc = entry.find("s:loc", ns).text
            assert loc.startswith(prefix), (path, loc)
            listed.append(loc)
            pairs = {x.get("hreflang"): x.get("href") for x in entry.findall("x:link", ns)}
            assert pairs == {k: v for k, v in found[loc][0].links.items() if k != "canonical"}, loc
    assert Counter(listed) == Counter(mine), (host, mine ^ set(listed))
    if host.startswith("bareed."):
        missing = ("guide/404.html", "ar/guide/404.html")
    else:
        robots = (folder / "robots.txt").read_text(encoding="utf-8")
        assert robots == f"User-agent: *\nAllow: /\n\nSitemap: https://{host}/sitemap.xml\n", robots
        missing = ("404.html", "en/404.html" if host.startswith("maktab.") else "ar/404.html")
    config = re.sub(r"(?m)^\s*//.*$", "", (folder / "wrangler.jsonc").read_text(encoding="utf-8"))
    assert json.loads(config)["assets"]["not_found_handling"] == "404-page", host
    for name in missing:
        page = Page((folder / name).read_text(encoding="utf-8"))
        assert page.meta["robots"] == "noindex" and not page.links, name
        check_links(f"https://{host}/any/where", page, found)


def main(only: tuple[str, ...] = ()) -> None:
    """only: names of apps, to hear just what is wrong with their guides."""
    found, data = pages(), downloads.read()
    problems = []
    for url, (page, text) in found.items():
        for check in (lambda: check_page(url, page, text, found, data), lambda: check_links(url, page, found)):
            try:
                check()
            except (AssertionError, KeyError, StopIteration) as e:
                problems.append(f"{url}: {type(e).__name__} {e}")
    for what, get in (("title", lambda p: p.title), ("description", lambda p: p.meta["description"])):
        for text, times in Counter(get(p) for p, _ in found.values()).items():
            if times > 1:
                where = [url for url, (p, _) in found.items() if get(p) == text]
                problems.append(f"{', '.join(where)}: {times} pages have the {what} {text!r}")
    for host, folder in FOLDERS.items():
        try:
            check_site(host, folder, found)
        except (AssertionError, KeyError) as e:
            problems.append(f"{host}: {type(e).__name__} {e}")
    if only:
        problems = [p for p in problems if any(re.search(rf"https://{slug}\.hamzalabs\.dev/(ar/)?guide/", p) for slug in only)]
    assert not problems, f"{len(problems)} problems:\n" + "\n".join(problems[:40])
    print(f"SEARCH CHECKS PASSED: {len(found)} pages")


if __name__ == "__main__":
    main(tuple(sys.argv[1:]))
