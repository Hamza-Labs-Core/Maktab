# -*- coding: utf-8 -*-
"""Build the user guide pages of each app from the recorded copies in guides/.

Each app keeps its guide in its own repository, in docs/guide/{en,ar}/NN-slug.md.
guides/guides.json records the commit every copy came from, so a build is offline.

    python scripts/site/guides.py --refresh
        Read the guide of each released version (the tag in website/downloads.json).
        An app whose release has no guide yet uses its main branch instead.
    python scripts/site/guides.py --refresh Rosoom=refs/pull/70/head
        Record a copy from a pull request. It is checked but never published.
"""
import hashlib
from html import escape
from io import BytesIO
import json
from pathlib import Path, PurePosixPath
import os
import posixpath
import re
import shutil
import subprocess
import sys
import unicodedata
import urllib.error
import urllib.request
from concurrent.futures import ThreadPoolExecutor
from functools import lru_cache

from PIL import Image

HERE = Path(__file__).resolve().parent
COPIES = HERE / "guides"
RECORD = COPIES / "guides.json"
LANGS = ("en", "ar")
OWNER = "Hamza-Labs-Core"

TEXT = {
    "en": dict(
        guide="{} guide", contents="Contents", toc="On this page", prev="Previous", next="Next",
        search="Search the guide", after="Covers the version after {}.", version="Covers version {}.",
        none="No results", one="1 result", many="{} results", anchor="Link to this section: {}",
        missing="This page does not exist", missing_lead="The address may be mistyped, or the page may have moved.",
        home="{} home page", help="Help and shortcuts",
    ),
    "ar": dict(
        guide="دليل {}", contents="المحتويات", toc="في هذه الصفحة", prev="السابق", next="التالي",
        search="ابحث في الدليل", after="يغطي الإصدار الذي يلي {}.", version="يغطي الإصدار {}.",
        none="لا توجد نتائج", one="نتيجة واحدة", many="عدد النتائج: {}", anchor="رابط هذا القسم: {}",
        missing="هذه الصفحة غير موجودة", missing_lead="قد يكون في العنوان خطأ، أو نُقلت الصفحة.",
        home="الصفحة الرئيسية: {}", help="المساعدة والاختصارات",
    ),
}


class GuideError(Exception):
    """A guide that must not be published as it is."""


# --- Markdown -----------------------------------------------------------------
# Only what the guides use. Every character of the source is escaped; the tags in
# INLINE are the only HTML that has an effect.

INLINE = re.compile(
    r"\\(?P<esc>[\\`*_{}\[\]()#+\-.!|<>~])"
    r"|(?P<tick>`+)(?P<code>[^`]+)(?P=tick)"
    r"|<kbd>(?P<kbd>[^<>]*)</kbd>"
    r"|(?P<br><br ?/?>)"
    r"|!\[(?P<alt>[^\[\]]*)\]\((?P<src>[^()\s]+)\)"
    r"|\[(?P<label>[^\[\]]+)\]\((?P<href>[^()\s]+)\)"
    r"|\*\*(?P<strong>(?:[^*]|\*(?!\*))+)\*\*"
    r"|\*(?P<em>[^*\s](?:[^*]*[^*\s])?)\*"
)
ITEM = re.compile(r"( *)([-*+]|(\d{1,9})[.)])( +)(?=\S)")
HEADING = re.compile(r"(#{1,6}) +(.+?)(?: +#+)?$")
RULE = re.compile(r"(?:-{3,}|\*{3,}|_{3,})$")
TABLE_RULE = re.compile(r"\|? *:?-+:? *(?:\| *:?-+:? *)*\|?$")
ARABIC_RUN = re.compile(r"[\u0600-\u06ff]+(?:[ ][\u0600-\u06ff]+)*")


def cells(line: str) -> list[str]:
    line = line.strip().removeprefix("|")
    if line.endswith("|") and not line.endswith("\\|"):
        line = line[:-1]
    return [c.strip().replace("\\|", "|") for c in re.split(r"(?<!\\)\|", line)]


def starts_block(line: str) -> bool:
    text = line.strip()
    return bool(HEADING.match(text) or ITEM.match(line) or RULE.match(text) or text.startswith(("```", ">", "|")))


def parse(lines: list[str]) -> list[tuple]:
    out: list[tuple] = []
    i = 0
    while i < len(lines):
        line = lines[i]
        text = line.strip()
        if not text:
            i += 1
        elif text.startswith("```"):
            body = []
            i += 1
            while i < len(lines) and lines[i].strip() != "```":
                body.append(lines[i])
                i += 1
            if i == len(lines):
                raise GuideError("a code block is not closed")
            i += 1
            out.append(("code", "\n".join(body)))
        elif m := HEADING.match(text):
            out.append(("h", len(m[1]), m[2]))
            i += 1
        elif RULE.match(text):
            out.append(("hr",))
            i += 1
        elif text.startswith(">"):
            body = []
            while i < len(lines) and lines[i].strip().startswith(">"):
                body.append(re.sub(r"^ *> ?", "", lines[i]))
                i += 1
            out.append(("quote", parse(body)))
        elif text.startswith("|"):
            rows = []
            while i < len(lines) and lines[i].strip().startswith("|"):
                rows.append(lines[i].strip())
                i += 1
            if len(rows) < 2 or not TABLE_RULE.match(rows[1]):
                raise GuideError(f"a table has no header row: {rows[0]}")
            head, *body = [cells(r) for n, r in enumerate(rows) if n != 1]
            if any(len(r) != len(head) for r in body):
                raise GuideError(f"a table row has the wrong number of cells under {rows[0]}")
            out.append(("table", head, body))
        elif m := ITEM.match(line):
            ordered = m[3] is not None
            start = int(m[3]) if ordered else None
            margin = len(m[1])
            items = []
            while i < len(lines) and (m := ITEM.match(lines[i])) and len(m[1]) == margin and (m[3] is not None) == ordered:
                indent = m.end()
                body = [lines[i][indent:]]
                i += 1
                while i < len(lines):
                    if not lines[i].strip():
                        # A blank line belongs to the item only when indented text follows it.
                        rest = next((x for x in lines[i:] if x.strip()), "")
                        if len(rest) - len(rest.lstrip()) < indent:
                            break
                        body.append("")
                    elif lines[i].startswith(" " * indent):
                        body.append(lines[i][indent:])
                    elif starts_block(lines[i]):
                        break
                    else:
                        body.append(lines[i].strip())
                    i += 1
                items.append(parse(body))
                following = next((n for n in range(i, len(lines)) if lines[n].strip()), len(lines))
                if following < len(lines) and ITEM.match(lines[following]):
                    i = following
            out.append(("list", start, items))
        else:
            body = []
            while i < len(lines) and lines[i].strip() and (not body or not starts_block(lines[i])):
                body.append(lines[i].strip())
                i += 1
            out.append(("p", "\n".join(body)))
    return out


def plain(source: str) -> str:
    """The words of a line, without any markup."""
    def text(m: re.Match) -> str:
        for name in ("esc", "code", "kbd", "alt"):
            if m[name] is not None:
                return m[name]
        if m["br"]:
            return " "
        return plain(m["label"] or m["strong"] or m["em"])
    return re.sub(r"\s+", " ", INLINE.sub(text, source)).strip()


def words(nodes: list[tuple]) -> str:
    parts = []
    for node in nodes:
        if node[0] in ("p", "code"):
            parts.append(plain(node[1]) if node[0] == "p" else node[1])
        elif node[0] == "h":
            parts.append(plain(node[2]))
        elif node[0] == "quote":
            parts.append(words(node[1]))
        elif node[0] == "list":
            parts.extend(words(item) for item in node[2])
        elif node[0] == "table":
            parts.extend(plain(c) for row in [node[1], *node[2]] for c in row)
    return " ".join(p for p in parts if p)


def shape(nodes: list[tuple]) -> list:
    """What must be the same in both languages."""
    out = []
    for node in nodes:
        if node[0] == "h":
            out.append(f"h{node[1]}")
        elif node[0] == "list":
            out.append(["ol" if node[1] is not None else "ul", *[shape(item) for item in node[2]]])
        elif node[0] == "table":
            out.append(f"table {len(node[1])}x{len(node[2])}")
        elif node[0] == "quote":
            out.append(["quote", *shape(node[1])])
        else:
            out.append(node[0])
    return out


def fold_anchor(text: str) -> str:
    return "".join(c for c in unicodedata.normalize("NFC", text) if unicodedata.category(c) != "Mn")


def slugify(heading: str) -> str:
    text = re.sub(r"[^\w\- ]", "", fold_anchor(plain(heading)).lower())
    return re.sub(r" ", "-", text.strip())


# --- One guide ----------------------------------------------------------------

# A page keeps one address, also when an older release has it under another file name.
SAME_PAGE = {"fixing-problems": "fix-problems"}

# Links to a heading that has another name now, or is gone, still lead to its place:
# (app, page) -> old address: the address now, or "" for the top of the page.
MOVED = {
    ("jadawel", "sort-filter-and-charts"): {
        "show-only-some-values": "show-only-some-rows", "إظهار-بعض-القيم-فقط": "إظهار-بعض-الصفوف-فقط",
    },
    ("wathaeq", "not-supported-yet"): {"other": "", "أخرى": ""},
}


class Page:
    def __init__(self, name: str, source: str):
        self.file = name
        self.source = source
        self.references: list[Page] = []
        slug = re.fullmatch(r"\d\d-([a-z0-9-]+)\.md", name)[1]
        self.slug = SAME_PAGE.get(slug, slug)
        self.nodes = parse(source.splitlines())
        heads = [n for n in self.nodes if n[0] == "h"]
        if not self.nodes or self.nodes[0][:2] != ("h", 1) or sum(h[1] == 1 for h in heads) != 1:
            raise GuideError(f"{name}: needs one level 1 heading, on the first line")
        self.title = plain(heads[0][2])
        # (level, anchor, text), in page order
        self.heads: list[tuple[int, str, str]] = []
        seen: dict[str, int] = {}
        for level, text in ((h[1], h[2]) for h in heads):
            anchor = slugify(text)
            if not anchor:
                raise GuideError(f"{name}: heading without letters: {text}")
            count = seen.get(anchor, 0)
            seen[anchor] = count + 1
            self.heads.append((level, f"{anchor}-{count}" if count else anchor, plain(text)))

    def sections(self) -> list[tuple[str, str, str]]:
        """(heading, anchor, words) of every part of the page, for the search."""
        out, heads, body = [], iter(self.heads), []
        current = None
        for node in [*self.nodes, None]:
            if node is None or node[0] == "h":
                if current:
                    out.append((current[2], "" if current[0] == 1 else current[1], words(body)))
                if node is not None:
                    current, body = next(heads), []
            else:
                body.append(node)
        return out


def page_text(source: bytes) -> str:
    text = source.decode("utf-8").replace("\r\n", "\n")
    digest = hashlib.sha256(source).hexdigest()
    # Nosos 0.1.69 and 0.1.70 reverse the "Open a document" and legacy ".doc" Arabic sections.
    # Reorder only those exact pages for paired anchors. Keep the Git copy intact.
    if digest == "7c1d0a0bb22a54268f1825a101925d8612033e628f387b260e56cd7d4c27499b":
        intro, legacy, opening, rest = text.split("\n## ", 3)
        return "\n## ".join((intro, opening, legacy, rest))
    if digest == "e679d3a3f40ad694eca378af2ceb698454b462c89bd4a32ce4636b3cd0e1b1e2":
        intro, templates, legacy, opening, rest = text.split("\n## ", 4)
        return "\n## ".join((intro, templates, opening, legacy, rest))
    # Shara2e7 0.1.69 puts the Linux alsa-utils sentence of "Record a presentation"
    # in its own Arabic paragraph instead of the opening paragraph as in English.
    if digest == "56bba1dc7862b05ac8d0292bd3e2089eb38753d7e8c977703fc574ebbb71f946":
        alsa = "على لينكس ثبّت حزمة alsa-utils للتسجيل من الميكروفون وتشغيل الصوت."
        return text.replace("\n\n" + alsa + "\n\n", "\n\n").replace(
            "واسمح باستخدام الميكروفون.",
            "واسمح باستخدام الميكروفون. " + alsa,
            1,
        )
    # Jadawel 0.1.89 shipped question marks in place of two Arabic passages.
    # Match the damaged passages themselves as the surrounding guide evolves.
    if "???" in text:
        lines = text.split("\n")
        for i, line in enumerate(lines):
            if "???" not in line:
                continue
            if line.startswith("- `=MODE.SNGL(B2:B20)`"):
                lines[i] = (
                    "- `=MODE.SNGL(B2:B20)`: الرقم الأكثر تكرارًا. إذا تساوت عدة أرقام في عدد مرات التكرار، "
                    "تعرض `MODE.SNGL` أولها في القائمة. وتسردها `MODE.MULT` بترتيب ظهورها الأول."
                )
            elif "`=TREND(C2:C13,A2:B13,A14:B16)`" in line:
                lines[i] = (
                    "للتنبؤ بالمبيعات بناءً على السعر والإنفاق الإعلاني معًا، ضع المبيعات السابقة في C2:C13 "
                    "والسعر والإنفاق الإعلاني في A2:B13. أدخل الأزواج الثلاثة التالية في A14:B16 "
                    "واكتب `=TREND(C2:C13,A2:B13,A14:B16)` في C14. اترك الخليتين C15 وC16 فارغتين للتوقعين الآخرين."
                )
        return "\n".join(lines)
    return text


class Guide:
    """The guide of one app, from {path under docs/guide: bytes}."""

    def __init__(self, slug: str, files: dict[str, bytes]):
        self.slug = slug
        self.files = files
        self.pages: dict[str, list[Page]] = {}
        for lang in LANGS:
            names = sorted(p[3:] for p in files if re.fullmatch(lang + r"/\d\d-[a-z0-9-]+\.md", p))
            self.pages[lang] = [Page(n, page_text(files[f"{lang}/{n}"])) for n in names]
        en, ar = (self.pages[lang] for lang in LANGS)
        if not en or [p.file for p in en] != [p.file for p in ar]:
            raise GuideError(f"{slug}: the pages differ between en and ar")
        slugs = [p.slug for p in en]
        if len(set(slugs)) != len(slugs) or {"index", "404", "assets", "img", "search"} & set(slugs):
            raise GuideError(f"{slug}: a page name is repeated or reserved")
        for a, b in zip(en, ar):
            if shape(a.nodes) != shape(b.nodes):
                raise GuideError(f"{slug}: {a.file} is built differently in en and ar")
        if slug == "jadawel":
            self.split_reference("enter-and-edit", "formulas", "formulas-that-fill-more-than-one-cell",
                                 "select-cells", "Formulas and functions", "الصيغ والدوال")
            self.split_reference("enter-and-edit", "financial-and-auditing", "loans-savings-and-investments",
                                 "insert-delete-or-clear-cells", "Financial functions and formula auditing",
                                 "الدوال المالية وتدقيق الصيغ")
            self.split_reference("sort-filter-and-charts", "charts-and-shapes", "insert-a-chart",
                                 "sales-by-month-as-a-percentage-of-the-total",
                                 "Charts, pictures and shapes", "المخططات والصور والأشكال")
            self.split_reference("sort-filter-and-charts", "summaries-and-analysis",
                                 "sales-by-month-as-a-percentage-of-the-total", None,
                                 "Pivot tables, queries and analysis",
                                 "الجداول المحورية والاستعلامات والتحليل")
        elif slug == "nosos":
            self.split_reference("write-and-format", "tables-and-pages",
                                 "edit-a-table-inside-a-cell", "insert-and-update-a-field",
                                 "Tables, pictures and pages", "الجداول والصور والصفحات")
            self.split_reference("write-and-format", "sections-and-review", "insert-and-update-a-field",
                                 "charts-text-boxes-and-shapes", "Sections, review and layout",
                                 "الأقسام والمراجعة والتخطيط")
            self.split_reference("write-and-format", "references-and-tools", "charts-text-boxes-and-shapes",
                                 None, "Drawings, references and tools", "الرسوم والمراجع والأدوات")
        elif slug == "shara2e7":
            self.split_reference("work-with-objects", "text-and-tables", "write-text",
                                 "colors", "Text and tables", "النصوص والجداول")
        self.pictures: dict[str, bytes] = {}
        for lang in LANGS:
            for page in self.pages[lang]:
                Renderer(self, lang, page).body()

    def split_reference(self, source: str, slug: str, first: str, stop: str | None, en: str, ar: str) -> None:
        """Give a long reference section its own page in both languages."""
        for i, page in enumerate(self.pages["en"]):
            if page.slug != source:
                continue
            headings = [anchor for level, anchor, _ in page.heads if level == 2]
            if first not in headings or (stop is not None and stop not in headings):
                return
            start = headings.index(first) + 1
            end = headings.index(stop) + 1 if stop is not None else len(headings) + 1
            if start >= end or any(p.slug == slug for p in self.pages["en"]):
                return
            for lang, title in (("en", en), ("ar", ar)):
                pages = self.pages[lang]
                current = pages[i]
                name = current.file
                parts = current.source.split("\n## ")
                reference = Page(f"{name[:2]}-{slug}.md", "# " + title + "\n## " + "\n## ".join(parts[start:end]))
                original = Page(name, "\n## ".join(parts[:start] + parts[end:]))
                original.references = [*current.references, reference]
                pages[i:i + 1 + len(current.references)] = [original, *original.references]
            return

    def picture(self, lang: str, src: str) -> tuple[dict[str, str], tuple[int, int]]:
        """Paths and size of a picture. It needs dark and light files, each at 1x and 2x:
        name-dark.webp, name-dark@2x.webp, name-light.webp and name-light@2x.webp."""
        path = posixpath.normpath(f"{lang}/{src}")
        m = re.fullmatch(r"((?:(?:en|ar)/)?img/[a-z0-9-]+)-(?:dark|light)\.(webp|png)", path)
        if not m:
            raise GuideError(f"{self.slug}: picture {src} must be img/name-dark.webp or .png")
        paths, sizes = {}, {}
        for theme in ("dark", "light"):
            for scale in ("", "@2x"):
                file = f"{m[1]}-{theme}{scale}.{m[2]}"
                if file not in self.files:
                    raise GuideError(f"{self.slug}: picture {file} is missing")
                with Image.open(BytesIO(self.files[file])) as im:
                    if im.format != m[2].upper():
                        raise GuideError(f"{self.slug}: {file} is really {im.format}")
                    sizes[theme + scale] = im.size
                paths[theme + scale] = file
                self.pictures[file] = self.files[file]
        w, h = sizes["dark"]
        if sizes != {"dark": (w, h), "light": (w, h), "dark@2x": (2 * w, 2 * h), "light@2x": (2 * w, 2 * h)}:
            raise GuideError(f"{self.slug}: the four files of {m[1]} do not match in size: {sizes}")
        return paths, (w, h)

    def search_files(self, lang: str) -> dict[str, str]:
        pages = self.pages[lang]
        data = {
            "pages": [[p.title, p.slug] for p in pages],
            "sections": [[n, *s] for n, p in enumerate(pages) for s in p.sections()],
        }

        def encode(value) -> str:
            return json.dumps(value, ensure_ascii=False, separators=(",", ":")) + "\n"

        index = encode(data)
        if len(index.encode()) <= 150_000:
            return {"search.json": index}
        # Keep each request bounded without dropping any searchable text.
        sections = data["sections"]
        middle = len(sections) // 2
        data["sections"] = sections[:middle]
        data["more"] = "search-more.json"
        return {"search.json": encode(data), data["more"]: encode(sections[middle:])}


class Renderer:
    def __init__(self, guide: Guide, lang: str, page: Page):
        self.guide, self.lang, self.page = guide, lang, page

    def text(self, raw: str) -> str:
        """Escape text and isolate the runs that read in the other direction."""
        import apps
        pattern, tag = (apps._LATIN_RUN_RE, 'dir="ltr"') if self.lang == "ar" else (ARABIC_RUN, 'lang="ar" dir="rtl"')
        out, last = [], 0
        for m in pattern.finditer(raw):
            out += [escape(raw[last:m.start()]), f"<bdi {tag}>{escape(m[0])}</bdi>"]
            last = m.end()
        return "".join(out) + escape(raw[last:])

    def link(self, target: str) -> str:
        """A page address for a link in the source. Every target must exist."""
        if re.fullmatch(r"https://[A-Za-z0-9.-]+(?:[/?#][^\s\"'<>]*)?", target):
            return target
        m = re.fullmatch(r"(\d\d-[a-z0-9-]+\.md)?(?:#(.+))?", target)
        pages = {p.file: p for p in self.guide.pages[self.lang]}
        page = pages.get(m[1]) if m and m[1] else self.page
        if not m or page is None:
            raise GuideError(f"{self.guide.slug}: {self.lang}/{self.page.file} links to {target}, which does not exist")
        if m[2]:
            folded = fold_anchor(m[2])
            for ref in page.references:
                if folded in {h[1] for h in ref.heads}:
                    page = ref
                    break
        url = "" if page is self.page and m[2] else page.slug
        if m[2]:
            anchor = fold_anchor(m[2])
            if anchor not in [h[1] for h in page.heads]:
                raise GuideError(f"{self.guide.slug}: {self.lang}/{self.page.file} links to {target}: no such heading")
            # The first heading is the page itself.
            if anchor != page.heads[0][1] or not url:
                url += "#" + anchor
        return url

    def image(self, alt: str, src: str) -> str:
        if not alt.strip():
            raise GuideError(f"{self.guide.slug}: {self.lang}/{self.page.file}: {src} has no description")
        paths, (w, h) = self.guide.picture(self.lang, src)
        base = "img/" if self.lang == "en" else "../../guide/img/"
        return "".join(
            f'<img class="only-{t}" src="{base}{paths[t]}" srcset="{base}{paths[t]} 1x, {base}{paths[t + "@2x"]} 2x"'
            f' alt="{escape(alt)}" width="{w}" height="{h}" loading="lazy" />'
            for t in ("dark", "light")
        )

    def inline(self, source: str) -> str:
        out, last = [], 0
        for m in INLINE.finditer(source):
            out.append(self.words(source[last:m.start()]))
            last = m.end()
            if m["esc"]:
                out.append(escape(m["esc"]))
            elif m["code"]:
                out.append(f'<code dir="ltr">{escape(m["code"].strip())}</code>')
            elif m["kbd"] is not None:
                out.append(f"<kbd>{escape(m['kbd'])}</kbd>")
            elif m["br"]:
                out.append("<br />")
            elif m["src"]:
                out.append(self.image(m["alt"], m["src"]))
            elif m["href"]:
                rel = ' rel="noopener noreferrer"' if m["href"].startswith("https:") else ""
                out.append(f'<a href="{escape(self.link(m["href"]))}"{rel}>{self.inline(m["label"])}</a>')
            elif m["strong"]:
                out.append(f"<strong>{self.inline(m['strong'])}</strong>")
            else:
                out.append(f"<em>{self.inline(m['em'])}</em>")
        return "".join(out) + self.words(source[last:])

    def words(self, raw: str) -> str:
        if "**" in raw or "](" in raw or "`" in raw:
            raise GuideError(f"{self.guide.slug}: {self.lang}/{self.page.file}: markup is not closed in: {raw.strip()[:80]}")
        return self.text(raw)

    def cell(self, source: str) -> str:
        """A formula in a table may go on in the next line after a bracket or a comma. Its text stays the same."""
        return re.sub(r"(<code[^>]*>)([^<]*\([^<]*)(?=</code>)",
                      lambda m: m[1] + re.sub(r"([(,;])(?=.)", r"\1<wbr />", m[2]), self.inline(source))

    def blocks(self, nodes: list[tuple], heads) -> str:
        out = []
        for node in nodes:
            kind = node[0]
            if kind == "h":
                level, anchor, text = next(heads)
                self.heading, self.tables = text, 0
                label = escape(TEXT[self.lang]["anchor"].format(text))
                mark = f' <a class="guide-anchor" href="#{escape(anchor)}" aria-label="{label}">#</a>' if level > 1 else ""
                out.append(self.moved(level, anchor))
                out.append(f'<h{level} id="{escape(anchor)}">{self.inline(node[2])}{mark}</h{level}>')
            elif kind == "p":
                m = INLINE.fullmatch(node[1])
                tag = "figure" if m and m["src"] else "p"
                out.append(f"<{tag}>{self.inline(node[1])}</{tag}>")
            elif kind == "code":
                out.append(f'<pre dir="ltr" tabindex="0"><code>{escape(node[1])}</code></pre>')
            elif kind == "hr":
                out.append("<hr />")
            elif kind == "quote":
                out.append(f"<blockquote>{self.blocks(node[1], heads)}</blockquote>")
            elif kind == "list":
                tag = "ul" if node[1] is None else "ol"
                start = f' start="{node[1]}"' if node[1] not in (None, 1) else ""
                items = []
                for item in node[2]:
                    lead = ""
                    if item and item[0][0] == "p" and sum(n[0] == "p" for n in item) == 1:
                        lead, item = self.inline(item[0][1]), item[1:]
                    items.append(f"<li>{lead}{self.blocks(item, heads)}</li>")
                out.append(f"<{tag}{start}>{''.join(items)}</{tag}>")
            elif kind == "table":
                head = "".join(f'<th scope="col">{self.cell(c)}</th>' for c in node[1])
                rows = "".join("<tr>" + "".join(f"<td>{self.cell(c)}</td>" for c in row) + "</tr>\n" for row in node[2])
                # The box can scroll sideways, so the keyboard must reach it, and it needs a name.
                self.tables += 1
                label = escape(self.heading + (f" ({self.tables})" if self.tables > 1 else ""))
                out.append(f'<div class="guide-table" tabindex="0" role="region" aria-label="{label}"><table><thead><tr>{head}</tr></thead><tbody>\n{rows}</tbody></table></div>')
        return "\n".join(x for x in out if x)

    def moved(self, level: int, anchor: str) -> str:
        """The old addresses of a heading. One that has no heading left is at the top."""
        now = {a for _, a, _ in self.page.heads}
        return "".join(
            f'<span class="guide-moved" id="{escape(old)}"></span>'
            for old, new in MOVED.get((self.guide.slug, self.page.slug), {}).items()
            if old not in now and bool(re.search("[a-z]", old)) == (self.lang == "en")
            and (new == anchor or level == 1 and new not in now)
        )

    def body(self) -> str:
        body = self.blocks(self.page.nodes, iter(self.page.heads))
        # Existing bookmarks still land on a link to the requested section.
        own = {a for _, a, _ in self.page.heads}
        for ref in self.page.references:
            items = []
            for _, a, text in ref.heads[1:]:
                attr = "" if a in own else f' id="{escape(a)}"'
                own.add(a)
                items.append(f'<li{attr}><a href="{ref.slug}#{escape(a)}">{self.text(text)}</a></li>')
            body += f'<p><a href="{ref.slug}">{self.text(ref.title)}</a></p><ul>{"".join(items)}</ul>'
        return body


# --- Recorded copies ----------------------------------------------------------

def record() -> dict[str, dict]:
    return json.loads(RECORD.read_text(encoding="utf-8"))


def published(slug: str) -> bool:
    """A copy from a pull request is only checked. Everything else is on the site."""
    entry = record().get(slug)
    return bool(entry) and not entry["ref"].startswith("refs/pull/")


def git_hash(kind: str, data: bytes) -> bytes:
    return hashlib.sha1(f"{kind} {len(data)}\0".encode() + data, usedforsecurity=False).digest()


def tree_hash(files: dict[str, bytes]) -> str:
    """The id git gives this folder, so a copy can be compared with its commit offline."""
    def tree(items: dict[str, bytes]) -> bytes:
        entries, folders = [], {}
        for path, data in items.items():
            top, _, rest = path.partition("/")
            if rest:
                folders.setdefault(top, {})[rest] = data
            else:
                entries.append((top, b"100644", git_hash("blob", data)))
        entries += [(name + "/", b"40000", tree(sub)) for name, sub in folders.items()]
        entries.sort(key=lambda e: e[0].encode())
        return git_hash("tree", b"".join(mode + b" " + name.rstrip("/").encode() + b"\0" + sha for name, mode, sha in entries))
    return tree(files).hex()


@lru_cache
def load(slug: str) -> Guide:
    folder = COPIES / slug
    files = {p.relative_to(folder).as_posix(): p.read_bytes() for p in folder.rglob("*") if p.is_file()}
    if tree_hash(files) != record()[slug]["tree"]:
        raise SystemExit(f"{folder} differs from the recorded commit. Run python scripts/site/guides.py --refresh")
    return Guide(slug, files)


@lru_cache
def token() -> str:
    return os.environ.get("GH_TOKEN") or subprocess.check_output(["gh", "auth", "token"], text=True).strip()


def api(path: str, raw: bool = False):
    """Read from the GitHub API. None when there is no such thing."""
    request = urllib.request.Request(f"https://api.github.com/repos/{OWNER}/{path}", headers={
        "Accept": "application/vnd.github.raw" if raw else "application/vnd.github+json",
        "Authorization": "Bearer " + token(),
        "User-Agent": "maktab-website",
    })
    try:
        with urllib.request.urlopen(request, timeout=45) as answer:
            data = answer.read()
    except urllib.error.HTTPError as e:
        if e.code in (404, 422):  # 422: the commit has no such tag or branch
            return None
        raise
    return data if raw else json.loads(data)


def find(app: str, ref: str) -> tuple[str, str] | None:
    """The commit of ref and its docs/guide folder, when it has one."""
    commit = api(f"{app}/commits/{ref}")
    if commit is None:
        raise SystemExit(f"{app} has no {ref}")
    docs = api(f"{app}/git/trees/{commit['sha']}:docs")
    tree = next((e["sha"] for e in (docs or {"tree": []})["tree"] if e["path"] == "guide" and e["type"] == "tree"), None)
    return (commit["sha"], tree) if tree else None


def fetch(app: str, tree: str) -> dict[str, bytes]:
    listing = api(f"{app}/git/trees/{tree}?recursive=1")
    blobs = [e for e in listing["tree"] if e["type"] != "tree"]
    for e in blobs:
        safe = all(re.fullmatch(r"[A-Za-z0-9_@-][A-Za-z0-9_.@-]*", part) for part in PurePosixPath(e["path"]).parts)
        if e["type"] != "blob" or e["mode"] != "100644" or not safe:
            raise GuideError(f"{app}: docs/guide/{e['path']} is not a plain file")
    with ThreadPoolExecutor(8) as pool:
        contents = pool.map(lambda e: api(f"{app}/git/blobs/{e['sha']}", raw=True), blobs)
        files = dict(zip([e["path"] for e in blobs], contents))
    if tree_hash(files) != tree:
        raise GuideError(f"{app}: the download is incomplete")
    return files


def install(app: str, tree: str) -> None:
    """Replace the copy of one guide. Nothing changes when the new one is broken."""
    slug = app.lower()
    files = fetch(app, tree)
    Guide(slug, files)
    shutil.rmtree(COPIES / slug, ignore_errors=True)
    for path, data in files.items():
        dest = COPIES / slug / path
        dest.parent.mkdir(parents=True, exist_ok=True)
        dest.write_bytes(data)


def update(app: str, tag: str, old: dict | None, override: str | None) -> dict | None:
    """The record of one app after copying its guide, when it changed."""
    slug = app.lower()
    ref, found = next(((r, f) for r in (tag, "main") if (f := find(app, r))), (None, None))
    if not found and override:
        ref, found = override, find(app, override)
    if not found:
        print(app, f"stays on {old['ref']}" if old else "has no guide yet")
        return old
    commit, tree = found
    if old and (old["ref"], old["tree"]) == (ref, tree):
        commit = old["commit"]  # Other changes on main do not move the pin.
    if not old or old["tree"] != tree:
        try:
            install(app, tree)
        except (GuideError, UnicodeDecodeError) as e:
            # One bad page must not hold back the download links or the other guides.
            print(f"::warning::{app} {ref}: keeping the previous guide. {e}")
            return old
    print(app, ref, commit[:8])
    return {"ref": ref, "commit": commit, "tree": tree} | ({} if ref == tag else {"after": tag})


def save_record(entries: dict[str, dict]) -> None:
    RECORD.parent.mkdir(exist_ok=True)
    RECORD.write_text(json.dumps(entries, indent=2) + "\n", encoding="utf-8", newline="\n")
    load.cache_clear()


def refresh(overrides: dict[str, str]) -> None:
    from downloads import APPS, DATA
    tags = {app: info["tag"] for app, info in json.loads(DATA.read_text(encoding="utf-8"))["apps"].items()}
    old = record() if RECORD.exists() else {}
    with ThreadPoolExecutor(3) as pool:
        entries = dict(zip(APPS, pool.map(lambda app: update(app, tags[app], old.get(app.lower()), overrides.get(app)), APPS)))
    save_record({app.lower(): entry for app, entry in entries.items() if entry})


# --- Pages --------------------------------------------------------------------

def host(slug: str) -> str:
    return f"https://{slug}.hamzalabs.dev"


def asset_dir(slug: str) -> str:
    """Bareed's own site comes from its repository. Only /guide and /ar/guide are ours there."""
    return "guide/assets/" if slug == "bareed" else ""


def context(slug: str, lang: str, page: str):
    import apps
    root = "../" if lang == "en" else "../../"
    prefix = root + asset_dir(slug)
    if page == "404":
        # Served at any address, so every link starts at the root.
        prefix = "/" + asset_dir(slug)
        app_home = "/" if lang == "en" else "/ar/"
        guide = app_home + "guide/"
        other = "/ar/guide/" if lang == "en" else "/guide/"
        if not published(slug):
            other = "/ar/" if lang == "en" else "/"
    else:
        app_home, guide = "../", "./"
        other = ("../ar/guide/" if lang == "en" else "../../guide/") + page
    return apps.RouteCtx(
        slug, prefix=prefix, fixed_lang=lang, standalone_slug=slug, page="404" if page == "404" else "guide",
        self_href=app_home, guide_href=guide, lang_href=other, asset_url=f"{host(slug)}/{asset_dir(slug)}",
        path="guide/" + page,
    )


def names(slug: str, lang: str) -> tuple[str, str]:
    import apps
    app = apps.APPS_BY_SLUG[slug][lang]
    return app, TEXT[lang]["guide"].format(app)


def search_box(lang: str) -> str:
    t = TEXT[lang]
    # guide.js shows the form, because the search needs it.
    return f"""<form class="guide-search" role="search" data-none="{t['none']}" data-one="{t['one']}" data-many="{t['many']}" hidden>
        <input type="search" aria-label="{t['search']}" placeholder="{t['search']}" autocomplete="off" spellcheck="false" />
        <p class="sr-only" role="status"></p>
        <ol class="guide-results" hidden></ol>
      </form>"""


def wrap(ctx, slug: str, lang: str, title: str, desc: str, main: str, page: str) -> str:
    import apps
    import seo
    head = f'<link rel="stylesheet" href="{ctx.prefix}guide.css" />'
    graph = []
    if page != "404":
        app, name = names(slug, lang)
        here = seo.urls(ctx)[lang]
        contents = here.removesuffix(page)
        crumbs = [(app, contents.removesuffix("guide/")), (name, contents)]
        graph = [seo.breadcrumbs(crumbs + ([(title.removesuffix(f" — {name}"), here)] if page else []))]
    return apps.wrap_html(
        ctx, f"app-{slug} guide", escape(title), escape(title), escape(desc), escape(desc), slug, main,
        og_image=f"og-{slug}-{lang}.png", late_head=head, graph=graph,
        scripts="" if page == "404" else f'\n  <script src="{ctx.prefix}guide.js"></script>',
    )


def summary(page: Page, app: str, limit: int = 155) -> str:
    # With the name of the app, because some pages begin the same in every guide.
    text = app + ": " + words([n for n in page.nodes if n[0] != "h"])
    if len(text) <= limit:
        return text
    return text[:limit].rsplit(" ", 1)[0].rstrip("،,;:.") + "…"


def render_page(guide: Guide, lang: str, index: int) -> str:
    pages, page, t = guide.pages[lang], guide.pages[lang][index], TEXT[lang]
    app, name = names(guide.slug, lang)
    render = Renderer(guide, lang, page)
    contents = "".join(
        f'<li><a href="{p.slug}"{" aria-current=" + chr(34) + "page" + chr(34) if p is page else ""}>{render.text(p.title)}</a></li>'
        for p in pages
    )
    toc = [h for h in page.heads if h[0] in (2, 3)]
    toc_html = "".join(f'<li class="toc-{lv}"><a href="#{escape(a)}">{render.text(x)}</a></li>' for lv, a, x in toc)
    long = sum(h[0] == 2 for h in toc) >= 3
    steps = "".join(
        f'<a class="guide-{key}" rel="{key}" href="{pages[n].slug}"><span>{t[key]}</span><strong>{render.text(pages[n].title)}</strong></a>'
        for key, n in (("prev", index - 1), ("next", index + 1)) if 0 <= n < len(pages)
    )
    main = f"""
    <div class="container guide-layout{' has-toc' if long else ''}">
      <div class="guide-side">
      {search_box(lang)}
      <nav class="guide-nav" aria-label="{t['contents']}">
        <a class="guide-nav-title" href="./">{name}</a>
        <ol>{contents}</ol>
      </nav>
      </div>
      <div class="guide-main">
        <details class="guide-fold"><summary>{t['contents']}</summary><ol>{contents}</ol></details>
        {f'<details class="guide-fold guide-fold-toc"><summary>{t["toc"]}</summary><ul>{toc_html}</ul></details>' if long else ''}
        <article class="guide-article">
          <p class="guide-crumb"><a href="./">{name}</a></p>
{render.body()}
        </article>
        <nav class="guide-steps" aria-label="{t['prev']} / {t['next']}">{steps}</nav>
      </div>
      {f'<nav class="guide-toc" aria-label="{t["toc"]}"><p>{t["toc"]}</p><ul>{toc_html}</ul></nav>' if long else ''}
    </div>"""
    return wrap(context(guide.slug, lang, page.slug), guide.slug, lang, f"{page.title} — {name}", summary(page, app), main, page.slug)


def render_contents(guide: Guide, lang: str, entry: dict) -> str:
    t, pages = TEXT[lang], guide.pages[lang]
    _, name = names(guide.slug, lang)
    cards = []
    for page in pages:
        text = Renderer(guide, lang, page).text
        parts = "".join(f'<li><a href="{page.slug}#{escape(a)}">{text(x)}</a></li>' for lv, a, x in page.heads if lv == 2)
        cards.append(f'<li class="guide-card"><h2><a href="{page.slug}">{text(page.title)}</a></h2>{f"<ul>{parts}</ul>" if parts else ""}</li>')
    tag = (entry["after"] if "after" in entry else entry["ref"]).removeprefix("v")
    version = t["after" if "after" in entry else "version"].format(tag)
    main = f"""
    <div class="container guide-home">
      <h1>{name}</h1>
      <p class="guide-version">{version}</p>
      {search_box(lang)}
      <ol class="guide-cards">{''.join(cards)}</ol>
    </div>"""
    import apps
    role = apps.APPS_BY_SLUG[guide.slug][lang + "_role"]
    title = f"{name} — " + (f"{role} في حزمة مكتب" if lang == "ar" else f"{role} in Maktab")
    desc = ("، " if lang == "ar" else ", ").join(p.title for p in pages[:6])
    return wrap(context(guide.slug, lang, ""), guide.slug, lang, title, f"{name}: {desc}", main, "")


def render_missing(slug: str, lang: str) -> str:
    t = TEXT[lang]
    app, name = names(slug, lang)
    ctx = context(slug, lang, "404")
    links = [(ctx.self_href, t["home"].format(app)), (ctx.help_href, t["help"])]
    contents = ""
    if published(slug):
        guide = load(slug)
        links.insert(0, (ctx.guide_href, name))
        contents = "<ol>" + "".join(
            f'<li><a href="{ctx.guide_href}{p.slug}">{Renderer(guide, lang, p).text(p.title)}</a></li>' for p in guide.pages[lang]
        ) + "</ol>"
    buttons = "".join(
        f'<a class="btn {"btn-primary" if n == 0 else "btn-secondary"}" href="{href}">{label}</a>' for n, (href, label) in enumerate(links)
    )
    main = f"""
    <div class="container guide-missing">
      <h1>{t['missing']}</h1>
      <p>{t['missing_lead']}</p>
      <div class="hero-ctas">{buttons}</div>
      {contents}
    </div>"""
    return wrap(ctx, slug, lang, f"{t['missing']} — {app}", t["missing_lead"], main, "404")


def site_files(slug: str, preview: bool = False) -> dict[str, "Path | str | bytes"]:
    """Everything the guide adds to one app site. preview also builds a copy from a pull request."""
    assets = asset_dir(slug)
    live = published(slug)
    if slug == "bareed" and not (live or preview):
        return {}
    files: dict = {f"{assets}guide.css": HERE / "guide.css"}
    missing = "guide/404.html" if slug == "bareed" else "404.html"
    files[missing] = render_missing(slug, "en")
    files["ar/" + missing] = render_missing(slug, "ar")
    if not (live or preview):
        return files
    files[f"{assets}guide.js"] = HERE / "guide.js"
    guide, entry = load(slug), record()[slug]
    for lang, folder in (("en", "guide/"), ("ar", "ar/guide/")):
        files[folder + "index.html"] = render_contents(guide, lang, entry)
        for name, content in guide.search_files(lang).items():
            files[folder + name] = content
        for n, page in enumerate(guide.pages[lang]):
            files[f"{folder}{page.slug}.html"] = render_page(guide, lang, n)
    for path, data in guide.pictures.items():
        files[f"guide/img/{path}"] = data
    return files


if __name__ == "__main__":
    if "--refresh" in sys.argv:
        refresh(dict(arg.split("=", 1) for arg in sys.argv[1:] if "=" in arg))
    import apps
    apps.build(check="--check" in sys.argv)
