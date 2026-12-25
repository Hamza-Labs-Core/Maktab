# -*- coding: utf-8 -*-
"""Generate the Maktab suite website (website/) and five standalone app sites (sites/<app>/)."""
import json
import re
import sys
from pathlib import Path
from PIL import Image

from downloads import DATA, SITE, SYSTEMS
import guides
import seo
from pictures import PICTURES

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[1]
IMG_SRC = HERE / "img"
SITES_DIR = REPO / "sites"
STATE = "state.json"  # Written by publish.py. It is on the live sites, never in the repository.

MEASUREMENTS = json.loads((HERE / "measurements.json").read_text(encoding="utf-8"))
ARTWORK_3D = json.loads((HERE / "artwork3d.json").read_text(encoding="utf-8"))

APPS_META = [
    {
        "key": "Nosos",
        "slug": "nosos",
        "ar": "نصوص",
        "en": "Nosos",
        "ar_role": "المستندات",
        "en_role": "Documents",
        "ar_line": "اكتب تقاريرك بالعربية والإنجليزية في صفحة واحدة",
        "en_line": "Write Arabic and English reports on one page",
        "color": "var(--app-nosos)",
        "text_color": "var(--text-nosos)",
        "btn_color": "var(--btn-nosos)",
        "formats": ["DOCX", "ODT", "Markdown", "HTML"],
        "ar_card_desc": "افتح ملفات DOCX وODT على جهازك، واضبط اتجاه كل فقرة، واحفظ بصيغة DOCX أو صدّر النص.",
        "en_card_desc": "Open local DOCX and ODT files, set direction per paragraph, save DOCX, or export clean text.",
        "shots": ["nosos", "nosos-report", "nosos-styles"],
    },
    {
        "key": "Jadawel",
        "slug": "jadawel",
        "ar": "جداول",
        "en": "Jadawel",
        "ar_role": "الجداول الحسابية",
        "en_role": "Spreadsheets",
        "ar_line": "أوراق عمل من اليمين مع تقويم أم القرى وشريط صيغ",
        "en_line": "Right-to-left sheets with Umm al-Qura dates and formulas",
        "color": "var(--app-jadawel)",
        "text_color": "var(--text-jadawel)",
        "btn_color": "var(--btn-jadawel)",
        "formats": ["XLSX", "CSV", "TSV"],
        "ar_card_desc": "ابدأ بالعمود A من اليمين، واعرض التواريخ بتقويم أم القرى، واحفظ مصنّفات XLSX.",
        "en_card_desc": "Start column A on the right, display Umm al-Qura dates, and save XLSX workbooks.",
        "shots": ["jadawel", "jadawel-hijri"],
    },
    {
        "key": "Shara2e7",
        "slug": "shara2e7",
        "ar": "شرائح",
        "en": "Shara2e7",
        "ar_role": "العروض التقديمية",
        "en_role": "Presentations",
        "ar_line": "عروض عربية من اليمين وملاحظات متحدث في نافذة مستقلة",
        "en_line": "Right-to-left decks with separate speaker notes",
        "color": "var(--app-shara2e7)",
        "text_color": "var(--text-shara2e7)",
        "btn_color": "var(--btn-shara2e7)",
        "formats": ["PPTX", "ODP"],
        "ar_card_desc": "رتّب العناوين والقوائم من اليمين إلى اليسار، وقدّم عرضك بـ F5 بينما تتابع ملاحظاتك وحدك.",
        "en_card_desc": "Align Arabic headings and lists right to left, then present with F5 while keeping notes private.",
        "shots": ["shara2e7", "shara2e7-slide2", "shara2e7-slide3", "shara2e7-slide4"],
    },
    {
        "key": "Rosoom",
        "slug": "rosoom",
        "ar": "رسوم",
        "en": "Rosoom",
        "ar_role": "المخططات",
        "en_role": "Diagrams",
        "ar_line": "ارسم مسارات العمل والموافقات بأسهم وتسميات عربية",
        "en_line": "Draw workflows and approvals with Arabic and English labels",
        "color": "var(--app-rosoom)",
        "text_color": "var(--text-rosoom)",
        "btn_color": "var(--btn-rosoom)",
        "formats": [".drawio", "SVG", "PNG"],
        "ar_card_desc": "ارسم الأشكال والأسهم المنحنية من لوحة المفاتيح، وسمِّ مسارات القرار بالعربية، وصدّر SVG أو PNG.",
        "en_card_desc": "Draw shapes and curved connectors from the keyboard, label branches in Arabic, and export SVG or PNG.",
        "shots": ["rosoom", "rosoom-compact", "rosoom-detail", "rosoom-tables", "rosoom-visio"],
    },
    {
        "key": "Wathaeq",
        "slug": "wathaeq",
        "ar": "وثائق",
        "en": "Wathaeq",
        "ar_role": "ملفات PDF",
        "en_role": "PDF Viewer",
        "ar_line": "اقرأ العقود وابحث فيها بالعربية وضع علامة مائية",
        "en_line": "Read PDFs and watermark a copy",
        "color": "var(--app-wathaeq)",
        "text_color": "var(--text-wathaeq)",
        "btn_color": "var(--btn-wathaeq)",
        "formats": ["PDF"],
        "ar_card_desc": "ابحث في النص العربي ودوّر الصفحات المائلة وأضف علامة مائية إلى نسخة PDF مستقلة تحفظ الأصل.",
        "en_card_desc": "Search Arabic text, rotate sideways pages, and watermark a separate PDF copy while keeping the original.",
        "shots": ["wathaeq", "wathaeq-detail", "wathaeq-text", "wathaeq-compare", "wathaeq-blackout"],
    },
    {
        "key": "Bareed",
        "slug": "bareed",
        "ar": "بريد",
        "en": "Bareed",
        "ar_role": "البريد والتقويم",
        "en_role": "Mail & Calendar",
        "ar_line": "بريدك وتقويمك وقواعدك محفوظة مشفّرة على جهازك",
        "en_line": "Encrypted desktop mail, calendar, and local rules",
        "color": "var(--app-bareed)",
        "text_color": "var(--text-bareed)",
        "btn_color": "var(--btn-bareed)",
        "formats": ["Outlook", "Gmail", "Proton", "IMAP"],
        "ar_card_desc": "تطبيق بريد وتقويم لحسابات Outlook وGmail وProton وIMAP مع قواعد محلية وتقويم هجري.",
        "en_card_desc": "Desktop mail and calendar for Outlook, Gmail, Proton, and IMAP with local rules and Hijri dates.",
        "shots": [],
    },
]

APPS_BY_SLUG = {a["slug"]: a for a in APPS_META}
STANDALONE_SLUGS = ("nosos", "jadawel", "shara2e7", "rosoom", "wathaeq")
# Folders of an app site where every file is generated.
GENERATED = ("guide/", "ar/")


_LATIN_TOKEN = r"(?:\*|\.)?[A-Za-z](?:[A-Za-z0-9+/_:*?-]|\.(?=[A-Za-z0-9+/_:*?-]))*"
_CONT_TOKEN = r"[A-Za-z0-9](?:[A-Za-z0-9+/_:*?-]|\.(?=[A-Za-z0-9+/_:*?-]))*"
_LATIN_RUN_RE = re.compile(rf"(?<![A-Za-z0-9_*?])({_LATIN_TOKEN}(?:(?: | · ){_CONT_TOKEN})*)")


def iso(ar_text: str) -> str:
    parts = re.split(r"(<[^>]+>)", ar_text)
    for i, part in enumerate(parts):
        if not part or part.startswith("<"):
            continue
        parts[i] = _LATIN_RUN_RE.sub(r'<bdi dir="ltr">\1</bdi>', part)
    return "".join(parts)


def make_tr(fixed_lang: str | None):
    def tr(ar: str, en: str, isolate_ar: bool = True) -> str:
        a = iso(ar) if isolate_ar else ar
        if fixed_lang == "ar":
            return f"<span>{a}</span>" if "<" in a else a
        if fixed_lang == "en":
            return f"<span>{en}</span>" if "<" in en else en
        return f'<span class="ar">{a}</span><span class="en">{en}</span>'
    return tr


def mb_str(byte_count: int) -> str:
    return f"{byte_count / 1_000_000:.1f}"


def head_script(fixed_lang: str | None, moved: str | None = None, home: bool = False) -> str:
    """moved is where the other language is, for the old addresses with ?lang=. A home page also
    opens in the language that this visitor chose with the language link. Nobody else is sent on, and nobody who
    comes from one of our pages: those links lead to the page in their own language."""
    theme_init = (
        "var q=p.get('theme');var s=localStorage.getItem('maktab_theme');"
        "var t=(q==='light'||q==='dark')?q:((s==='light'||s==='dark')?s:"
        "((window.matchMedia&&window.matchMedia('(prefers-color-scheme: light)').matches)?'light':'dark'));"
        "document.documentElement.setAttribute('data-theme',t);"
        "if(t==='light')document.documentElement.classList.add('theme-init');"
    )
    if fixed_lang:
        other = "en" if fixed_lang == "ar" else "ar"
        ours = f"/^https:\\/\\/({'|'.join(STANDALONE_SLUGS)})\\.hamzalabs\\.dev\\//.test(d)||d.indexOf(location.origin+'/')===0"
        chosen = f"||(!l&&!({ours})&&localStorage.getItem('maktab_lang')==='{other}')" if home else ""
        # ?lang= stays in the address, so a choice does not send the visitor back. site.js removes it.
        go = (
            f"var l=p.get('lang'),d=document.referrer;if(l==='{other}'{chosen}){{var r=p.toString();"
            f"location.replace('{moved}'+(r?'?'+r:'')+location.hash);}}"
        ) if moved else ""
        return f"<script>(function(){{try{{var p=new URLSearchParams(location.search);{go}{theme_init}}}catch(e){{}}}})();</script>"
    return (
        "<script>(function(){try{var p=new URLSearchParams(location.search);"
        "var l=p.get('lang')||localStorage.getItem('maktab_lang')||'ar';"
        "document.documentElement.lang=l==='en'?'en':'ar';"
        "document.documentElement.dir=l==='en'?'ltr':'rtl';"
        f"{theme_init}"
        "}catch(e){}})();</script>"
    )


class RouteCtx:
    def __init__(
        self,
        active: str,
        prefix: str = "",
        fixed_lang: str | None = None,
        standalone_slug: str | None = None,
        preview: bool = False,
        page: str | None = None,
        self_href: str = "./",
        guide_href: str = "guide/",
        lang_href: str | None = None,
        asset_url: str | None = None,
        root: str | None = None,
        path: str = "",
    ):
        self.active = active
        self.prefix = prefix
        self.fixed_lang = fixed_lang
        self.standalone_slug = standalone_slug
        self.preview = preview
        self.page = page  # None on a home page, otherwise "guide" or "404"
        self.self_href = self_href
        self.guide_href = guide_href
        self.lang_href = lang_href or ("ar/" if fixed_lang == "en" else "../")
        self.asset_url = asset_url
        self.root = prefix if root is None else root  # From this page to the home page in its language
        self.path = path  # The address of the page, after the host and the language
        self.tr = make_tr(fixed_lang)

    @property
    def suite_url(self) -> str:
        return seo.SUITE + ("en/" if self.fixed_lang == "en" else "")

    @property
    def bareed_href(self) -> str:
        return "https://bareed.hamzalabs.dev/" + ("ar/" if self.fixed_lang == "ar" else "")

    @property
    def home_href(self) -> str:
        if self.preview:
            return "index.html"
        if self.standalone_slug:
            return self.suite_url
        return self.root or "./"

    @property
    def web_href(self) -> str:
        if self.preview:
            return "web.html"
        if self.standalone_slug:
            return self.suite_url + "web/"
        return f"{self.root}web/"

    @property
    def downloads_href(self) -> str:
        if self.preview:
            return "downloads.html"
        if self.standalone_slug:
            return self.suite_url + "downloads/"
        return f"{self.root}downloads/"

    @property
    def help_href(self) -> str:
        if self.preview:
            return "help.html"
        if self.standalone_slug:
            return self.suite_url + "help/"
        return f"{self.root}help/"

    def app_href(self, slug: str) -> str:
        if self.preview:
            return f"{slug}.html"
        if self.standalone_slug:
            if slug == self.standalone_slug:
                return self.self_href
            if slug == "bareed":
                return self.suite_url + "bareed/"
            return f"https://{slug}.hamzalabs.dev/{'ar/' if self.fixed_lang == 'ar' else ''}"
        if slug == "bareed":
            return f"{self.root}bareed/"
        return f"https://{slug}.hamzalabs.dev/{'' if self.fixed_lang == 'en' else 'ar/'}"

    def app_link_attrs(self, slug: str) -> str:
        if self.standalone_slug:
            return ""
        return f' data-app-site="{slug}"'

    def guide_attrs(self, slug: str) -> str:
        """The address of an app's guide. site.js sets the language where a page has both."""
        if self.standalone_slug == slug:
            return f'href="{self.guide_href}"'
        return f'href="https://{slug}.hamzalabs.dev/{"" if self.fixed_lang == "en" else "ar/"}guide/" data-guide-site="{slug}"'

    def aria(self, ar: str, en: str) -> str:
        if self.fixed_lang:
            return f'aria-label="{en if self.fixed_lang == "en" else ar}"'
        return f'aria-label="{ar}" data-aria-ar="{ar}" data-aria-en="{en}"'


def suite_ctx(active: str, lang: str, preview: bool = False) -> RouteCtx:
    """A page of maktab.hamzalabs.dev. Arabic is at /, English at /en/."""
    if preview:
        return RouteCtx(active, preview=True)
    if active == "404":
        # Served at any address, so every link starts at the root.
        return RouteCtx(active, prefix="/", root="/en/" if lang == "en" else "/", fixed_lang=lang, page="404",
                        lang_href="/" if lang == "en" else "/en/")
    path = "" if active == "index" else active + "/"
    root = "../" if path else ""
    up = root + "../" if lang == "en" else root
    return RouteCtx(active, prefix=up, root=root, fixed_lang=lang, path=path,
                    lang_href=up + path if lang == "en" else f"{up}en/{path}")


def render_header(ctx: RouteCtx) -> str:
    tr = ctx.tr
    p = ctx.prefix
    is_app = ctx.active in APPS_BY_SLUG
    if is_app:
        a = APPS_BY_SLUG[ctx.active]
        brand_html = f"""
      <div class="brand-cluster">
        <a class="suite-back" href="{ctx.home_href}">
          <img src="{p}img/maktab.svg" alt="" width="20" height="20" />
          {tr("مكتب", "Maktab", False)}
        </a>
        <span class="brand-sep" aria-hidden="true">/</span>
        <a class="brand" href="{ctx.self_href}"{'' if ctx.page else ' aria-current="page"'}>
          <img src="{p}img/{a['slug']}.svg" alt="" width="32" height="32" />
          {tr(a['ar'], a['en'], False)}
        </a>
      </div>"""
    else:
        brand_html = f"""
      <a class="brand" href="{ctx.home_href}"{' aria-current="page"' if ctx.active == 'index' else ''}>
        <img src="{p}img/maktab.svg" alt="" width="34" height="34" />
        {tr("مكتب", "Maktab", False)}
        <span class="brand-sub">{tr("مختبرات حمزة", "Hamza Labs", False)}</span>
      </a>"""

    dropdown_items = []
    mobile_apps = []
    for a in APPS_META:
        cur = ' aria-current="page"' if ctx.active == a["slug"] and not ctx.page else ""
        href = ctx.app_href(a["slug"])
        attrs = ctx.app_link_attrs(a["slug"])
        dropdown_items.append(
            f"""<a class="dropdown-app" href="{href}"{attrs}{cur}>
              <img src="{p}img/{a['slug']}.svg" alt="" width="30" height="30" />
              <span>
                <strong>{tr(a['ar'], a['en'], False)}</strong>
                <span class="drop-line">{tr(a['ar_line'], a['en_line'])}</span>
              </span>
            </a>"""
        )
        mobile_apps.append(
            f"""<a class="dropdown-app" href="{href}"{attrs}{cur}>
              <img src="{p}img/{a['slug']}.svg" alt="" width="28" height="28" />
              <span>
                <strong>{tr(a['ar'], a['en'], False)}</strong>
                <span class="drop-line">{tr(a['ar_role'], a['en_role'], False)}</span>
              </span>
            </a>"""
        )

    if ctx.fixed_lang == "en":
        lang_control = '<a class="chip-btn" id="lang-toggle" href="' + ctx.lang_href + '" hreflang="ar" lang="ar" aria-label="التبديل إلى اللغة العربية">العربية</a>'
    elif ctx.fixed_lang == "ar":
        lang_control = '<a class="chip-btn" id="lang-toggle" href="' + ctx.lang_href + '" hreflang="en" lang="en" aria-label="Switch language to English">English</a>'
    else:
        lang_control = '<button type="button" class="chip-btn" id="lang-toggle" aria-label="Switch language to English"><span id="lang-toggle-text">English</span></button>'

    has_guide = is_app and guides.published(ctx.active)
    current = APPS_BY_SLUG.get(ctx.active)
    guide_cur = ' aria-current="page"' if ctx.page == "guide" else ""
    guide_nav = f"""
        <a class="nav-link" {ctx.guide_attrs(ctx.active)}{guide_cur}>{tr("الدليل", "Guide", False)}</a>""" if has_guide else ""
    guide_mobile = f"""
            <a {ctx.guide_attrs(ctx.active)}{guide_cur}><span>{tr("دليل " + current["ar"], current["en"] + " guide", False)}</span></a>""" if has_guide else ""

    nav_aria = ctx.aria("التنقل الرئيسي", "Primary navigation")
    menu_aria = ctx.aria("فتح القائمة", "Open menu")
    theme_aria = 'aria-label="Switch to light theme"' if ctx.fixed_lang == "en" else 'aria-label="التبديل إلى المظهر الفاتح"'

    return f"""
  <a class="skip-link" href="#main">{tr("تخطّي إلى المحتوى", "Skip to content", False)}</a>
  <header class="site-header">
    <div class="container header-inner">
      {brand_html}

      <nav class="main-nav" {nav_aria}>
        <div class="apps-menu-wrap">
          <button type="button" class="nav-trigger" id="apps-menu-btn" aria-expanded="false" aria-controls="apps-dropdown">
            <span>{tr("التطبيقات", "Apps", False)}</span>
            <svg class="nav-chevron" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" aria-hidden="true"><polyline points="6 9 12 15 18 9"></polyline></svg>
          </button>
          <div class="apps-dropdown" id="apps-dropdown" hidden>
            {''.join(dropdown_items)}
          </div>
        </div>{guide_nav}
        <a class="nav-link" href="{ctx.web_href}"{' aria-current="page"' if ctx.active == 'web' else ''}>
          <span>{tr("مكتب على الويب", "Maktab on the web", False)}</span>
          <span class="nav-dev-tag">{tr("نسخة تجريبية", "Preview", False)}</span>
        </a>
        <a class="nav-link" href="{ctx.downloads_href}"{' aria-current="page"' if ctx.active == 'downloads' else ''}>{tr("التنزيل", "Downloads", False)}</a>
        <a class="nav-link" href="{ctx.help_href}"{' aria-current="page"' if ctx.active == 'help' else ''}>{tr("المساعدة", "Help", False)}</a>
      </nav>

      <div class="header-actions">
        {lang_control}
        <button type="button" class="chip-btn" id="theme-toggle" aria-pressed="false" {theme_aria}>
          <svg id="theme-icon" width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true">
            <circle cx="12" cy="12" r="4"></circle>
            <path d="M12 2v2M12 20v2M4.93 4.93l1.41 1.41M17.66 17.66l1.41 1.41M2 12h2M20 12h2M6.34 17.66l-1.41 1.41M19.07 4.93l-1.41 1.41"></path>
          </svg>
          <span id="theme-toggle-text">{tr("فاتح", "Light", False)}</span>
        </button>
        <button type="button" class="chip-btn mobile-menu-btn" id="mobile-menu-btn" aria-expanded="false" aria-controls="mobile-drawer" {menu_aria}>
          <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true"><line x1="3" y1="6" x2="21" y2="6"></line><line x1="3" y1="12" x2="21" y2="12"></line><line x1="3" y1="18" x2="21" y2="18"></line></svg>
          <span>{tr("القائمة", "Menu", False)}</span>
        </button>
      </div>
    </div>

    <div class="mobile-drawer" id="mobile-drawer" hidden>
      <div class="container">
        <div class="mobile-drawer-group">
          <div class="mobile-drawer-title">{tr("التطبيقات الستة", "Six apps", False)}</div>
          <div class="mobile-apps-grid">
            {''.join(mobile_apps)}
          </div>
        </div>
        <div class="mobile-drawer-group">
          <div class="mobile-drawer-title">{tr("المزيد", "More", False)}</div>
          <div class="mobile-links">{guide_mobile}
            <a href="{ctx.home_href}"><span>{tr("الرئيسية", "Home", False)}</span></a>
            <a href="{ctx.web_href}">
              <span>{tr("مكتب على الويب", "Maktab on the web", False)}</span>
              <span class="nav-dev-tag">{tr("نسخة تجريبية", "Preview", False)}</span>
            </a>
            <a href="{ctx.downloads_href}"><span>{tr("التنزيل", "Downloads", False)}</span></a>
            <a href="{ctx.help_href}"><span>{tr("المساعدة", "Help", False)}</span></a>
          </div>
        </div>
      </div>
    </div>
  </header>"""


def render_footer(ctx: RouteCtx) -> str:
    tr = ctx.tr
    p = ctx.prefix
    app_links = "\n".join(
        f'            <li><a href="{ctx.app_href(a["slug"])}"{ctx.app_link_attrs(a["slug"])}>{tr(a["ar"] + " — " + a["ar_role"], a["en"] + " — " + a["en_role"])}</a></li>'
        for a in APPS_META
    )
    bareed_ext = ctx.bareed_href
    bareed_attr = "" if ctx.fixed_lang else " data-bareed-site"
    guide_li = ""
    if ctx.active in APPS_BY_SLUG and guides.published(ctx.active):
        a = APPS_BY_SLUG[ctx.active]
        guide_li = f"""
            <li><a {ctx.guide_attrs(ctx.active)}>{tr("دليل " + a["ar"], a["en"] + " guide", False)}</a></li>"""
    host_label = f"{ctx.standalone_slug}.hamzalabs.dev" if ctx.standalone_slug else "maktab.hamzalabs.dev"
    return f"""
  <footer class="site-footer">
    <div class="container">
      <div class="footer-grid">
        <div class="footer-brand">
          <a class="brand" href="{ctx.home_href}">
            <img src="{p}img/maktab.svg" alt="" width="32" height="32" />
            {tr("مكتب", "Maktab", False)}
          </a>
          <p>{tr("ستة تطبيقات مكتبية من مختبرات حمزة بالعربية والإنجليزية، تعمل على جهازك لملفاتك وبريدك.", "Six desktop office apps by Hamza Labs in Arabic and English, running locally for your documents and mail.", False)}</p>
        </div>

        <div class="footer-col">
          <h2>{tr("التطبيقات", "Apps", False)}</h2>
          <ul>
{app_links}
          </ul>
        </div>

        <div class="footer-col">
          <h2>{tr("الويب والتنزيل", "Web & Downloads", False)}</h2>
          <ul>
            <li><a href="{ctx.web_href}">{tr("مكتب على الويب — نسخة تجريبية", "Maktab on the web — Preview", False)}</a></li>
            <li><a href="{ctx.downloads_href}">{tr("التنزيل لكل الأنظمة", "Downloads for all systems", False)}</a></li>
            <li><a href="{bareed_ext}"{bareed_attr} rel="noopener noreferrer">{tr("موقع تطبيق «بريد»", "Bareed website")}</a></li>
          </ul>
        </div>

        <div class="footer-col">
          <h2>{tr("المساعدة والمصدر", "Help & Source", False)}</h2>
          <ul>{guide_li}
            <li><a href="{ctx.help_href}">{tr("الأسئلة والاختصارات", "Questions & shortcuts", False)}</a></li>
            <li><a href="https://github.com/Hamza-Labs-Core" rel="noopener noreferrer">{tr("الشفرة المصدرية على GitHub", "Source code on GitHub")}</a></li>
            <li><span>{tr("رخصة MPL-2.0 مفتوحة المصدر", "MPL-2.0 open-source license")}</span></li>
          </ul>
        </div>
      </div>

      <div class="footer-bottom">
        <span>{tr("مختبرات حمزة — حزمة «مكتب». لا ملفات تتبّع ولا إعلانات.", "Hamza Labs — Maktab suite. No tracking, no ads.", False)}</span>
        <span class="mono">{host_label}</span>
      </div>
    </div>
  </footer>"""


def wrap_html(
    ctx: RouteCtx,
    body_cls: str,
    title_ar: str,
    title_en: str,
    desc_ar: str,
    desc_en: str,
    icon: str,
    main_html: str,
    og_image: str | None = None,
    preload_html: str = "",
    late_head: str = "",
    scripts: str = "",
    graph: list[dict] | None = None,
) -> str:
    lang = ctx.fixed_lang or "ar"
    direction = "ltr" if lang == "en" else "rtl"
    title = title_en if lang == "en" else title_ar
    desc = desc_en if lang == "en" else desc_ar
    p = ctx.prefix
    body_attrs = [f'class="{body_cls}"']
    if ctx.fixed_lang:
        body_attrs.append(f'data-fixed-lang="{ctx.fixed_lang}"')
    else:
        body_attrs.append(f'data-title-ar="{title_ar}"')
        body_attrs.append(f'data-title-en="{title_en}"')
    if ctx.preview:
        body_attrs.append('data-preview-mode="1"')
    if p:
        body_attrs.append(f'data-asset-prefix="{p}"')
    if ctx.root:
        body_attrs.append(f'data-link-root="{ctx.root}"')

    host = f"https://{ctx.standalone_slug}.hamzalabs.dev" if ctx.standalone_slug else "https://maktab.hamzalabs.dev"
    og_file = og_image or (f"og-{ctx.standalone_slug or 'maktab'}-{lang}.png")
    og_url = f"{ctx.asset_url or host + '/'}img/{og_file}"
    app = APPS_BY_SLUG.get(ctx.standalone_slug or ctx.active)
    if app:
        image_alt = f"أيقونة {app['ar']}: {app['ar_line']}" if lang == "ar" else f"The {app['en']} icon: {app['en_line']}"
    else:
        image_alt = "أيقونات تطبيقات مكتب الستة" if lang == "ar" else "The icons of the six Maktab apps"
    moved = ctx.lang_href if ctx.fixed_lang and not (ctx.standalone_slug or ctx.page) else None
    late_line = f"\n  {late_head}" if late_head else ""
    preload_line = f"\n  {preload_html}" if preload_html else ""

    return f"""<!DOCTYPE html>
<html lang="{lang}" dir="{direction}" data-theme="dark">
<head>
  <meta charset="UTF-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1.0" />
  <title>{title}</title>
  <meta name="description" content="{desc}" />
  {seo.head(ctx, title, desc, og_url, image_alt)}
  <link rel="icon" type="image/svg+xml" href="{p}img/{icon}.svg" />{preload_line}
  {head_script(ctx.fixed_lang, moved, ctx.active == "index")}
  <link rel="stylesheet" href="{p}site.css" />{late_line}{seo.script(graph or [])}
</head>
<body {' '.join(body_attrs)}>
{render_header(ctx)}
  <main id="main">
{main_html}
  </main>
{render_footer(ctx)}
  <script src="{p}site.js"></script>{scripts}
</body>
</html>
"""


def seconds_bi(ms: int) -> tuple[str, str]:
    val = f"{ms / 1000:.3f}".rstrip("0").rstrip(".")
    return f'<bdi dir="ltr">{val}</bdi> ثانية', f'<bdi dir="ltr">{val} s</bdi>'


def render_measurements(ctx: RouteCtx, app_key: str) -> str:
    if app_key not in MEASUREMENTS["apps"]:
        return ""
    tr = ctx.tr
    ar_app = {a["key"]: a["ar"] for a in APPS_META}
    cases = MEASUREMENTS["apps"][app_key]
    maximum = max(ms for c in cases for ms in c["ms"].values())
    sample = MEASUREMENTS["sample_ms"]
    runs = MEASUREMENTS["launches"]
    dpi = MEASUREMENTS["dpi"]

    blocks = []
    for c in cases:
        count = f'{c["count"]:,}'
        fmt = c["format"]
        ar_t, en_t = seconds_bi(c["ms"][app_key])
        unit_en, unit_ar = c["unit"]
        qty_en = f'{count}-{unit_en.removesuffix("s")}'
        size_ar = f'(<bdi dir="ltr">{count}</bdi> {unit_ar})'
        if "export" in c:
            target = c["export"]
            title_ar = f'صدّر تطبيق «{ar_app[app_key]}» ملف <bdi dir="ltr">{fmt}</bdi> التجريبي كاملًا {size_ar} إلى <bdi dir="ltr">{target}</bdi> في {ar_t}'
            title_en = f'{app_key} exported our {qty_en} {fmt} to {target} in {en_t}'
            method_ar = f'الزمن الوسيط لتصدير الملف التجريبي كاملًا (<bdi dir="ltr">{count}</bdi> صفحة) في مهمة مستقلة على لينكس.'
            method_en = f'Separate Linux job measuring the median time to export all {count} pages of a synthetic PDF.'
        else:
            sample_ar = f'ملف <bdi dir="ltr">{fmt}</bdi> التجريبي {size_ar}'
            if c.get("first_sample") == app_key:
                title_ar = f'ظهر أول محتوى من {sample_ar} عند أول قياس ({ar_t})'
                title_en = f'{app_key} showed the first content of our {qty_en} {fmt} diagram at the first check ({en_t})'
            else:
                title_ar = f'ظهر أول محتوى من {sample_ar} بعد {ar_t}'
                title_en = f'{app_key} showed the first content of our {qty_en} {fmt} in {en_t}'
            method_ar = f'بعد تشغيل تمهيدي، شغّلنا كل برنامج {runs} مرات على لينكس بملف تجريبي. نعرض الزمن الوسيط حتى ظهور أول محتوى، لا حتى جاهزية الملف للتحرير.'
            method_en = f'Median of {runs} warm launches with a synthetic file on Linux. We timed when each program showed the first content, not when editing was ready.'
            if "LibreOffice" in c["ms"]:
                method_ar += ' استخدمنا وضع العرض في <bdi dir="ltr">LibreOffice</bdi>.'
                method_en += ' LibreOffice ran in view mode.'

        rows = []
        for prog, ms in c["ms"].items():
            p_ar = ar_app.get(prog, f'<bdi dir="ltr">{prog}</bdi>')
            p_en = prog
            v_ar, v_en = seconds_bi(ms)
            if prog == c.get("first_sample"):
                v_ar = f'عند أول قياس، {v_ar}'
                v_en = f'At the first check, {v_en}'
            own = ' class="own"' if prog == app_key else ""
            pct = f"{100 * ms / maximum:.4f}%"
            rows.append(
                f"""<li{own}>
                  <span class="program">{tr(p_ar, p_en, False)}</span>
                  <span class="track" aria-hidden="true"><span style="width:{pct}"></span></span>
                  <span class="elapsed">{tr(v_ar, v_en, False)}</span>
                </li>"""
            )
        blocks.append(
            f"""<div class="timing-card">
              <h3>{tr(title_ar, title_en, False)}</h3>
              <ul class="timing-bars">{''.join(rows)}</ul>
              <p class="timing-method">{tr(method_ar, method_en, False)}</p>
            </div>"""
        )

    if app_key == "Wathaeq":
        caveat_ar = f'في اختبار سابق لملف <bdi dir="ltr">PDF</bdi> من صفحة واحدة، كان الفارق بين «وثائق» و<bdi dir="ltr">qpdfview</bdi> أقل من فترة قياس واحدة ({sample} مللي ثانية).'
        caveat_en = f'In an earlier run on a one-page PDF, Wathaeq and qpdfview differed by less than one {sample} ms sampling interval.'
        blocks.insert(1, f'<p class="timing-context">{tr(caveat_ar, caveat_en, False)}</p>')

    details_ar = (
        f'أجرينا الاختبار على جهاز يستضيفه <bdi dir="ltr">GitHub</bdi> بنظام <bdi dir="ltr">Ubuntu 24.04</bdi>. '
        f'فحصنا مساحة المستند الرئيسية كل {sample} مللي ثانية وقرّبنا زمن ظهور المحتوى إلى أقرب فترة قياس. '
        f'إذا ظهر المحتوى عند أول قياس فلا نعرف وقته بدقة أكبر. اختلف حجم النافذة والتكبير الافتراضي، لذا قارن البرامج التي عرضت الملف نفسه فقط.'
    )
    details_en = (
        f'On a GitHub-hosted Ubuntu 24.04 runner, we sampled the main document area every {sample} ms. '
        f'Times to first content are rounded to the nearest sample. A result at the first sample gives no finer timing. '
        f'Window sizes and default zoom varied. Compare only programs showing the same file.'
    )
    if app_key == "Wathaeq":
        details_ar += f' وشمل قياس تصدير صور <bdi dir="ltr">PNG</bdi> بدقة {dpi} نقطة في البوصة بدء الأمر وترميز الصور وكتابتها وانتهاء الأمر.'
        details_en += f' The separate {dpi} dpi PNG job included command startup, encoding, writing and exit.'

    return f"""
    <section class="section section-base" id="measurements">
      <div class="container">
        <div class="section-head">
          <span class="section-kicker">{tr("نتائج القياس على لينكس", "Linux timings", False)}</span>
          <h2>{tr("زمن ظهور أول محتوى من الملفات الكبيرة على لينكس", "Time to first visible content in large files on Linux", False)}</h2>
        </div>
        <div class="timing-stack">
          {''.join(blocks)}
          <details class="timing-details">
            <summary>{tr("كيف قِسنا الوقت؟", "How we measured", False)}</summary>
            <p>{tr(details_ar, details_en, False)}</p>
            <a href="{MEASUREMENTS['source']}" rel="noopener noreferrer">{tr("تقرير القياسات على GitHub", "Read the report on GitHub")}</a>
          </details>
        </div>
      </div>
    </section>"""


def render_app_downloads(ctx: RouteCtx, app_key: str, dl: dict) -> str:
    tr = ctx.tr
    info = dl["apps"][app_key]
    a = APPS_BY_SLUG[app_key.lower()]
    tag = info["tag"]
    cards = []
    for os_key, plat_name, arch_label in [
        ("windows", "Windows", "x64 · .exe"),
        ("macos", "macOS", "arm64 · .tar.gz"),
        ("linux", "Linux", "x64 · .tar.gz"),
    ]:
        f = info["files"][os_key]
        fname = f["url"].rsplit("/", 1)[-1]
        mb = mb_str(f["bytes"])
        cards.append(
            f"""<article class="plat-card" id="card-{os_key}">
              <div class="plat-top">
                <span class="plat-name"><bdi dir="ltr">{plat_name}</bdi></span>
                <span class="plat-arch"><bdi dir="ltr">{arch_label}</bdi></span>
              </div>
              <div class="plat-file mono"><bdi dir="ltr">{fname}</bdi></div>
              <a class="btn btn-primary btn-dl" href="{f['url']}">{tr(f'<span class="btn-label">تنزيل لنظام {plat_name}</span> <span class="btn-size">({mb}\u00a0ميجابايت)</span>', f'<span class="btn-label">Download for {plat_name}</span> <span class="btn-size">({mb}\u00a0MB)</span>')}</a>
            </article>"""
        )

    repo = f"https://github.com/Hamza-Labs-Core/{app_key}"
    license_html = (
        ""
        if app_key == "Bareed"
        else f' · <a href="{repo}/blob/{tag}/LICENSE" rel="noopener noreferrer">{tr("رخصة MPL-2.0", "MPL-2.0 License")}</a>'
    )
    bareed_ext = ctx.bareed_href
    bareed_attr = "" if ctx.fixed_lang else " data-bareed-site"
    bareed_extra = (
        f' · <a href="{bareed_ext}"{bareed_attr} rel="noopener noreferrer">{tr("موقع بريد الكامل", "Full Bareed website")}</a>'
        if app_key == "Bareed"
        else ""
    )

    return f"""
    <section class="section section-band" id="download">
      <div class="container">
        <div class="section-head">
          <span class="section-kicker">{tr("تنزيل " + a['ar'], "Download " + a['en'], False)}</span>
          <h2>{tr(f"نزّل {a['ar']} على جهازك ({tag})", f"Download {a['en']} for your device ({tag})")}</h2>
          <p>{tr("اختر نظام تشغيل جهازك لتنزيل المثبّت مباشرة.", "Choose your operating system to download the app directly.", False)}</p>
        </div>

        <div class="dl-3">
          {''.join(cards)}
        </div>

        <div class="dl-verify-bar">
          <span>{tr(f"تحتاج التحقق من الملف أو قراءة ما تغيّر في {tag}؟", f"Need checksums or release notes for {tag}?")}</span>
          <span>
            <a href="{ctx.downloads_href}#verify">{tr("صفحة التنزيل والتحقق", "Downloads & verification", False)}</a>
            ·
            <a href="{repo}/releases/tag/{tag}" rel="noopener noreferrer">{tr("ملاحظات الإصدار", "Release notes", False)}</a>
            {license_html}{bareed_extra}
          </span>
        </div>
      </div>
    </section>"""


def render_siblings(ctx: RouteCtx, current_slug: str, dl: dict) -> str:
    tr = ctx.tr
    p = ctx.prefix
    cards = []
    for a in APPS_META:
        if a["slug"] == current_slug:
            continue
        tag = dl["apps"][a["key"]]["tag"]
        cards.append(
            f"""<a class="sibling-card" href="{ctx.app_href(a['slug'])}"{ctx.app_link_attrs(a['slug'])} style="--sib-color: {a['color']};">
              <div class="sibling-head">
                <img src="{p}img/{a['slug']}.svg" alt="" width="30" height="30" />
                <div>
                  <strong>{tr(a['ar'], a['en'], False)}</strong>
                  <span class="ltr">{a['en']} · {tag}</span>
                </div>
              </div>
              <p>{tr(a['ar_line'], a['en_line'])}</p>
            </a>"""
        )
    return f"""
    <section class="section section-base" id="family">
      <div class="container">
        <div class="section-head">
          <span class="section-kicker">{tr("في الحزمة نفسها", "In the same suite", False)}</span>
          <h2>{tr("بقية تطبيقات «مكتب»", "Other Maktab apps", False)}</h2>
        </div>
        <div class="family-grid">
          {''.join(cards)}
        </div>
      </div>
    </section>"""


def build_shot_meta() -> dict[str, dict]:
    meta: dict[str, dict] = {}
    for shot, spec in PICTURES.items():
        p1 = IMG_SRC / f"{shot}-ar-dark.webp"
        if p1.is_file():
            with Image.open(p1) as im1:
                w1, h1 = im1.size
        else:
            w1, h1 = spec["w"], spec["h"]
        p2 = IMG_SRC / f"{shot}-ar-dark@2x.webp"
        w2 = None
        if p2.is_file():
            with Image.open(p2) as im2:
                w2 = im2.size[0]
        entry: dict = {"w1": w1, "h1": h1, "w2": w2, "alwaysAr": bool(spec["always_ar"])}
        if spec.get("max_display_w"):
            entry["maxDisplayW"] = spec["max_display_w"]
        meta[shot] = entry
    return meta


def shot_sizes_attr(shot: str, slot: str) -> str:
    cap = PICTURES.get(shot, {}).get("max_display_w")
    if slot == "card":
        return "(max-width: 640px) calc(100vw - 32px), (max-width: 1024px) calc(50vw - 36px), 390px"
    if slot == "job":
        job_cap = cap or 1080
        return f"(max-width: {job_cap + 72}px) calc(100vw - 32px), {job_cap}px"
    hero_cap = min(700, cap) if cap else 700
    return f"(max-width: 960px) calc(100vw - 32px), {hero_cap}px"


def frame_closeup_attrs(shot: str, base_cls: str = "shot-frame", extra_style: str = "") -> str:
    spec = PICTURES.get(shot, {})
    cap = spec.get("max_display_w")
    cls = f"{base_cls} shot-closeup" if spec.get("closeup") else base_cls
    styles = []
    if extra_style:
        styles.append(extra_style.rstrip(";"))
    if cap:
        styles.append(f"--shot-max-w: {cap}px")
    style_attr = f' style="{"; ".join(styles)};"' if styles else ""
    return f'class="{cls}"{style_attr}'


def icon3d_tag(ctx: RouteCtx, slug: str, cls: str, sizes_attr: str, alt: str = "", lazy: bool = False) -> str:
    info = ARTWORK_3D[slug]
    p = ctx.prefix
    srcset = ", ".join(f"{p}img/{s['file']} {s['w']}w" for s in info["sizes"])
    default_s = info["sizes"][1]  # 320w default
    load = ' loading="lazy"' if lazy else ""
    return f'<img class="{cls}" src="{p}img/{default_s["file"]}" srcset="{srcset}" sizes="{sizes_attr}" width="{default_s["w"]}" height="{default_s["h"]}"{load} alt="{alt}" />'


def img_tag(
    ctx: RouteCtx,
    shot: str,
    alt_ar: str,
    alt_en: str,
    w: int | None = None,
    h: int | None = None,
    lazy: bool = True,
    slot: str = "split",
    force_ar: bool = False,
) -> str:
    meta = build_shot_meta().get(shot, {"w1": w or 1280, "h1": h or 800, "w2": None, "alwaysAr": False})
    w1, h1, w2 = meta["w1"], meta["h1"], meta["w2"]
    locked_ar = force_ar or bool(meta["alwaysAr"])
    page_lang = ctx.fixed_lang or "ar"
    shot_lang = "ar" if locked_ar else page_lang
    alt = alt_en if page_lang == "en" else alt_ar
    load = ' loading="lazy"' if lazy else ' fetchpriority="high"'
    data_alts = "" if ctx.fixed_lang else f' data-alt-ar="{alt_ar}" data-alt-en="{alt_en}"'
    lang_attr = ' data-shot-lang="ar"' if locked_ar else ""
    cap = meta.get("maxDisplayW")
    cap_attr = f' data-max-display-w="{cap}"' if cap else ""
    src1 = f"{ctx.prefix}img/{shot}-{shot_lang}-dark.webp"
    srcset = f"{src1} {w1}w, {ctx.prefix}img/{shot}-{shot_lang}-dark@2x.webp {w2}w" if w2 else f"{src1} {w1}w"
    sizes = shot_sizes_attr(shot, slot)
    return f'<img data-shot="{shot}"{lang_attr}{cap_attr}{data_alts} src="{src1}" srcset="{srcset}" sizes="{sizes}" width="{w1}" height="{h1}"{load} alt="{alt}" />'


APP_PAGES = [
    {
        "key": "Nosos",
        "slug": "nosos",
        "title_ar": "نصوص — محرر مستندات عربي لملفات DOCX وODT",
        "title_en": "Nosos — Arabic and English word processor for DOCX, ODT",
        "desc_ar": "محرر مستندات مجاني ومفتوح المصدر للعربية والإنجليزية. افتح ملفات DOCX وODT دون اتصال واضبط اتجاه كل فقرة. لأنظمة Windows وmacOS وLinux.",
        "desc_en": "Free, open-source word processor for Arabic and English. Open DOCX and ODT files offline and set each paragraph’s direction. Windows, macOS, and Linux.",
        "h1_ar": "نصوص — اكتب بلغتين في صفحة واحدة.",
        "h1_en": "Nosos — Write in two languages on one page.",
        "lead_ar": "افتح ملفات DOCX وODT على جهازك دون حساب ودون اتصال، واضبط اتجاه كل فقرة على حدة، واحفظ بصيغة DOCX أو صدّر النص.",
        "lead_en": "Open local DOCX and ODT files offline with no account, set direction paragraph by paragraph, save as DOCX, or export clean text.",
        "facts": [
            ("يعمل على جهازك دون اتصال", "Works offline on your device"),
            ("اتجاه مستقل لكل فقرة", "Independent paragraph direction"),
            ("مجاني ومفتوح المصدر (MPL-2.0)", "Free and open source (MPL-2.0)"),
            ("Windows · macOS · Linux", "Windows · macOS · Linux"),
        ],
        "hero_alt_ar": "نافذة نصوص وفيها تقرير مبيعات دار الخزف بجانب مخطط المستند وجدول المبيعات حسب الفرع",
        "hero_alt_en": "Nosos showing a workshop sales report beside its outline, with a list and a table of bookings",
        "hero_cap_ar": "تقرير مبيعات الربع الثالث",
        "hero_cap_en": "Workshop sales report",
        "splits": [
            {
                "k_ar": "صفحة منسّقة باللغتين",
                "k_en": "Clean bilingual pages",
                "h_ar": "جدول واحد وملخّصان باللغتين",
                "h_en": "One table, two summaries",
                "p_ar": "اكتب ملخّص المبيعات بالعربية من اليمين وبالإنجليزية من اليسار، وضع جدول الأشهر بينهما.",
                "p_en": "Write the English summary from the left and the Arabic summary from the right, with the monthly figures between them.",
                "bullets": [
                    ("اتجاه مستقل لكل فقرة بين اليمين واليسار دون إفساد بقية الصفحة.", "Switch RTL and LTR paragraph by paragraph without shifting other blocks."),
                    ("مخطط مستند مرقّم ومصغّرات صفحات للتنقّل بين أقسام التقرير.", "Numbered document outline and page thumbnails to jump across report sections."),
                    ("ورقة داكنة مريحة للقراءة ليلًا مع زر للتبديل إلى صفحة بيضاء عند الحاجة.", "Dark page view in dark mode, plus a one-click white page toggle."),
                ],
                "shot": "nosos-report",
                "alt_ar": "مبيعات مشغل الخزف في الربع الثاني مع ملخّصين بالعربية والإنجليزية",
                "alt_en": "Quarterly pottery sales in Arabic and English with a table showing 480 pieces sold",
                "cap_ar": "مبيعات الربع الثاني",
                "cap_en": "Second-quarter sales",
                "cap_tag": "Nosos · DOCX",
            },
            {
                "k_ar": "أنماط المستند",
                "k_en": "Document styles",
                "h_ar": "اختر نمط الفقرة من قائمة واحدة",
                "h_en": "Choose a paragraph style from one list",
                "p_ar": "ترى كل نمط بشكله قبل أن تختاره. وتجمع القائمة أنماط مستندك وأنماط Word المعتادة، مثل العناوين والاقتباس.",
                "p_en": "See each style in its own look before you choose it. The list has the styles of your document and the usual ones of Word, such as headings and Quote.",
                "bullets": [
                    ("اكتب جزءًا من اسم النمط لتجده.", "Type part of a name to find a style."),
                    ("يحتفظ الملف باسم النمط، فإذا غيّره أحد في Word تغيّرت فقراتك معه.", "The file keeps the name of the style. When someone changes it in Word, your paragraphs change too."),
                    ("يزيل «مسح التنسيق» ما أضفته إلى النمط.", "Clear formatting takes away what you set beside the style."),
                ],
                "shot": "nosos-styles",
                "arabic_claim": False,
                "alt_ar": "قائمة الأنماط في «نصوص» مفتوحة فوق تقرير مبيعات، وفيها «عادي» والعناوين من 1 إلى 6",
                "alt_en": "The style list of Nosos open over a workshop report, with Normal and Heading 1 to Heading 6",
                "cap_ar": "قائمة الأنماط فوق تقرير مبيعات",
                "cap_en": "The style list over a workshop report",
                "cap_tag": "Nosos · DOCX",
            },
        ],
        "more_h_ar": "الكتابة والخطوط والجداول",
        "more_h_en": "Typing, fonts, and tables",
        "cards": [
            {"h_ar": "اطبع المستند أو احفظه بصيغة PDF", "h_en": "Print, or save as PDF", "p_ar": "اضغط Ctrl+P لترى الصفحات قبل طباعتها، واختر الورق والهوامش والتحجيم وغيرها. ويمكنك البحث في نص ملف PDF ونسخه، بالعربية أيضًا، وتعمل فيه الروابط والعناوين. وتُطبع الصفحة الداكنة بألوان المستند الحقيقية.", "p_en": "Press Ctrl+P to see the pages before they are printed, and choose paper, margins, scale, and more. In a PDF you can search and copy the text, in Arabic too, and links and headings work. A dark page prints in the real colors of the document."},
            {"h_ar": "المؤشر يتبع اتجاه السهم", "h_en": "Arrow keys go where they point", "p_ar": "في النص العربي والإنجليزي والمختلط يتحرك المؤشر إلى جهة السهم الذي تضغطه، ومع Ctrl يتحرك كلمة كلمة. ويحذف Ctrl مع Backspace أو Delete كلمة كاملة.", "p_en": "In Arabic, English, and mixed text the caret moves to the side of the arrow you press, and word by word with Ctrl. Ctrl with Backspace or Delete deletes a word."},
            {"h_ar": "كل خطوط جهازك في قائمة واحدة", "h_en": "Every font on your computer", "p_ar": "ترى اسم كل خط مكتوبًا به، وتبحث عنه بالاسم. وتستطيع تغيير خط النص العربي وحده أو اللاتيني وحده، وحجمه.", "p_en": "The font box shows each name in its own font and lets you search. You can set the font and size of only the Arabic or only the Latin text."},
            {"h_ar": "أدرج جدولًا بالحجم الذي تريده", "h_en": "Insert a table of any size", "p_ar": "اختر عدد الصفوف والأعمدة، ثم اكتب في أي خلية فقرات أو قوائم. وأضف الصفوف والأعمدة أو احذفها، أو اسحبها إلى مكان آخر. وحدّد عدة خلايا لتنسّقها معًا.", "p_en": "Choose the number of rows and columns, then type paragraphs or lists in any cell. Add or delete rows and columns, or drag them to another place. Select several cells to format them together."},
            {"h_ar": "ارفع النص عن السطر أو اخفضه", "h_en": "Raise or lower text", "p_ar": "حرّك النص فوق السطر أو تحته بالنقاط مع بقاء حجمه كما هو، ويظهر في Word في الموضع نفسه. يعمل ذلك في نص الصفحة وفي خلايا الجداول.", "p_en": "Move text above or below the line by points without making it smaller. Word shows it in the same place. This works in the text of the page and in table cells."},
            {"h_ar": "أدرج الرموز من قائمة", "h_en": "Insert symbols from a list", "p_ar": "ابحث عن الرمز باسمه العربي أو الإنجليزي وأدرجه في النص، وتبقى آخر الرموز التي أدرجتها في متناولك.", "p_en": "Find a symbol by its Arabic or English name and insert it. The ones you used last stay at hand."},
        ],
        "fmt_h_ar": "ما يفتحه «نصوص» وما يحفظه",
        "fmt_h_en": "What Nosos opens and saves",
        "supported": [
            ("الفتح", "Open", "ملفات DOCX وODT على جهازك دون اتصال.", "Local DOCX and ODT files offline."),
            ("الحفظ", "Save", "يحفظ المستند بصيغة DOCX.", "Saves documents as DOCX."),
            ("ملف PDF", "PDF", "يحفظ صفحات المستند بصيغة PDF.", "Saves the pages of the document as a PDF."),
            ("تصدير النص", "Text export", "يصدّر النص بصيغة Markdown أو HTML أو نص عادي.", "Exports text as Markdown, HTML, or plain text."),
            ("التحديث", "Updates", "محدّث مدمج يتصل بالإنترنت عند جلب تحديث فقط.", "Built-in updater connects only when fetching an update."),
        ],
        "limits": [
            ("الإعدادات والدليل", "Settings and help", "يبدأ «نصوص» بلغة جهازك ومظهره، وتغيّرهما من الإعدادات دون أن يتغيّر اتجاه فقراتك. واضغط F1 لتقرأ الدليل دون اتصال.", "Nosos starts in the language and theme of your computer, and you change both in Settings. Your paragraphs keep their direction. Press F1 to read the guide offline."),
            ("ملفات ODT", "ODT files", "بعض ملفات ODT المعقّدة قد لا تتحوّل كما هي؛ راجع النسخة المحفوظة بصيغة DOCX قبل إرسالها.", "Some complex ODT files do not convert cleanly yet; check the saved DOCX copy before sending."),
            ("تصدير النص", "Text export", "تصدير Markdown وHTML والنص العادي يحفظ الكلمات وحدها دون تخطيط الصفحات.", "Markdown, HTML, and plain text exports keep words only, without page layout."),
        ],
        "shortcuts": [
            ("F12", "حفظ باسم", "Save As"),
            ("Ctrl+B", "خط عريض", "Bold"),
            ("Ctrl+I", "خط مائل", "Italic"),
            ("Ctrl+U", "تسطير", "Underline"),
            ("Ctrl+Z", "تراجع", "Undo"),
            ("Alt+Q", "بحث أو أمر سريع", "Find a command"),
        ],
        "faqs": [
            ("هل يفتح «نصوص» ملفات DOCX وODT دون اتصال؟", "Does Nosos open DOCX and ODT offline?", "نعم، تفتح ملفاتك المحلية وتعدّلها وتحفظها دون حساب ودون اتصال.", "Yes. Local files open, edit, and save offline without an account."),
            ("هل يحفظ تصدير Markdown أو HTML شكل الصفحة؟", "Do Markdown and HTML exports keep page layout?", "لا، هذه الصيغ تستخرج النص وحده. للاحتفاظ بتنسيق المستند كاملًا احفظه بصيغة DOCX.", "No, they export text only. Save as DOCX to keep formatting and tables."),
            ("هل أفقد تغييراتي إذا أغلقت النافذة قبل الحفظ؟", "What if I close the window without saving?", "يسألك «نصوص» أولًا: حفظ أو متابعة التحرير أو تجاهل التغييرات. وإذا اخترت الحفظ، فلا تُغلق النافذة إلا بعد نجاحه. وإن تعذّر الحفظ أو ألغيته، عدت إلى مستندك وفيه كل تغييراتك.", "Nosos asks first: Save, Keep editing, or Discard changes. If you choose Save, the window closes only after the file is saved. If saving fails or you cancel it, you are back in your document with all your changes."),
            ("ماذا يحدث لعملي إذا انطفأ الجهاز قبل الحفظ؟", "What if the computer stops before I save?", "يحتفظ «نصوص» كل 10 ثوانٍ بنسخة مما لم تحفظه، وكذلك عند إيقاف تشغيل الجهاز أو إعادة تشغيله أو تسجيل الخروج. وعند تشغيله في المرة التالية يعرضها عليك: استعادة أو لاحقًا أو حذف النسخة. ويبقى ملفك كما هو حتى تحفظ. وقد يضيع عمل آخر 10 ثوانٍ إذا انقطعت الكهرباء فجأة، أو على لينكس إذا كان سطح المكتب يغلق التطبيقات عند تسجيل الخروج دون إبلاغها.", "Nosos keeps a copy of what is not saved every 10 seconds, and also when you shut down, restart, or sign out. The next time you start it, it offers the copy: Restore, Later, or Delete the copy. Your file stays as it is until you save. After a power cut, or on Linux desktops that close apps at sign-out without telling them, up to 10 seconds of work can be missing."),
            ("كيف أبدّل بين الصفحة الداكنة والصفحة البيضاء؟", "Can I switch between a dark page and a white page?", "في المظهر الداكن يوجد زر «صفحة بيضاء» في الشريط العلوي للتبديل بنقرة واحدة.", "In dark mode, use the White page button in the title bar to switch with one click."),
        ],
    },
    {
        "key": "Jadawel",
        "slug": "jadawel",
        "cards_first": True,
        "title_ar": "جداول — جداول حسابية من اليمين إلى اليسار لملفات XLSX",
        "title_en": "Jadawel — Right-to-left spreadsheets for XLSX, Hijri dates",
        "desc_ar": "تطبيق جداول حسابية مجاني ومفتوح المصدر. افتح ملفات XLSX دون اتصال، من اليمين إلى اليسار، مع تواريخ أم القرى. لأنظمة Windows وmacOS وLinux.",
        "desc_en": "Free, open-source spreadsheet app. Open and save XLSX files offline, with right-to-left sheets and Umm al-Qura Hijri dates. Windows, macOS, and Linux.",
        "h1_ar": "جداول — تابع الأرقام من اليمين إلى اليسار.",
        "h1_en": "Jadawel — Track sales across branches.",
        "lead_ar": "اضبط اتجاه كل ورقة عمل على حدة، واعرض التواريخ بتقويم أم القرى، واستخدم شريط الصيغ وتجميد الأجزاء، واحفظ ملفات XLSX على جهازك.",
        "lead_en": "Set each sheet's direction independently, display dates in the Umm al-Qura calendar, use formulas and frozen panes, and save XLSX workbooks locally.",
        "facts": [
            ("العمود A على اليمين", "Per-sheet direction"),
            ("تقويم أم القرى مدمج", "Built-in Umm al-Qura dates"),
            ("مجاني ومفتوح المصدر (MPL-2.0)", "Free and open source (MPL-2.0)"),
            ("Windows · macOS · Linux", "Windows · macOS · Linux"),
        ],
        "hero_alt_ar": "ورقة مبيعات الفروع بالعربية مع العمود A على اليمين وتحديد خلية الإجمالي E15",
        "hero_alt_en": "Branch sales for January through March with the total in E15 selected",
        "hero_cap_ar": "تجمع الصيغة في E15 مبيعات الفروع خلال الربع الأول.",
        "hero_cap_en": "The formula in E15 adds up first-quarter sales across branches.",
        "more_h_ar": "الأعمدة والأرقام والصيغ",
        "more_h_en": "Columns, numbers, and formulas",
        "cards": [
            {"h_ar": "العمود A على اليمين لكل ورقة عربية", "h_en": "Column A on the right for Arabic sheets", "p_ar": "ضع أسماء الفروع على اليمين واقرأ المبيعات والهوامش إلى يسارها، مع إبقاء أوراق أخرى من اليسار إلى اليمين في المصنّف نفسه. وإذا كتبت في خلية ثم ضغطت سهمًا، انتقلت إلى الخلية المجاورة في اتجاهه.", "p_en": "Keep Arabic branch names on the right and figures to their left, while keeping LTR sheets in the same workbook. Type in a cell and press an arrow to go on to the next cell on that side."},
            {"h_ar": "كرّر الأوراق وانقلها ولوّنها", "h_en": "Duplicate, move, and color sheets", "p_ar": "اصنع ورقة فبراير من ورقة يناير، فتأتي النسخة بعدها مباشرة ولها جداولها وأسماؤها وقواعدها. وإذا تعذّر نقل شيء، كالملاحظات، أخبرك «جداول» بذلك. واسحب الورقة إلى مكان آخر في القائمة، أو أخفها، أو أعطها لونًا.", "p_en": "Turn January into February: the copy comes right after the open sheet, with its own tables, names, and rules. If something cannot come along, such as notes, Jadawel tells you. Drag a sheet to another place in the list, hide it, or give it a color."},
            {"h_ar": "اجمع عدة أوراق في صيغة واحدة", "h_en": "Add up several sheets in one formula", "p_ar": "تجمع <bdi dir=\"ltr\">=SUM(Jan:Dec!B2)</bdi> الخلية B2 من كل الأوراق من Jan إلى Dec، وتتغير النتيجة إذا نقلت إحداها أو حذفتها. ويمكنك أيضًا اختيار خلايا الصيغة بالسحب في أي ورقة. وإذا نقص الصيغة شيء، أخبرك سطر أسفل الشبكة بما ينقص.", "p_en": "=SUM(Jan:Dec!B2) adds up cell B2 of every sheet from Jan to Dec, and the result follows when you move or delete one of them. You can also pick the cells of a formula by dragging, on any sheet. If the formula lacks something, a line below the grid says what is missing."},
            {"h_ar": "اكتب الأرقام والتواريخ كما اعتدت", "h_en": "Type numbers and dates your way", "p_ar": "تدخل 5% والأرقام العربية في المجموع. وإذا كانت منطقة جهازك تكتب الواحد والنصف هكذا 1,5 فاكتبه كذلك. ويصير 31/12/2026 تاريخًا بترتيب منطقتك. وتبقى 30:00 ثلاثين ساعة.", "p_en": "5% and Arabic digits count in sums. If your computer's region writes 1,5 for one and a half, type it that way. 31/12/2026 becomes a date in the order of your region, and 30:00 stays 30 hours."},
            {"h_ar": "لوّن الخلايا وانسخ تنسيقها", "h_en": "Color cells and copy their look", "p_ar": "ميّز القيم والتواريخ والمكرر بقواعد من صنعك، أو استخدم تدرّجات لونية وأشرطة بيانات وأيقونات، وتعرض المعاينة النتيجة قبل تطبيقها. وينقل «نسخ التنسيق» أو Ctrl+Shift+C تنسيق الخلايا إلى غيرها، وتبقى القيم والصيغ كما هي.", "p_en": "Mark values, dates, or duplicates with your own rules, or use color scales, data bars, and icons. A preview shows the result before you apply it. Copy formatting, or Ctrl+Shift+C, takes the look of cells to others. Their values and formulas stay."},
            {"h_ar": "انتقل إلى الخلايا وحدّد ما تريد منها", "h_en": "Go to cells and select the ones you need", "p_ar": "اضغط Ctrl+G واكتب خلية أو نطاقًا أو اسمًا أو جدولًا أو ورقة. واضغط Ctrl وانقر أو اسحب لتحديد عدة نطاقات. واضغط Ctrl+K واكتب «تحديد خاص» لتحديد كل الخلايا الفارغة أو الصيغ أو الأخطاء. ويحدد Alt+; الخلايا الظاهرة فقط، فتنسخها دون الصفوف المخفية.", "p_en": "Press Ctrl+G and type a cell, an area, a name, a table, or a sheet. Hold Ctrl and click or drag to select several areas. Press Ctrl+K and type “special” to select all blank cells, formulas, or errors. Alt+; selects only the visible cells, so you can copy them without the hidden rows."},
            {"h_ar": "اكتب الصيغ بمساعدة", "h_en": "Get help while you type a formula", "p_ar": "اكتب =su واختر من قائمة الدوال. وتعرض بطاقة ما تحتاج إليه الدالة بالعربية أو الإنجليزية، وتحيط إطارات ملوّنة بخلايا الصيغة. ويجمع «جمع تلقائي» أو Alt+= عمودًا أو صفًا، أو عدة أعمدة معًا.", "p_en": "Type =su and choose from a list of functions. A card shows what the function needs, in English or Arabic, and the cells of the formula get colored frames. AutoSum, or Alt+=, adds up a column or a row, or several columns at once."},
            {"h_ar": "اعرض الصفوف التي تهمك فقط", "h_en": "Show only the rows you need", "p_ar": "صفِّ العمود بشرط أو شرطين، أو بأكبر الأرقام، أو بفترة مثل الشهر الماضي، أو بلون الخلايا. ولا يتأثر البحث في القيم بالتشكيل ولا بأشكال الألف. وتستطيع تغيير هذه التصفيات في ملفات Excel أيضًا.", "p_en": "Filter a column by one or two conditions, by the largest numbers, by a period such as last month, or by the color of the cells. A search in the values ignores Arabic marks and the forms of alef. You can change such filters in files from Excel too."},
            {"h_ar": "غيّر المخططات في مكانها", "h_en": "Change charts where they are", "p_ar": "اسحب المخطط لتنقله أو حافته لتغيّر حجمه. وافتح إعداداته لتغيّر نوعه وعنوانه وبياناته وألوانه ومحاوره. وفي بعض الأنواع، كالمخطط الحلقي ومخطط النقاط، لا يتغيّر إلا العنوان ووسيلة الإيضاح.", "p_en": "Drag a chart to move it, or its edge to resize it. Open its settings to change the type, title, data, colors, and axes. In a few kinds, such as points and doughnuts, only the title and the legend can be changed."},
        ],
        "splits": [
            {
                "k_ar": "تقويم أم القرى",
                "k_en": "Umm al-Qura calendar",
                "h_ar": "اعرض موعد سداد الفاتورة بالهجري والميلادي",
                "h_en": "See each invoice deadline in both calendars",
                "p_ar": "في ورقة الفواتير العربية، يعرض العمود C تاريخ الاستحقاق بالهجري ويعرض العمود D اليوم نفسه بالميلادي.",
                "p_en": "In this invoice sheet, column C shows the Hijri due date. Column D shows the same day in the Gregorian calendar.",
                "bullets": [
                    ("حدّد خلية تاريخ واختر «تاريخ هجري» من شريط الأدوات.", "Select a date cell and choose Hijri date in the toolbar."),
                    ("عدّل التاريخ الميلادي في شريط الصيغة لتحديث التاريخ الهجري في الخلية.", "Edit the Gregorian date in the formula bar to update the Hijri date in the cell."),
                ],
                "shot": "jadawel-hijri",
                "alt_ar": "جدول فواتير عربي يعرض تاريخ الاستحقاق الهجري في الخلية C3 والتاريخ الميلادي في شريط الصيغة",
                "alt_en": "Invoice sheet with a Hijri date selected in C3 and its Gregorian date in the formula bar",
                "cap_ar": "تاريخ واحد بتنسيقين في ورقة الفواتير",
                "cap_en": "One due date, two calendar formats",
                "cap_tag": "Jadawel · XLSX",
            },
        ],
        "fmt_h_ar": "ما يفتحه «جداول» وما يحفظه",
        "fmt_h_en": "What Jadawel opens and saves",
        "supported": [
            ("الفتح", "Open", "مصنّفات XLSX على جهازك دون اتصال.", "Local XLSX workbooks offline."),
            ("الحفظ", "Save", "يحفظ نسخة XLSX على جهازك.", "Saves XLSX copies on your device."),
            ("التصدير", "Export", "يصدّر قيم الورقة الحالية بصيغتي CSV وTSV.", "Exports the active sheet's values as CSV or TSV."),
            ("الدوال", "Functions", "ترتيب النتائج والانحراف المعياري والاتجاهات، وتقسيم النصوص وتنظيفها، وغيرها. وكلها في الدليل.", "Ranks, spread, and trends, splitting and cleaning text, and more. The guide lists them all."),
            ("القوائم والقواعد", "Lists and rules", "اختر القيمة من قائمة الخلية. وتعمل قواعد التحقق من صحة البيانات التي في ملفك، وتستطيع إنشاء قواعدك.", "Pick a value from the list of a cell. The data validation rules in your file apply, and you can make your own."),
            ("الصور", "Pictures", "تظهر صور المصنّف في مكانها وبحجمها، وتُطبع أيضًا.", "The pictures of a workbook show in their place and size, and print too."),
            ("الطباعة", "Printing", "اضغط Ctrl+P لتطبع هذه الورقة أو الخلايا المحددة أو كل الأوراق، أو لتحفظها بصيغة PDF.", "Press Ctrl+P to print this sheet, the selected cells, or every sheet, or to save them as a PDF."),
            ("التقويم", "Calendar", "تواريخ ميلادية وتقويم أم القرى الهجري.", "Gregorian and Umm al-Qura Hijri date formats."),
        ],
        "limits": [
            ("ملفات CSV وTSV", "CSV & TSV export", "التصدير بصيغة CSV أو TSV يحفظ قيم الورقة الحالية فقط، من دون الصيغ أو التنسيق أو بقية الأوراق.", "CSV and TSV save only the active sheet's values, without formulas, formatting, or other sheets."),
            ("الإعدادات والدليل", "Settings and help", "اختر اللغة والمظهر ولون الصفحة الداكنة مرة واحدة لتطبيقات مكتب التي تستخدم الإعدادات المشتركة. واضغط F1 لتقرأ الدليل وتبحث فيه دون اتصال.", "Choose the language, theme, and dark page once for the Maktab apps that share Settings. Press F1 to read and search the guide offline."),
            ("الأعمدة الضيقة", "Narrow columns", "إذا لم يتسع العمود للرقم قرّبه «جداول» أو أظهر مكانه ####. حدّد الخلية لتقرأ قيمتها كاملة وكيف توسّع العمود.", "When a number does not fit its column, Jadawel rounds it or shows ####. Select the cell to read its value and how to make the column wide enough."),
            ("الكسور في الشروط", "Decimals in conditions", "اكتب الكسور بنقطة في شروط COUNTIF وSUMIF وAVERAGEIF، مثل <bdi dir=\"ltr\">\">1.5\"</bdi>، حتى إذا كانت منطقتك تكتبها بفاصلة. وتبقى النقطة في ملفات CSV أيضًا.", "In the conditions of COUNTIF, SUMIF, and AVERAGEIF, write decimals with a point, such as \">1.5\", even if your region uses a comma. CSV files have a point too."),
        ],
        "shortcuts": [
            ("Ctrl+K", "بحث عن أمر", "Find a command"),
            ("F2", "تحرير الخلية", "Edit cell"),
            ("Tab", "العمود التالي", "Next column"),
            ("Enter", "تأكيد الخلية", "Commit cell"),
            ("Ctrl+Z", "تراجع", "Undo"),
            ("Ctrl+S", "حفظ المصنّف", "Save workbook"),
        ],
        "faqs": [
            ("هل يمكن الجمع بين ورقة عربية من اليمين وأخرى إنجليزية من اليسار؟", "Can I mix an RTL sheet and an LTR sheet in one file?", "نعم، لكل ورقة اتجاهها المستقل حتى لو كانت قوائم التطبيق بالإنجليزية.", "Yes. Each worksheet keeps its own direction regardless of menu language."),
            ("هل يعمل تقويم أم القرى دون اتصال؟", "Do Umm al-Qura dates work offline?", "نعم، التقويم مدمج داخل التطبيق ويعمل محليًا دون إنترنت.", "Yes. Umm al-Qura formatting is built in and works offline."),
            ("هل أفقد تغييراتي إذا أغلقت النافذة قبل الحفظ؟", "What if I close the window without saving?", "يسألك «جداول» أولًا: حفظ أو متابعة التحرير أو تجاهل التغييرات. وإذا اخترت الحفظ، فلا تُغلق النافذة إلا بعد نجاحه. وإن تعذّر الحفظ أو ألغيته، عدت إلى مصنّفك وفيه كل تغييراتك.", "Jadawel asks first: Save, Keep editing, or Discard changes. If you choose Save, the window closes only after the file is saved. If saving fails or you cancel it, you are back in your workbook with all your changes."),
            ("ماذا يحدث لعملي إذا انطفأ الجهاز قبل الحفظ؟", "What if the computer stops before I save?", "يحتفظ «جداول» بنسخة مما لم تحفظه، وينشئها فورًا أيضًا عند إيقاف تشغيل الجهاز أو إعادة تشغيله أو تسجيل الخروج. وعند تشغيله في المرة التالية يعرضها عليك: استعادة أو لاحقًا أو حذف النسخة. ويبقى ملفك كما هو حتى تحفظ. وإذا انقطعت الكهرباء فجأة، فقد يضيع عمل الثواني الأخيرة.", "Jadawel keeps a copy of what is not saved, and makes one at once when you shut down, restart, or sign out. The next time you start it, it offers the copy: Restore, Later, or Delete the copy. Your file stays as it is until you save. After a power cut, the work of the last few seconds can be missing."),
            ("ما الذي يُحفظ في ملف CSV؟", "What does CSV export save?", "يحفظ قيم الورقة النشطة وحدها. للاحتفاظ بالصيغ والتنسيق وكل الأوراق احفظ بصيغة XLSX.", "Only the active sheet's values. Save as XLSX to keep all sheets, formulas, and styling."),
        ],
    },
    {
        "key": "Shara2e7",
        "slug": "shara2e7",
        "title_ar": "شرائح — عروض تقديمية عربية لملفات PPTX",
        "title_en": "Shara2e7 — Arabic and English presentations for PPTX",
        "desc_ar": "تطبيق عروض تقديمية مجاني ومفتوح المصدر. افتح ملفات PPTX دون اتصال، واكتب الشرائح من اليمين إلى اليسار مع ملاحظاتك. لأنظمة Windows وmacOS وLinux.",
        "desc_en": "Free, open-source presentation app. Open PPTX files offline, write right-to-left slides, and present with private notes. Windows, macOS, and Linux.",
        "h1_ar": "شرائح — صمّم شرائحك واكتب ملاحظاتك أسفل كل منها.",
        "h1_en": "Shara2e7 — Build slides with your notes under each one.",
        "lead_ar": "اضبط اتجاه العناوين والقوائم العربية من اليمين إلى اليسار، واكتب ملاحظاتك أسفل كل شريحة، واعرض الشرائح للجمهور في نافذة مستقلة.",
        "lead_en": "Add notes beneath each slide. When you present, the audience sees the slide while you see your notes and a preview of what comes next.",
        "facts": [
            ("التعداد العربي من اليمين", "Right-to-left Arabic lists"),
            ("ملاحظات متحدث مستقلة", "Private speaker notes"),
            ("مجاني ومفتوح المصدر (MPL-2.0)", "Free and open source (MPL-2.0)"),
            ("Windows · macOS · Linux", "Windows · macOS · Linux"),
        ],
        "hero_alt_ar": "تطبيق شرائح يعرض شريحة نتائج الربع الثالث من اليمين إلى اليسار مع قائمة الشرائح وملاحظات المتحدث",
        "hero_alt_en": "Spring results slide with quarterly ridership figures and presenter notes",
        "hero_cap_ar": "محرّر «شرائح» مع قائمة الشرائح الست وشريط ملاحظات المتحدث",
        "hero_cap_en": "Spring results with speaker notes",
        "splits": [
            {
                "k_ar": "شرائح الأرقام والنتائج",
                "k_en": "Metrics & results",
                "h_ar": "اعرض أرقامك في بطاقات واضحة من اليمين إلى اليسار",
                "h_en": "Compare three figures on one slide",
                "p_ar": "رتّب العناوين والبطاقات والتعداد النقطي والرقمي من يمين الشريحة، وانتقل بين شرائح العرض الست من الشريط الجانبي.",
                "p_en": "Use a separate card for each figure. Reorder or duplicate slides from the sidebar.",
                "bullets": [
                    ("النقاط وأرقام القائمة تظهر على يمين النص العربي تلقائيًا.", "Bullets and list numbers sit on the right of Arabic text."),
                    ("أخفِ أي شريحة غير جاهزة ليتخطاها العرض تلقائيًا.", "Hide draft slides so presentation mode skips them automatically."),
                    ("احفظ عرضك بصيغة PPTX على جهازك دون اتصال.", "Save your deck as PPTX locally without an internet connection."),
                ],
                "shot": "shara2e7-slide2",
                "alt_ar": "شريحة حصيلة الرحلات المسائية بثلاث بطاقات أرقام",
                "alt_en": "Evening service slide with 6,400 riders, 32% of all riders, and 80 riders per sailing",
                "cap_ar": "شريحة حصيلة الرحلات المسائية في «شرائح»",
                "cap_en": "Evening service in three figures",
                "cap_tag": "Shara2e7 · Slide 2",
            },
            {
                "k_ar": "المراحل والجدول الزمني",
                "k_en": "Timelines & milestones",
                "h_ar": "اعرض المراحل على خط زمني",
                "h_en": "Show milestones on a timeline",
                "p_ar": "تدرّب من أي شريحة عبر Shift+F5 بدل إعادة العرض من أوله، واطّلع على ملاحظاتك في الشريط السفلي أثناء التجهيز وأثناء التقديم.",
                "p_en": "Rehearse from any slide with Shift+F5 instead of restarting from slide one, and keep your speaker cues right under the canvas.",
                "bullets": [
                    ("اضغط F5 لبدء العرض من أول شريحة، أو Shift+F5 من الشريحة الحالية.", "Press F5 from the start, or Shift+F5 from the current slide."),
                    ("اضغط Esc لإنهاء العرض والعودة إلى التحرير.", "Press Esc to end the show and return to your deck."),
                ],
                "shot": "shara2e7-slide3",
                "w": 1280,
                "h": 720,
                "alt_ar": "شريحة مراحل التشغيل بخط زمني لأشهر يوليو وأغسطس وسبتمبر",
                "alt_en": "Service milestones timeline slide across three months",
                "cap_ar": "شريحة مراحل التشغيل في «شرائح»",
                "cap_en": "Milestones timeline slide in Shara2e7",
                "cap_tag": "Shara2e7 · Slide 3",
            },
            {
                "k_ar": "المقارنات البيانية",
                "k_en": "Data comparisons",
                "h_ar": "قارن الوجهات في رسم واحد",
                "h_en": "Compare routes in one chart",
                "p_ar": "عند بدء العرض يرى الجمهور الشريحة وحدها في نافذة العرض، بينما ترى أنت ملاحظات المتحدث والشريحة التالية.",
                "p_en": "During presentation, the audience window shows only the slide while you read your notes and preview what comes next.",
                "bullets": [
                    ("قراءة مريحة للأعمدة والنسب باللغتين وفي المظهرين الداكن والفاتح.", "Readable bar charts and totals in Arabic and English, dark and light."),
                    ("يفتح عروض PPTX من جهازك مباشرة فلا يتوقف عرضك إذا انقطعت الشبكة.", "Opens local PPTX decks directly so weak meeting-room Wi-Fi never stops your talk."),
                    ("عدّل ملاحظاتك، فتبقى الكلمات العريضة والروابط التي لم تغيّرها.", "Edit your notes: the bold words and links you do not change stay as they were."),
                ],
                "shot": "shara2e7-slide4",
                "w": 1280,
                "h": 720,
                "alt_ar": "شريحة الركاب حسب الوجهة بمخطط أعمدة أفقي",
                "alt_en": "Riders by route horizontal bar chart slide",
                "cap_ar": "شريحة مقارنة الوجهات في «شرائح»",
                "cap_en": "Route comparison chart slide in Shara2e7",
                "cap_tag": "Shara2e7 · Slide 4",
            },
        ],
        "more_h_ar": "نصوص وجداول وأشكال",
        "more_h_en": "Text, tables, and shapes",
        "cards": [
            {"h_ar": "اختر من كل الأشكال الجاهزة", "h_en": "Choose from all the ready shapes", "p_ar": "تجد أشكالًا أساسية وأسهمًا ونجومًا ووسائل شرح وأشكالًا للمخططات الانسيابية وغيرها، وتبحث عنها بالعربية أو الإنجليزية. اسحب المقابض الصفراء لتعديل الزوايا ورؤوس الأسهم، أو بدّل الشكل بآخر ويبقى نصه وألوانه وحجمه.", "p_en": "Find basic shapes, arrows, stars, callouts, flowchart shapes, and more by their name in English or Arabic. Drag the yellow handles to change corners and arrow heads, or change the shape to another: its text, colors, and size stay."},
            {"h_ar": "الصق جدولًا من Excel وعدّله", "h_en": "Paste a table from Excel and change it", "p_ar": "انسخ الخلايا من Excel أو LibreOffice Calc أو جداول بيانات Google، فيصير نصها جدولًا على الشريحة. اسحب خطوطه لتغيير عرض الأعمدة وارتفاع الصفوف، ويضيف Tab في آخر خلية صفًا جديدًا.", "p_en": "Copy cells in Excel, LibreOffice Calc, or Google Sheets, and their text becomes a table on the slide. Drag its lines to change the columns and rows. In the last cell, Tab adds a row."},
            {"h_ar": "دقّق الإملاء بالعربية والإنجليزية", "h_en": "Check your spelling in Arabic and English", "p_ar": "يظهر خط أحمر متموّج تحت الكلمات التي قد يكون فيها خطأ. انقر على الكلمة بزر الفأرة الأيمن لترى الاقتراحات، أو اضغط F7 لمراجعة الشرائح والجداول وملاحظات المتحدث. يعمل ذلك بلا إنترنت، ولا تظهر الخطوط في العرض.", "p_en": "Words that may be misspelled get a wavy red line. Right-click a word to see suggestions, or press F7 to go through the slides, the tables, and the speaker notes. It works offline, and the lines never appear in the show."},
            {"h_ar": "نسّق الكلمات والقوائم والفقرات", "h_en": "Format words, lists, and paragraphs", "p_ar": "غيّر خط جزء من النص أو لونه أو حجمه أو تباعد أحرفه، وتبقى الأحرف العربية متصلة. ورقّم القوائم بالأرقام أو بالحروف العربية أو اللاتينية، وغيّر مستوى السطر بمفتاح Tab. واضبط تباعد الأسطر والفقرات.", "p_en": "Change the font, color, size, or letter spacing of a part of a text. Arabic letters stay joined. Number lists with digits, Arabic letters, or Latin letters, and change the level of a line with Tab. Set the space between lines and paragraphs."},
            {"h_ar": "ضع النص حيث تريد في مربعه", "h_en": "Place text where you want it in its box", "p_ar": "ضع النص في أعلى المربع أو وسطه أو أسفله، واضبط هوامشه وأعمدته حتى 16 عمودًا، أو أدِر النص 90 أو 270 درجة. ويصغر النص الطويل حتى يتّسع له المربع، أو يكبر المربع بقدر النص. ويبدأ النص العربي من العمود الأيمن.", "p_en": "Put the text at the top, in the middle, or at the bottom of a box. Set its margins and up to 16 columns, or turn the text by 90 or 270 degrees. Long text can get smaller until it fits, or the box can grow with it. In Arabic text the first column is on the right."},
            {"h_ar": "حاذِ العناصر واقلبها ووحّد أحجامها", "h_en": "Line up, flip, and match objects", "p_ar": "اضغط Alt+F9 واسحب خطوط الإرشاد إلى حيث تريد، أو Alt+Shift+F9 لتظهر المسطرتان. واقلب الأشكال والصور والمجموعات، أو اجعل عرضها أو ارتفاعها أو حجمها مثل العنصر الذي حددته أولًا.", "p_en": "Press Alt+F9 and drag the guides where you need them, or Alt+Shift+F9 for the rulers. Flip shapes, pictures, and groups, or give them the width, height, or size of the one you selected first."},
        ],
        "fmt_h_ar": "ما يفتحه «شرائح» وما يحفظه",
        "fmt_h_en": "What Shara2e7 opens and saves",
        "supported": [
            ("الفتح", "Open", "عروض PPTX وملفات ODP على جهازك.", "Local PPTX decks and ODP files."),
            ("الحفظ", "Save", "يحفظ نسخة بصيغة PPTX.", "Saves decks as PPTX."),
            ("الطباعة", "Printing", "اضغط Ctrl+P لتطبع الشرائح أو صفحات الملاحظات أو النشرات، أو لتحفظها بصيغة PDF.", "Press Ctrl+P to print slides, notes pages, or handouts, or to save them as a PDF."),
            ("العرض", "Presenting", "وضع العرض بـ F5 وShift+F5، تخطّي الشرائح المخفية، وملاحظات المتحدث.", "F5 / Shift+F5 show mode, skip hidden slides, and speaker notes."),
        ],
        "limits": [
            ("الإعدادات والدليل", "Settings and help", "يبدأ «شرائح» بلغة جهازك ومظهره، وتغيّرهما من الإعدادات. واضغط F1 لتقرأ الدليل وتبحث فيه دون اتصال.", "Shara2e7 starts in the language and theme of your computer, and you change both in Settings. Press F1 to read and search the guide offline."),
            ("شرائح ODP والشرائح غير المدعومة", "ODP & unsupported slides", "عند التحرير تظهر شرائح ODP وشرائح PPTX غير المدعومة على هيئة صور، فلا تُحرّر نصوصها مباشرة.", "ODP and unsupported PPTX slides import as pictures in edit mode rather than editable shapes."),
        ],
        "shortcuts": [
            ("F5", "بدء العرض", "Present"),
            ("Shift+F5", "من هذه الشريحة", "From this slide"),
            ("Esc", "إنهاء العرض", "End show"),
            ("Ctrl+K", "بحث أو أمر سريع", "Find a command"),
            ("Ctrl+Z", "تراجع", "Undo"),
            ("Ctrl+S", "حفظ العرض", "Save deck"),
        ],
        "faqs": [
            ("ماذا يحدث عند فتح ملف ODP؟", "What happens when I open an ODP file?", "تُستورد شرائح ODP على هيئة صور في وضع التحرير لتتمكّن من عرضها وتقديمها وحفظها ضمن PPTX.", "ODP slides import as pictures in edit mode so you can still view, present, and save them inside a PPTX deck."),
            ("هل أفقد تغييراتي إذا أغلقت النافذة قبل الحفظ؟", "What if I close the window without saving?", "يسألك «شرائح» أولًا: حفظ أو متابعة التحرير أو تجاهل التغييرات. وإذا اخترت الحفظ، فلا تُغلق النافذة إلا بعد نجاحه. وإن تعذّر الحفظ أو ألغيته، عدت إلى عرضك وفيه كل تغييراتك.", "Shara2e7 asks first: Save, Keep editing, or Discard changes. If you choose Save, the window closes only after the file is saved. If saving fails or you cancel it, you are back in your presentation with all your changes."),
            ("ماذا يحدث لعملي إذا انطفأ الجهاز قبل الحفظ؟", "What if the computer stops before I save?", "يحتفظ «شرائح» بنسخة مما لم تحفظه، وينشئها فورًا أيضًا عند إيقاف تشغيل الجهاز أو إعادة تشغيله أو تسجيل الخروج. وعند تشغيله في المرة التالية يعرضها عليك: استعادة أو لاحقًا أو حذف النسخة. ويبقى ملفك كما هو حتى تحفظ. وإذا انقطعت الكهرباء فجأة، فقد يضيع عمل الثواني الأخيرة.", "Shara2e7 keeps a copy of what is not saved, and makes one at once when you shut down, restart, or sign out. The next time you start it, it offers the copy: Restore, Later, or Delete the copy. Your file stays as it is until you save. After a power cut, the work of the last few seconds can be missing."),
            ("هل تظهر ملاحظات المتحدث للجمهور؟", "Can the audience see my speaker notes?", "لا، تبقى الملاحظات في نافذتك وحدك بينما يرى الجمهور الشريحة فقط.", "No. Notes stay on your screen while the audience window shows only the slide."),
            ("هل يتخطّى العرض الشرائح المخفية؟", "Are hidden slides skipped during a presentation?", "نعم، أي شريحة تخفيها في قائمة الشرائح تُتخطّى تلقائيًا عند بدء العرض.", "Yes. Any slide marked hidden is skipped automatically when presenting."),
        ],
    },
    {
        "key": "Rosoom",
        "slug": "rosoom",
        "title_ar": "رسوم — رسم المخططات بالعربية وفتح ملفات Visio",
        "title_en": "Rosoom — Arabic diagram editor for draw.io and Visio files",
        "desc_ar": "تطبيق مجاني ومفتوح المصدر لرسم المخططات. حرّر ملفات .drawio دون اتصال، وافتح رسوم Visio للاطلاع، وصدّر SVG وPNG. لأنظمة Windows وmacOS وLinux.",
        "desc_en": "Free, open-source diagram app. Edit .drawio files offline, open Visio drawings to view them, and export SVG and PNG. Windows, macOS, and Linux.",
        "h1_ar": "رسوم — ارسم مراحل الموافقة خطوة بعد خطوة.",
        "h1_en": "Rosoom — Draw an approval step by step.",
        "lead_ar": "ارسم مخططات الموافقات والإجراءات من اليمين إلى اليسار بأسهم منحنية وطبقات ومحاذاة ذكية، واحفظ ملفات .drawio أو صدّر SVG وPNG.",
        "lead_en": "Map approval workflows with curved connectors, layers, and smart guides. Save a .drawio file or export a page as SVG or PNG.",
        "facts": [
            ("يفتح ويحفظ ملفات .drawio", "Opens & saves .drawio files"),
            ("أسهم منحنية وطبقات ومحاذاة ذكية", "Curved connectors, layers & smart guides"),
            ("تصدير SVG وPNG", "SVG & PNG export"),
            ("مجاني ومفتوح المصدر (MPL-2.0)", "Free and open source (MPL-2.0)"),
        ],
        "hero_arabic_claim": False,
        "hero_alt_ar": "تطبيق رسوم يعرض مخطط اعتماد العقود بأسهم منحنية وتسميات عربية وطبقات",
        "hero_alt_en": "Rosoom showing a contract workflow from the initial request to the signed agreement",
        "hero_cap_ar": "مخطط اعتماد العقود في «رسوم» وبجانبه الطبقات والخصائص",
        "hero_cap_en": "A contract approval in Rosoom, with layers and properties beside it",
        "splits": [
            {
                "k_ar": "تسميات القرار والتفاصيل",
                "k_en": "Decision branches & detail",
                "h_ar": "سمِّ مسارات القرار بالعربية وقرّب لتضبط كل وصلة",
                "h_en": "Zoom in to label each decision branch",
                "p_ar": "ضع «نعم» و«إعادة» مباشرة على الأسهم المنحنية أو المتقطّعة، واضبط النص الرئيسي والسطر الثاني والأبعاد والحدود من لوحة الخصائص الجانبية.",
                "p_en": "Label the arrows Yes and Revise. Use the properties panel to adjust the shape size, outline color, and second line of text.",
                "bullets": [
                    ("اتجاه نص مستقل لكل شكل حتى تجمع العربية والمصطلحات الإنجليزية في مخطط واحد، ويتحرك المؤشر إلى جهة السهم الذي تضغطه.", "Independent text direction per shape so Arabic steps and English terms sit cleanly together. The arrow keys go where they point."),
                    ("طبقات منفصلة للعناصر الأساسية ولموصلات التدفق مع خيارات الإخفاء والقفل.", "Separate layers for shapes and flow connectors with hide and lock controls."),
                    ("موصلات منحنية ومحاذاة ذكية تحافظ على استقامة الأشكال تلقائيًا.", "Curved bezier connectors and smart guides keep shapes aligned."),
                ],
                "shot": "rosoom-detail",
                "arabic_claim": False,
                "alt_ar": "مخطط لمساري المراجعة القانونية والمالية وسهم القرار في تطبيق رسوم",
                "alt_en": "Legal review and Budget check lead to an approval decision with Yes and Revise branches",
                "cap_ar": "تفاصيل مساري المراجعة وأسهم القرار في «رسوم»",
                "cap_en": "Legal review and budget check in Rosoom",
                "cap_tag": "Rosoom · .drawio",
            },
            {
                "k_ar": "جداول قواعد البيانات",
                "k_en": "Database tables",
                "h_ar": "ارسم جداول قاعدة البيانات واربط صفوفها",
                "h_en": "Draw database tables and connect their rows",
                "p_ar": "أضف جدولًا من «كل الأشكال»، واكتب لكل حقل مفتاحه واسمه ونوعه، ثم صِل الصف بصف في جدول آخر.",
                "p_en": "Add a table from All shapes, give each field its key, name, and type, then connect a row to a row of another table.",
                "bullets": [
                    ("أضف الصفوف أو احذفها أو انقلها، ويكبر الجدول ويصغر معها.", "Add, remove, and move rows, and the table grows and shrinks with them."),
                    ("انقر نقرًا مزدوجًا على خلية لتكتب فيها، واضغط Tab للانتقال إلى الخلية التالية.", "Double-click a cell to write in it, and press Tab for the next one."),
                    ("تعمل جداول draw.io بالطريقة نفسها.", "Tables from draw.io work the same way."),
                ],
                "shot": "rosoom-tables",
                "arabic_claim": False,
                "alt_ar": "جداول العميل والطلب والمنتج وبند الطلب في رسوم، وتصل الخطوط بين صفوفها",
                "alt_en": "Customer, Order, Product, and Order line tables in Rosoom with lines from row to row",
                "cap_ar": "جداول طلبات متجر",
                "cap_en": "The tables behind the orders of a shop",
                "cap_tag": "Rosoom · .drawio",
            },
            {
                "k_ar": "رسومات Visio",
                "k_en": "Visio drawings",
                "h_ar": "افتح رسم Visio للاطلاع عليه",
                "h_en": "Open a Visio drawing to look at it",
                "p_ar": "افتح ملف <bdi dir=\"ltr\">.vsdx</bdi>، فترى أشكاله وموصلاته وصوره ونصوصه في أماكنها. يُفتح للعرض فقط: لا يمكنك تعديله، ولا يتغير الملف.",
                "p_en": "Open a .vsdx file and see its shapes, connectors, pictures, and text where the file puts them. It opens for viewing only: you cannot edit it, and the file is not changed.",
                "bullets": [
                    ("تظهر ألوان السمة والتدرّجات والنقوش وظلال الأشكال، وتحتفظ الكلمات في الشكل الواحد بحجمها ولونها ونمطها.", "Theme colors, gradients, patterns, and the shadows of shapes are shown, and words in one shape keep their own size, color, and style."),
                    ("على الصفحة الداكنة تصبح الأشكال البيضاء داكنة ونصوصها فاتحة، وتبقى الألوان الأخرى كما هي. ولترى الألوان الحقيقية اختر «صفحة بيضاء».", "On the dark page, white shapes turn dark and their text light. Other colors stay. Choose White page to see the real ones."),
                    ("إذا تعذّر عرض شيء ذكره شريط الحالة.", "The status bar names what cannot be shown."),
                ],
                "shot": "rosoom-visio",
                "arabic_claim": False,
                "alt_ar": "ملف Visio لشبكة مكتب مفتوح للعرض فقط في «رسوم»، وفيه الخوادم والمكاتب والفرع",
                "alt_en": "A Visio drawing of an office network, open for viewing only in Rosoom, with servers, offices, and a branch",
                "cap_ar": "شبكة مكتب في ملف Visio مفتوح للعرض فقط",
                "cap_en": "An office network in a Visio file, open for viewing only",
                "cap_tag": "Rosoom · .vsdx",
            },
        ],
        "more_h_ar": "الأشكال والوصلات والمسارات",
        "more_h_en": "Shapes, connectors, and lanes",
        "cards": [
            {"h_ar": "اسحب الأشكال إلى الرسم", "h_en": "Drag shapes onto the drawing", "p_ar": "اسحب أي شكل من لوحة المكتبة، أو أي رمز سحابة، فتراه بحجمه الحقيقي في المكان الذي سيوضع فيه، مع خطوط المحاذاة. أفلته ثم اكتب تسميته مباشرة. وما زالت النقرة تضيفه أيضًا.", "p_en": "Drag any shape from the library pane, or any cloud icon. You see it at its real size where it will land, with guides to line it up. Let go, then type its label. A click still adds it too."},
            {"h_ar": "ارسم المخطط نقرة بعد نقرة", "h_en": "Draw a flow click by click", "p_ar": "انقر على سهم بجانب الشكل المحدد، فيظهر الشكل التالي موصولًا به لتتابع منه. ومن لوحة المفاتيح اضغط Ctrl مع أحد الأسهم.", "p_en": "Click an arrow beside the selected shape, and the next shape appears already connected, so you go on from there. From the keyboard, press Ctrl and an arrow key."},
            {"h_ar": "اقفل الأشكال أو أخفها أو اطوها", "h_en": "Lock, hide, and fold shapes", "p_ar": "اقفل ما لا تريد تغييره، وأخفِ ما لا تحتاج إليه الآن، واطوِ الحاوية ثم وسّعها من علامة + بجانب اسمها. وملفات draw.io التي فيها أشكال كهذه تُفتح للتعديل، ويعرضها draw.io على حالها بعد الحفظ.", "p_en": "Lock what should stay as it is, hide what you do not need now, and fold a container, then unfold it with the + beside its name. Files from draw.io with such shapes open for editing, and draw.io shows them the same way after you save."},
            {"h_ar": "أضف رموز السحابة", "h_en": "Put cloud icons in your diagram", "p_ar": "اختر «السحابة» في لوحة المكتبة، وابحث في رموز Kubernetes وAWS وAzure وGoogle Cloud وMicrosoft وOracle وCisco. وللحصول على المجموعة الرسمية لمزوّد، وافق على شروطه وحمّلها من «رسوم»، أو استخدم ملفًا موجودًا على جهازك.", "p_en": "Choose Cloud in the library pane and search the icons of Kubernetes, AWS, Azure, Google Cloud, Microsoft, Oracle, and Cisco. To get the official set of a provider, agree to its terms and download it from Rosoom, or use a file you already have."},
            {"h_ar": "اكتب على الشكل نفسه", "h_en": "Write right on a shape", "p_ar": "انقر على الشكل نقرًا مزدوجًا أو اضغط F2 واكتب. وحدد بعض الكلمات لتجعلها عريضة أو ملوّنة أو رابطًا، ورتّب الأسطر بتعداد نقطي أو أرقام. ويبقى تنسيق الكلمات التي لا تغيّرها.", "p_en": "Double-click the shape or press F2, and type. Select some of the words to make them bold, colored, or a link, and give the rows bullets or numbers. Words you do not change keep their formatting."},
            {"h_ar": "المسارات ومخططات التسلسل والأصناف", "h_en": "Lanes, sequence, and class diagrams", "p_ar": "أضف مسارات أفقية أو رأسية، وأفلت الخطوة على مسارها فتتحرك معه. وكما في draw.io، تبقى الرسائل أفقية عندما تحرّك خط الحياة، ويحتفظ الصنف بالخطوط بين اسمه وحقوله ودواله عندما تعدّل صفوفه.", "p_en": "Add horizontal or vertical lanes. Drop a step on its lane and it moves with it. As in draw.io, messages stay level when you move a lifeline, and a class keeps the lines between its name, fields, and methods when you edit its rows."},
            {"h_ar": "احفظ البيانات مع الأشكال", "h_en": "Keep data with your shapes", "p_ar": "اضغط Ctrl+M لتعطي الشكل أو الموصل أو الصفحة أو الملف أسماء وقيمًا، ويعرض draw.io البيانات نفسها. واكتب <bdi dir=\"rtl\">%المالك%</bdi> في التسمية وفعّل «إظهار القيم في التسمية»، فتظهر القيمة مكانه.", "p_en": "Press Ctrl+M to give a shape, a connector, the page, or the file names and values. draw.io shows the same data. Write %owner% in a label and turn on Show values in the label, and the label shows the value."},
            {"h_ar": "انقل النمط بالفرشاة", "h_en": "Paint a style onto other shapes", "p_ar": "انقر الفرشاة بجانب «النمط»، ثم انقر الشكل أو الموصل الذي تريد أن يأخذ نمط المحدد. وانقرها مرتين لتتابع حتى تضغط Esc. ويبقى نص كل شكل. والنمط الذي تنسخه بـ Ctrl+Shift+C يُلصق في نوافذ «رسوم» الأخرى أيضًا.", "p_en": "Click the brush beside Style, then click the shape or connector that should look like the selected one. Double-click the brush to go on until you press Esc. Each shape keeps its text. A style you copy with Ctrl+Shift+C can be pasted in other Rosoom windows too."},
            {"h_ar": "ابحث عن شكل في كل الصفحات", "h_en": "Find a shape on any page", "p_ar": "اضغط Ctrl+F واكتب كلمات من التسمية أو من البيانات. يبحث «رسوم» في كل الصفحات، وينقلك Enter إلى النتيجة ويحددها. وفي رسم Visio يبحث في نصوص الصفحات.", "p_en": "Press Ctrl+F and write a few words of a label or of the data. Rosoom searches all pages, and Enter goes to the result and selects it. In a Visio drawing it finds the text on the pages."},
        ],
        "fmt_h_ar": "ما يفتحه «رسوم» وما يحفظه",
        "fmt_h_en": "What Rosoom opens and saves",
        "supported": [
            ("الفتح", "Open", "ملفات draw.io بما فيها الملفات المضغوطة ومتعددة الصفحات.", "Rosoom opens draw.io files, including compressed files and diagrams with multiple pages."),
            ("العرض", "View", "يعرض «رسوم» ملفات PNG المُصدّرة من draw.io إذا كان المخطط مضمّنًا فيها، وملفات <bdi dir=\"ltr\">.vsdx</bdi> من Visio حتى 80 MB.", "The viewer opens PNG files exported from draw.io with the diagram embedded, and .vsdx files of Visio up to 80 MB."),
            ("الحفظ", "Save", "يحفظ جميع الصفحات في ملف .drawio على جهازك.", "Saves all diagram pages in a .drawio file."),
            ("التصدير", "Export", "يصدّر صفحة واحدة بصيغة SVG أو PNG.", "Exports one page as SVG or PNG."),
            ("الطباعة", "Printing", "اضغط Ctrl+P لتطبع هذه الصفحة أو كل الصفحات، أو لتحفظها بصيغة PDF.", "Press Ctrl+P to print this page or all pages, or to save them as a PDF."),
        ],
        "limits": [
            ("التصدير لصفحة واحدة", "Single-page export", "التصدير بصيغة SVG أو PNG يحفظ صفحة واحدة في كل مرة. للاحتفاظ بكل الصفحات احفظ بصيغة .drawio.", "Export saves one page at a time as SVG or PNG. Save as .drawio to keep all pages."),
            ("الإعدادات والدليل", "Settings and help", "يبدأ «رسوم» بلغة جهازك ومظهره، وتغيّرهما من الإعدادات. ويفتح F1 دليل الاستخدام حتى دون إنترنت.", "Rosoom starts in the language and theme of your computer, and you change both in Settings. F1 opens the user guide, even offline."),
            ("أبسط مما في Visio", "Simpler than in Visio", "تظهر التدرّجات المربّعة وبعض رؤوس الأسهم أبسط مما في Visio، ويظهر الظل المائل خلف الشكل مباشرة. ولا يظهر التعداد النقطي ولا المسافات البادئة، ولا صور EMF وWMF.", "Square gradients and some arrowheads look simpler than in Visio, and a shadow that leans shows straight behind the shape. Bullets, indents, and EMF or WMF pictures are not shown."),
            ("الأشكال الخاصة", "Specialized shape libraries", "يدعم التطبيق الأشكال القياسية في draw.io؛ قد تُبسّط بعض مكتبات الأشكال الخاصة عند الفتح.", "Rosoom supports standard draw.io shapes. Some third-party shapes may appear simplified."),
        ],
        "shortcuts": [
            ("R", "مستطيل", "Rectangle"),
            ("D", "مُعيّن قرار", "Diamond"),
            ("C", "توصيل", "Connect"),
            ("Ctrl+K", "بحث أو أمر سريع", "Find a command"),
            ("Ctrl+Z", "تراجع", "Undo"),
            ("Delete", "حذف المحدد", "Delete selected"),
        ],
        "faqs": [
            ("هل يحفظ «رسوم» كل صفحات المخطط؟", "Does Rosoom save every page in a multi-page diagram?", "نعم عند الحفظ بصيغة .drawio. أما التصدير إلى SVG أو PNG فيحفظ الصفحة الحالية فقط.", "Yes when saving as .drawio. SVG and PNG export one page at a time."),
            ("هل أستطيع فتح ملفاتي من draw.io؟", "Can I open files made in draw.io?", "نعم، يفتح التطبيق ملفات .drawio ذات الأشكال المدعومة محليًا على جهازك دون اتصال.", "Yes. Supported .drawio diagrams open locally offline."),
            ("هل أفقد تغييراتي إذا أغلقت النافذة قبل الحفظ؟", "What if I close the window without saving?", "يسألك «رسوم» أولًا: حفظ أو متابعة التحرير أو تجاهل التغييرات. وإذا اخترت الحفظ، فلا تُغلق النافذة إلا بعد نجاحه. وإن تعذّر الحفظ أو ألغيته، عدت إلى مخططك وفيه كل تغييراتك.", "Rosoom asks first: Save, Keep editing, or Discard changes. If you choose Save, the window closes only after the file is saved. If saving fails or you cancel it, you are back in your diagram with all your changes."),
            ("ماذا يحدث لعملي إذا انطفأ الجهاز قبل الحفظ؟", "What if the computer stops before I save?", "يحتفظ «رسوم» بنسخة مما لم تحفظه، وينشئها فورًا أيضًا عند إيقاف تشغيل الجهاز أو إعادة تشغيله أو تسجيل الخروج. وعند تشغيله في المرة التالية يعرضها عليك: استعادة أو لاحقًا أو حذف النسخة. ويبقى ملفك كما هو حتى تحفظ. وإذا انقطعت الكهرباء فجأة، فقد يضيع عمل الثواني الأخيرة.", "Rosoom keeps a copy of what is not saved, and makes one at once when you shut down, restart, or sign out. The next time you start it, it offers the copy: Restore, Later, or Delete the copy. Your file stays as it is until you save. After a power cut, the work of the last few seconds can be missing."),
            ("كيف أرسم مخطط قرار؟", "How do I draw a flowchart?", "اضغط R لإضافة مستطيل، وD لإضافة مُعيّن قرار، وC لتوصيلهما.", "Press R for a rectangle, D for a decision diamond, and C to connect them."),
        ],
    },
    {
        "key": "Wathaeq",
        "slug": "wathaeq",
        "cards_first": True,
        "title_ar": "وثائق — قارئ PDF عربي مع البحث والحجب النهائي",
        "title_en": "Wathaeq — PDF reader with Arabic search and redaction",
        "desc_ar": "قارئ PDF مجاني ومفتوح المصدر يبحث في النص العربي، ويدوّر الصفحات، ويضيف علامة مائية، ويحجب النص نهائيًا، دون اتصال. لأنظمة Windows وmacOS وLinux.",
        "desc_en": "Free, open-source PDF reader. Search Arabic text, rotate pages, add a watermark, and black out text for good, all offline. Windows, macOS, and Linux.",
        "h1_ar": "وثائق — اقرأ ملفات PDF وفهرسها بجانبها.",
        "h1_en": "Wathaeq — Read a PDF with its outline beside it.",
        "lead_ar": "ابحث في النص العربي داخل ملفات PDF، ودوّر الصفحات المائلة، وأضف علامة مائية إلى نسخة مسوّدة، واحفظ نسخة PDF مستقلة تبقي ملفك الأصلي كما هو.",
        "lead_en": "Search text inside PDFs, rotate sideways pages, add a text watermark to a review copy, and save a separate PDF while keeping your original untouched.",
        "facts": [
            ("بحث عربي داخل PDF", "Search inside PDFs"),
            ("يحفظ نسخة مستقلة تحمي الأصل", "Saves a separate copy"),
            ("مجاني ومفتوح المصدر (MPL-2.0)", "Free and open source (MPL-2.0)"),
            ("Windows · macOS · Linux", "Windows · macOS · Linux"),
        ],
        "hero_alt_ar": "تطبيق وثائق يعرض عقد توريد أجهزة مختبرية بصيغة PDF مع مخطط الأقسام وشريط البحث العربي وزر الصفحة البيضاء",
        "hero_alt_en": "Wathaeq displaying a recording equipment agreement with a page outline and pricing table",
        "hero_cap_ar": "عقد توريد وبجانبه فهرسه",
        "hero_cap_en": "Recording equipment agreement and its outline",
        "more_h_ar": "الملفات والفهرس والصفحات",
        "more_h_en": "Files, outlines, and pages",
        "cards": [
            {"h_ar": "أنشئ نسخة أصغر من الملف", "h_en": "Make a smaller copy of a file", "p_ar": "أرسل الملف بحجم أصغر أو وفّر المساحة. تُحفظ النسخة في ملف جديد تقل فيه دقة الصور ويبقى النص كما هو، إلا في الصفحات الممسوحة ضوئيًا لأن النص فيها جزء من الصورة. ويعرض «وثائق» الحجمين.", "p_en": "Send a smaller file, or save room. The copy is a new file: photos get less detail, and text stays as it is, except on scanned pages, where it is part of the picture. Wathaeq shows both sizes."},
            {"h_ar": "عُد إلى ملفاتك وتغييراتك", "h_en": "Get back to your files and changes", "p_ar": "عندما لا يكون أي ملف مفتوحًا، تجد آخر ملفاتك وتثبّت منها ما تحتاج إليه كثيرًا. ويجدها Ctrl+K أيضًا. وإذا توقف «وثائق» أو أُوقف تشغيل الجهاز قبل أن تحفظ، عرض عليك استعادة تغييراتك عند فتحه من جديد. ويبقى كل ذلك على جهازك.", "p_en": "With no file open, you see the files you opened last and can pin the ones you need often. Ctrl+K finds them too. If Wathaeq stops or the computer shuts down before you save, it offers to bring your changes back the next time you open it. All of this stays on your computer."},
            {"h_ar": "انتقل إلى الصفحة وعدّل الفهرس", "h_en": "Go to a page and change the outline", "p_ar": "اضغط Ctrl+G واكتب رقم الصفحة أو تسميتها، مثل iv، ويعيدك Alt مع السهم الأيسر إلى موضعك. وأضف عناوين إلى الفهرس، أو أعد تسميتها أو انقلها أو احذفها.", "p_en": "Press Ctrl+G and type the page number, or a page label such as iv. Alt and the left arrow take you back. Add titles to the outline, and rename, move, or delete them."},
            {"h_ar": "احفظ الملفات المرفقة داخل PDF", "h_en": "Save the files inside a PDF", "p_ar": "اضغط Ctrl+K وشغّل «الملفات المرفقة»، ثم احفظ واحدًا منها أو كلها. يسألك «وثائق» قبل حفظ ملف يمكن أن يشغّل شيئًا، ولا يفتح هذه الملفات أبدًا.", "p_en": "Press Ctrl+K and run Attached files, then save one of them or all. Wathaeq asks before it saves a file that can run something, and it never opens these files."},
            {"h_ar": "اقرأ الصفحات بقارئ الشاشة", "h_en": "Read pages with a screen reader", "p_ar": "يقرأ قارئ الشاشة الصفحة سطرًا سطرًا، وتصل إلى روابطها بمفتاح Tab. فُحص ذلك على Windows مع NVDA.", "p_en": "A screen reader reads the page line by line, and Tab takes you to its links. This was checked on Windows with NVDA."},
            {"h_ar": "احفظ النسخة بكلمة مرور", "h_en": "Save the copy with a password", "p_ar": "تُشفّر النسخة الجديدة بطريقة AES-256، ويبقى الملف الذي فتحته كما هو. ولا يحتفظ «وثائق» بكلمة المرور، فاحفظها في مكان آمن.", "p_en": "The new copy is encrypted with AES-256, and the file you opened stays as it was. Wathaeq does not keep the password, so store it somewhere safe."},
        ],
        "splits": [
            {
                "k_ar": "القراءة ولون الصفحة",
                "k_en": "Reading & page color",
                "h_ar": "كبّر الصفحة لتقرأ البنود والأسعار",
                "h_en": "Zoom in to read prices and terms",
                "p_ar": "في المظهر الداكن تُفتح الصفحات داكنة. وتعيدها إلى الأبيض بالمفاتيح Ctrl+Shift+9 أو <bdi dir=\"ltr\">⌘⇧9</bdi>. وللبحث في النص اضغط Ctrl+F.",
                "p_en": "In the dark theme, pages open on a dark page. Press Ctrl+Shift+9 or ⌘⇧9 to see them in white, and Ctrl+F to search the text.",
                "bullets": [
                    ("للصفحة الداكنة ثلاث درجات: رمادي وأزرق رمادي وبنّي دافئ. والصفحات ذات الخلفية الفاتحة تصبح داكنة أيضًا، ولا يتغير ملفك.", "Choose the shade of the dark page: Graphite, Slate, or Warm charcoal. Pages with a light background of their own turn dark too. Your file does not change."),
                    ("أدِر الصفحات الممسوحة بالعرض، وغيّر ترتيب الصفحات، واحذف الزائدة. وإذا كانت الصفحة المحذوفة خاصة، ففعّل «حفظ مضغوط» حتى لا يبقى محتواها في الملف. واختر ملفات PDF أو صورًا، عدة ملفات معًا، لتُدرج صفحاتها بينها.", "Rotate sideways scans, change the order of the pages, and delete extra ones. If a deleted page is private, turn on Compact save so that its content does not stay in the file. Choose PDFs or pictures, several at once, to insert them as pages."),
                    ("يعمل على جهازك دون رفع عقودك أو ملفاتك إلى الإنترنت.", "Runs locally on your device without uploading contracts."),
                ],
                "shot": "wathaeq-detail",
                "alt_ar": "بنود عقد توريد وجدول أسعاره في «وثائق» وبجانبه فهرس العقد",
                "alt_en": "Wathaeq showing the equipment, pricing and payment terms in a PDF agreement",
                "cap_ar": "بنود العقد وأسعاره",
                "cap_en": "Equipment and payment terms",
                "cap_tag": "Wathaeq · 153% zoom",
            },
            {
                "k_ar": "نص جديد على الصفحة",
                "k_en": "New text on a page",
                "h_ar": "اكتب سطرًا على صفحة PDF",
                "h_en": "Type a line on a PDF page",
                "p_ar": "أضف تاريخًا أو عبارة إلى الصفحة نفسها، حتى لو لم يكن في النموذج حقول. انقر على «كتابة نص»، ثم على الموضع الذي يبدأ منه، واكتب.",
                "p_en": "Add a date or a remark on the page itself, even on a form without fields. Click Type text, click where it begins, and type.",
                "bullets": [
                    ("اختر اللون والحجم، ثم اسحب النص إلى مكانه.", "Choose the color and size, then drag the text into place."),
                    ("تُكتب العربية من اليمين.", "Arabic is written from the right."),
                    ("انقر عليه مرتين لتعدّل كلماته، حتى بعد حفظ الملف وفتحه من جديد.", "Double-click it to change the words, also after you save the file and open it again."),
                ],
                "shot": "wathaeq-text",
                "arabic_claim": False,
                "alt_ar": "عقد توريد في «وثائق» وعبارة «دُفع كاملًا في 24 ديسمبر» مكتوبة بالأزرق في خانة توقيع المورّد",
                "alt_en": "An equipment agreement in Wathaeq with Paid in full, 24 December typed in blue in the supplier signature box",
                "cap_ar": "عبارة مكتوبة على صفحة العقد",
                "cap_en": "A line typed on the agreement",
                "cap_tag": "Wathaeq · 117% zoom",
            },
            {
                "k_ar": "نسختان من ملف واحد",
                "k_en": "Two versions of a file",
                "h_ar": "قارن نسختين من عقد",
                "h_en": "Compare two versions of a contract",
                "p_ar": "افتح النسخة الجديدة وقارنها بالقديمة. تظهر الكلمات المضافة بالأخضر، والمحذوفة بالأحمر، والمتغيّرة بالبرتقالي، وبجانبها قائمة بالتغييرات وصفحاتها.",
                "p_en": "Open the new version and compare it with the old one. Added words are green, removed words red, and changed words orange. A list names each change and its page.",
                "bullets": [
                    ("ينقلك السهمان إلى أعلى وأسفل من تغيير إلى آخر، ويتحرك الملفان معًا.", "The up and down arrow keys take you from change to change, and both files move along."),
                    ("في الصفحات التي لم تتغير كلماتها تُقارن الصور والرسوم أيضًا.", "On pages where no word changed, pictures and drawings are compared too."),
                    ("لا تُقارن الصفحات الممسوحة ضوئيًا بعد، إلا إذا كان المسح نفسه تمامًا في الملفين. ويخبرك «وثائق» إذا لم يُقارن شيء ما.", "Scanned pages are not compared yet, unless both files have exactly the same scan. Wathaeq tells you when something was not compared."),
                ],
                "shot": "wathaeq-compare",
                "arabic_claim": False,
                "alt_ar": "نسختان من عقد صيانة في «وثائق»، القديمة والجديدة، والتغييرات محددة فيهما وبجانبهما قائمة بها",
                "alt_en": "The old and the new version of a maintenance agreement side by side in Wathaeq, with the changes marked and listed",
                "cap_ar": "عقد صيانة قبل التعديل وبعده",
                "cap_en": "A maintenance agreement before and after its changes",
                "cap_tag": "Wathaeq · PDF",
            },
            {
                "k_ar": "قبل المشاركة",
                "k_en": "Before you share",
                "h_ar": "احجب ما لا تريد مشاركته نهائيًا",
                "h_en": "Black out parts of a PDF for good",
                "p_ar": "حدّد الكلمات أو الصور أو المساحات، فيحفظ «وثائق» نسخة جديدة حُذفت منها، لا مغطاة فقط. ويبقى الملف الذي فتحته كما هو.",
                "p_en": "Mark words, pictures, or areas. Wathaeq saves a copy in which they are removed, not just covered. The file you opened stays as it is.",
                "bullets": [
                    ("اضغط Ctrl+K وشغّل «حجب نهائي»، ثم اسحب فوق ما تريد حذفه.", "Press Ctrl+K, run Black out for good, and drag over what has to go."),
                    ("ابحث عن اسم وحدّد كل نتائج البحث بنقرة واحدة، فيذكر «وثائق» الصفحات التي لم يتأكد منها. وقد يفوته اسم مع ذلك، فراجع الصفحات كلها قبل إنشاء الملف.", "Search for a name and mark every search result with one click. Wathaeq then names the pages it is not sure about. It can still miss a name, so look through every page before you make the file."),
                    ("راجع الملف الجديد قبل مشاركته، وأرسله بدل الملف الأول.", "Look through the new file before you share it, and send that one, not the first."),
                    ("على الصفحة الداكنة تظهر المربعات السوداء بلون أفتح لتراها، وهي سوداء في الملف.", "On a dark page the black boxes look lighter so that you can see them. In the file they are black."),
                ],
                "shot": "wathaeq-blackout",
                "w": 1120,
                "h": 350,
                "arabic_claim": False,
                "alt_ar": "أعلى نسخة محفوظة من عقد في «وثائق» وفيه كلمتان محجوبتان",
                "alt_en": "The top of a saved agreement in Wathaeq with two words blacked out",
                "cap_ar": "كلمتان محجوبتان في النسخة المحفوظة",
                "cap_en": "Two words blacked out in the saved copy",
                "cap_tag": "Wathaeq · 153% zoom",
            },
        ],
        "fmt_h_ar": "ما يفتحه «وثائق» وما يحفظه",
        "fmt_h_en": "What Wathaeq opens and saves",
        "supported": [
            ("الفتح", "Open", "ملفات PDF على جهازك دون اتصال.", "Local PDF files offline."),
            ("الحفظ", "Save", "يكتب نسخة PDF مستقلة بعد التنظيم أو التدوير أو الحجب أو إضافة علامة مائية.", "Writes a separate PDF copy after organizing, rotating, watermarking, or blacking out."),
            ("الطباعة", "Printing", "اضغط Ctrl+P لترى الصفحات قبل طباعتها أو حفظها بصيغة PDF. واجمع حتى 16 صفحة على وجه الورقة، أو اطبع كتيّبًا، ويُجلَّد المستند العربي ذو النص من اليمين.", "Press Ctrl+P to see the pages before you print them or save them as a PDF. Put up to 16 pages on one side of the paper, or print a booklet. An Arabic document with text is bound on the right."),
            ("البحث", "Search", "بحث بالعربية والإنجليزية داخل النص القابل للتحديد.", "Arabic and English search across selectable text."),
        ],
        "limits": [
            ("الصفحات الخاصة", "Private pages", "إذا حذفت صفحات خاصة، ففعّل «حفظ مضغوط»، وإلا فقد يبقى محتواها في الملف. وإذا أنشأت بإصدار أقدم من 0.1.53 ملفًا بعد حذف صفحات أو استخراجها أو تقسيمها أو إدراجها أو دمجها، فقد تكون فيه صور وقيم حقول مخفية من صفحات أخرى. أنشئه من جديد من الملف الأصلي.", "When you delete private pages, turn on Compact save. Otherwise their content can stay in the file. A file that you made with a version before 0.1.53 by deleting, extracting, splitting, inserting, or merging pages can hold hidden pictures and form values of other pages. Make it again from the original."),
            ("الاقتصاص لا يحذف", "Cropping is not redaction", "الاقتصاص يخفي الهوامش ولا يحذف النص من داخل الملف، فلا تستخدمه لإخفاء معلومات حساسة. لحذفها استخدم «حجب نهائي».", "Cropping hides margins and leaves the text in the file. To remove sensitive text, use Black out for good."),
            ("النص الموجود في الملف", "Text already in the file", "تكتب نصًا جديدًا فوق الصفحة، أما النص الموجود فيها أصلًا فلا يمكنك تعديله.", "You can type new text on a page, but you cannot change the text that was already there."),
            ("ما لا تشمله المقارنة", "Left out of a comparison", "عند مقارنة ملفين لا تُقارن التعليقات ونصوص الملاحظات وعناوين الروابط، ولا ما في حقول النماذج ولا يظهر على الصفحة.", "Comparing two files leaves out comments, the text of notes, the addresses of links, and what is in form fields but not shown."),
            ("الصفحات المصوّرة", "Scanned pages", "لا يجري التطبيق تعرّفًا ضوئيًا (OCR) على الصفحات المصوّرة بالكامل.", "Image-only scans without selectable text are not searchable."),
        ],
        "shortcuts": [
            ("Ctrl+F", "بحث في المستند", "Find"),
            ("Ctrl+Shift+9", "تبديل الصفحة الداكنة والبيضاء (<bdi dir=\"ltr\">⌘⇧9</bdi>)", "Toggle dark/white pages (⌘⇧9)"),
            ("Ctrl+G", "الانتقال إلى صفحة", "Go to a page"),
            ("Ctrl++", "تكبير", "Zoom in"),
            ("Ctrl+-", "تصغير", "Zoom out"),
            ("Ctrl+K", "بحث أو أمر سريع", "Find a command"),
        ],
        "faqs": [
            ("هل يحذف الاقتصاص النص خارج الإطار؟", "Does cropping delete hidden text?", "لا، الاقتصاص يخفي الباقي عن العرض فقط ولا يحذفه من ملف PDF، فلا تعتمد عليه لإخفاء بيانات سرّية. لحذفها من نسخة جديدة استخدم «حجب نهائي».", "No. Cropping only hides content from view. To remove sensitive information from a copy, use Black out for good."),
            ("هل يكتب «وثائق» فوق ملف PDF الأصلي؟", "Does Wathaeq overwrite my original PDF?", "لا، يحفظ نسخة PDF مستقلة حتى يبقى ملفك الأصلي كما هو.", "No. It saves a separate PDF copy so your original stays intact."),
            ("هل أفقد تغييراتي إذا أغلقت النافذة قبل الحفظ؟", "What if I close the window without saving?", "يسألك «وثائق» أولًا: حفظ أو متابعة التحرير أو تجاهل التغييرات. وإذا اخترت الحفظ، فلا تُغلق النافذة إلا بعد نجاحه. وإن تعذّر الحفظ أو ألغيته، عدت إلى مستندك وفيه كل تغييراتك.", "Wathaeq asks first: Save, Keep editing, or Discard changes. If you choose Save, the window closes only after the file is saved. If saving fails or you cancel it, you are back in your document with all your changes."),
            ("لماذا لا يجد البحث كلمات في ملف ممسوح ضوئيًا؟", "Why doesn't search match text in a scanned PDF?", "يعمل البحث على النص القابل للتحديد داخل الملف فقط، ولا يجري تعرّفًا ضوئيًا على الصور.", "Search matches selectable text layers; scanned images have no text layer."),
        ],
    },
    {
        "key": "Bareed",
        "slug": "bareed",
        "cards_first": True,
        "title_ar": "بريد — تطبيق بريد وتقويم لحسابات Gmail وOutlook وIMAP",
        "title_en": "Bareed — Desktop mail and calendar for Outlook, Gmail, IMAP",
        "desc_ar": "تطبيق بريد وتقويم مجاني لسطح المكتب يحفظ رسائلك مشفّرة على جهازك. يدعم Outlook.com وMicrosoft 365 وGmail وProton وIMAP، بالعربية والإنجليزية.",
        "desc_en": "Free desktop mail and calendar app that keeps your mail encrypted on your device. For Outlook.com, Microsoft 365, Gmail, Proton, and IMAP.",
        "h1_ar": "بريد — بريدك وتقويمك وقواعدك على جهازك.",
        "h1_en": "Bareed — Your mail, calendar, and rules on your device.",
        "lead_ar": "تطبيق بريد وتقويم لسطح المكتب يحفظ رسائلك مشفّرة على جهازك. يدعم Outlook.com وMicrosoft 365 وGmail وProton وأي صندوق بريد IMAP، بالعربية والإنجليزية.",
        "lead_en": "A desktop mail and calendar app that keeps your mail encrypted on your device. Works with Outlook.com, Microsoft 365, Gmail, Proton, and any IMAP mailbox in Arabic and English.",
        "facts": [
            ("رسائلك مشفّرة على جهازك", "Encrypted local mail cache"),
            ("Outlook وGmail وProton وIMAP", "Outlook, Gmail, Proton & IMAP"),
            ("تقويم هجري وقواعد محلية", "Hijri calendar & local rules"),
            ("Windows · macOS · Linux", "Windows · macOS · Linux"),
        ],
        "hero_h": 803,
        "hero_alt_ar": "تطبيق بريد يعرض البريد الوارد وقائمة المجلدات وجزء القراءة",
        "hero_alt_en": "Bareed showing Focused inbox, folder pane, and reading pane",
        "hero_cap_ar": "البريد الوارد وجزء القراءة في «بريد»",
        "hero_cap_en": "Focused inbox and reading pane in Bareed",
        "more_h_ar": "البريد والتقويم والقواعد المحلية",
        "more_h_en": "Mail, calendar, and local rules",
        "cards": [
            {"h_ar": "قواعد محلية بأحرف البدل", "h_en": "Automate your inbox with local rules", "p_ar": "افرز الرسائل بأنماط مثل *reservation* أو invoice-??.pdf، أو طابق المرسِل والمستلم والفئة لنقلها تلقائيًا.", "p_en": "File mail with wildcards like *reservation* or invoice-??.pdf, or match senders, recipients, and categories."},
            {"h_ar": "تقويم بخمس طرق عرض وتاريخ هجري", "h_en": "Five calendar views with Hijri dates", "p_ar": "اليوم وأسبوع العمل والأسبوع والشهر وجدول الأعمال، مع خيار تقويم أم القرى والمناوبات التي تتجاوز منتصف الليل.", "p_en": "Day, Work week, Week, Month, and Agenda views, optional Umm al-Qura dates, and shifts crossing midnight."},
            {"h_ar": "توقيع للرسائل الجديدة وآخر للردود", "h_en": "One signature for new mail, another for replies", "p_ar": "أنشئ عدة توقيعات لكل حساب بتنسيق وصور، وغيّر التوقيع أو أزله أثناء كتابة الرسالة.", "p_en": "Keep several signatures for each account, with formatting and pictures, and change or remove one while you write."},
            {"h_ar": "أجب عن الدعوات وادعُ غيرك", "h_en": "Answer invitations and invite people", "p_ar": "اقبل الدعوة أو ارفضها أو اقترح وقتًا آخر من Gmail وIMAP وProton أيضًا. وترى فوق الرسالة الوقت عندك وعند المنظّم، وما في تقويمك عندئذ. وادعُ غيرك إلى اجتماعاتك، فتُحسب إجاباتهم في الموعد.", "p_en": "Accept, decline, or propose another time, from Gmail, IMAP, and Proton too. Above the message you see the time where you are and where the organizer is, and what else is in your calendar then. Invite people to your own meetings, and their answers are counted on the event."},
            {"h_ar": "ابحث داخل المرفقات", "h_en": "Search inside attachments", "p_ar": "يجد البحث الكلمات داخل ملفات Word وExcel وPowerPoint وPDF وغيرها، ويعرض اسم الملف والكلمات المحيطة بها. تُقرأ الملفات على جهازك، ويُحفظ نصها مشفّرًا مع بريدك. ولا تُقرأ الصور ولا الصفحات الممسوحة ضوئيًا.", "p_en": "Search finds words in Word, Excel, PowerPoint, PDF, and other files, and shows the file name and the words around the match. The files are read on your computer, and their text is stored encrypted with your mail. Pictures and scanned pages are not read."},
            {"h_ar": "لا تفقد مسودتك عند إيقاف التشغيل", "h_en": "Shut down without losing a draft", "p_ar": "عند إيقاف تشغيل الجهاز أو إعادة تشغيله أو تسجيل الخروج، يحفظ «بريد» مسوداتك المفتوحة في «المسودات» فورًا. ويحفظها أيضًا أثناء الكتابة. ولا يشمل ذلك ملفًا ما زال يُرفق.", "p_en": "When you shut down, restart, or sign out, Bareed saves your open drafts in Drafts at once. It also saves them while you type. A file that is still being attached is not included."},
        ],
        "splits": [
            {
                "k_ar": "البريد الوارد والخصوصية",
                "k_en": "Inbox & privacy",
                "h_ar": "المركَّز والتنظيف والتأجيل وحماية ذكية من الصور والانتحال",
                "h_en": "Focused inbox, Sweep, Snooze, and evidence-based picture privacy",
                "p_ar": "يعرض «بريد» رسائلك اليومية كما أُرسلت، ولا يحجب الصور إلا عند وجود سبب واضح (بريد عشوائي، مرسِل محظور، فشل التحقق من المرسِل، أو انتحال رابط)، مع خيار «السؤال قبل تنزيل الصور».",
                "p_en": "Bareed shows everyday mail as sent and holds pictures back on real evidence—junk, blocked sender, failed sender checks, or spoofing—or whenever you turn on Ask before downloading pictures.",
                "bullets": [
                    ("تبويبا «المركَّز» و«أخرى»، وتنظيف رسائل المرسِل، وتثبيت المهم، وتأجيل الرسائل.", "Focused and Other tabs, Sweep, Pin, Flag, Snooze, and Undo recent moves."),
                    ("حدّد متى يطلب «بريد» إذنك قبل تنزيل الصور.", "Choose when Bareed asks before downloading pictures."),
                    ("للتفاصيل الكاملة وجولة التقويم والقواعد زر bareed.hamzalabs.dev.", "Visit bareed.hamzalabs.dev for the full tour of calendar, rules, and sender checks."),
                ],
                "shot": "bareed-detail",
                "h": 800,
                "alt_ar": "لقطة مقرّبة لقائمة المركَّز وجزء القراءة في تطبيق بريد",
                "alt_en": "Close-up of the Focused inbox list and reading pane in Bareed",
                "cap_ar": "قائمة «المركَّز» وجزء القراءة المقرّبان في «بريد»",
                "cap_en": "Close-up of the Focused inbox list and reading pane in Bareed",
                "cap_tag": "Bareed · Detail",
            },
        ],
        "fmt_h_ar": "الحسابات المدعومة وما يلزم معرفته",
        "fmt_h_en": "Supported accounts and what to know",
        "supported": [
            ("الحسابات", "Accounts", "Outlook.com وMicrosoft 365 وGmail وProton وأي صندوق IMAP/SMTP.", "Outlook.com, Microsoft 365, Gmail, Proton, and any IMAP/SMTP mailbox."),
            ("الأرشفة في Gmail", "Archiving in Gmail", "تنتقل الرسائل المؤرشفة إلى All Mail كما في Gmail نفسه.", "Archived mail goes to All Mail, as in Gmail itself."),
            ("البحث دون اتصال", "Offline search", "ابحث في البريد المحفوظ ومرفقاته وشغّل القواعد دون اتصال.", "Search cached messages and their attachments, and run local rules offline."),
            ("المرفقات", "Attachments", "المستندات والصور تُفتح كالمعتاد؛ البرامج وملفات الماكرو تُحفظ فقط ولا تُشغَّل مباشرة.", "Documents and photos open normally; executables and macro files can only be saved."),
        ],
        "limits": [
            ("المزامنة والإرسال", "Syncing & sending", "يتطلب جلب الرسائل الجديدة وإرسال البريد اتصالًا بالإنترنت مع مزوّد بريدك.", "Fetching new messages and sending mail require an internet connection."),
            ("مواعيد Gmail وIMAP وProton", "Meetings in Gmail, IMAP, and Proton", "يُحفظ الموعد الذي تجيب عن دعوته في تقويم على جهازك، ولا يظهر في تقويمك على الويب.", "A meeting you answer is kept in a calendar on this computer. It does not appear in your calendar on the web."),
            ("Proton المباشر", "Direct Proton sign-in", "تسجيل الدخول المباشر إلى Proton دون Bridge ما زال معاينة، ويبقى Proton Mail Bridge مدعومًا.", "Direct Proton sign-in without Bridge is a preview; Proton Mail Bridge continues to work."),
        ],
        "shortcuts": [
            ("Ctrl+R", "رد", "Reply"),
            ("Ctrl+Shift+R", "رد على الكل", "Reply all"),
            ("Ctrl+F", "إعادة توجيه", "Forward"),
            ("Ctrl+Enter", "إرسال", "Send"),
            ("Ctrl+E", "البحث في البريد", "Search mail"),
            ("Ctrl+Z", "تراجع", "Undo"),
        ],
        "faqs": [
            ("هل يعمل «بريد» في وضع الطيران؟", "Does Bareed work in airplane mode?", "نعم لقراءة رسائلك المحفوظة والبحث فيها وتشغيل القواعد المحلية؛ أما جلب الرسائل الجديدة وإرسالها فيتطلب اتصالًا.", "Yes for reading, searching, and organizing cached mail. Syncing and sending require a connection."),
            ("هل أحتاج إلى Proton Mail Bridge؟", "Do I need Proton Mail Bridge?", "يمكنك تسجيل الدخول مباشرة (معاينة) أو الاستمرار باستخدام Proton Mail Bridge.", "You can sign in directly (preview) or keep using Proton Mail Bridge."),
            ("أين أجد الجولة الكاملة لمزايا «بريد»؟", "Where is the full Bareed website?", "على bareed.hamzalabs.dev مع تفاصيل التقويم والقواعد وفحوصات الأمان.", "Visit bareed.hamzalabs.dev for the full breakdown of calendar, rules, and security checks."),
        ],
    },
]


def render_app_page_html(cfg: dict, dl: dict, ctx: RouteCtx) -> str:
    tr = ctx.tr
    slug = cfg["slug"]
    key = cfg["key"]
    a = APPS_BY_SLUG[slug]
    tag = dl["apps"][key]["tag"]
    win_url = dl["apps"][key]["files"]["windows"]["url"]
    win_mb = mb_str(dl["apps"][key]["files"]["windows"]["bytes"])

    splits_html = []
    splits = [] if slug == "bareed" else cfg["splits"]
    if slug == "bareed" and (IMG_SRC / "bareed-calendar-ar-dark@2x.webp").is_file():
        # The four whole-window captures replace the legacy inbox and its crop together.
        splits = [
            {
                "shot": "bareed-calendar", "cap_tag": "Bareed · Calendar",
                "k_ar": "التقويم", "k_en": "Calendar",
                "h_ar": "راجع مواعيد الأسبوع", "h_en": "Review the week’s appointments",
                "p_ar": "اعرض مواعيد العمل في أسبوع كامل أو اقتصر على أيام الدوام.",
                "p_en": "Switch between a full week and the work week to see appointments across days.",
                "bullets": [("انتقل إلى عرض اليوم للاطلاع على مواعيده.", "Use Day view to focus on one day.")],
                "alt_ar": "تقويم بريد في عرض الأسبوع", "alt_en": "Bareed calendar in Week view",
                "cap_ar": "مواعيد الأسبوع", "cap_en": "Week view",
            },
            {
                "shot": "bareed-rules", "cap_tag": "Bareed · Rules",
                "k_ar": "القواعد", "k_en": "Rules",
                "h_ar": "افرز البريد حسب المرسِل", "h_en": "Sort incoming mail by sender",
                "p_ar": "اختر المرسِل وحدّد المجلد الذي تنتقل إليه رسائله.",
                "p_en": "Choose a sender and the folder that should receive matching messages.",
                "bullets": [("أضف شرطًا لمطابقة موضوع الرسالة.", "Add a condition to match the subject line.")],
                "alt_ar": "نافذة القواعد في بريد", "alt_en": "Mail rules in Bareed",
                "cap_ar": "شروط القاعدة وإجراءاتها", "cap_en": "Rule conditions and actions",
            },
            {
                "shot": "bareed-compose", "cap_tag": "Bareed · Compose", "arabic_claim": True,
                "k_ar": "كتابة الرسائل", "k_en": "Compose",
                "h_ar": "اكتب بالعربية والإنجليزية في رسالة واحدة", "h_en": "Write in Arabic and English in one message",
                "p_ar": "افتح المسودة في نافذة مستقلة لتراجع النصين معًا.",
                "p_en": "Open a draft in a separate window to review both versions together.",
                "bullets": [("أبقِ البريد الوارد ظاهرًا أثناء الكتابة.", "Keep the inbox in view as you write.")],
                "alt_ar": "مسودة رسالة بالعربية والإنجليزية في بريد", "alt_en": "Arabic and English paragraphs in a Bareed draft",
                "cap_ar": "مسودة ثنائية اللغة", "cap_en": "Bilingual draft",
            },
        ]
    for idx, sp in enumerate(splits):
        band = "section-band" if idx % 2 == 0 else "section-base"
        flip = " flip" if idx % 2 == 1 else ""
        bullets = "".join(f"<li>{tr(b_ar, b_en)}</li>" for b_ar, b_en in sp["bullets"])
        w = sp.get("w", 1280)
        h = sp.get("h", 800)
        splits_html.append(
            f"""
    <section class="section {band}"{' id="features"' if idx == 0 and not cfg.get('cards_first') else ''}{' data-arabic-claim="true"' if sp.get('arabic_claim') else ''}>
      <div class="container feature-split{flip}">
        <div class="feat-copy">
          <span class="section-kicker">{tr(sp['k_ar'], sp['k_en'])}</span>
          <h2>{tr(sp['h_ar'], sp['h_en'])}</h2>
          <p>{tr(sp['p_ar'], sp['p_en'])}</p>
          <ul class="feat-list">{bullets}</ul>
        </div>
        <figure {frame_closeup_attrs(sp['shot'], "shot-frame feat-media")}>
          {img_tag(ctx, sp['shot'], sp['alt_ar'], sp['alt_en'], lazy=True, slot="split", force_ar=bool(sp.get('arabic_claim')))}
          <figcaption>
            <span>{tr(sp['cap_ar'], sp['cap_en'])}</span>
            <span class="mono">{sp['cap_tag']}</span>
          </figcaption>
        </figure>
      </div>
    </section>"""
        )

    cards_band = "section-band" if len(splits) % 2 == 0 else "section-base"
    card_cols = "cards-2" if len(cfg["cards"]) in (2, 4) else "cards-3"
    feat_cards_html = "".join(
        f"""<article class="info-card">
          <span class="info-card-num">0{num}</span>
          <h3>{tr(c['h_ar'], c['h_en'])}</h3>
          <p>{tr(c['p_ar'], c['p_en'])}</p>
        </article>"""
        for num, c in enumerate(cfg["cards"], start=1)
    )
    cards_section = f"""
    <section class="section {cards_band}"{' id="features"' if cfg.get('cards_first') or not splits else ''}>
      <div class="container">
        <div class="section-head">
          <span class="section-kicker">{tr("ماذا تفعل في " + a['ar'], "What you can do in " + a['en'], False)}</span>
          <h2>{tr(cfg['more_h_ar'], cfg['more_h_en'])}</h2>
        </div>
        <div class="{card_cols}">
          {feat_cards_html}
        </div>
      </div>
    </section>"""

    features_block = (cards_section + "".join(splits_html)) if cfg.get("cards_first") else ("".join(splits_html) + cards_section)
    sup_rows = "".join(f'<div class="spec-row"><dt>{tr(k_ar, k_en)}</dt><dd>{tr(v_ar, v_en)}</dd></div>' for k_ar, k_en, v_ar, v_en in cfg["supported"])
    lim_rows = "".join(f'<div class="spec-row"><dt>{tr(k_ar, k_en)}</dt><dd>{tr(v_ar, v_en)}</dd></div>' for k_ar, k_en, v_ar, v_en in cfg["limits"])
    keys_html = "".join(f'<div class="key-card"><span>{tr(ar_l, en_l)}</span><kbd>{k}</kbd></div>' for k, ar_l, en_l in cfg["shortcuts"])
    faqs_html = "".join(
        f"""<details class="faq-item"{' open' if idx == 0 else ''}>
          <summary>{tr(q_ar, q_en)}</summary>
          <div class="faq-body">{tr(a_ar, a_en)}</div>
        </details>"""
        for idx, (q_ar, q_en, a_ar, a_en) in enumerate(cfg["faqs"])
    )

    bareed_ext = ctx.bareed_href
    bareed_attr = "" if ctx.fixed_lang else " data-bareed-site"
    extra_cta = (
        f'<a class="btn btn-secondary" href="{bareed_ext}"{bareed_attr} rel="noopener noreferrer">{tr("زيارة bareed.hamzalabs.dev", "Visit bareed.hamzalabs.dev")}</a>'
        if slug == "bareed"
        else f'<a class="btn btn-secondary" href="#download">{tr("كل الأنظمة", "All systems", False)}</a>'
    )
    hero_facts = "".join(f"<li>{tr(ar_f, en_f)}</li>" for ar_f, en_f in cfg["facts"])

    show_picture = slug != "bareed" or bool(splits)
    hero_picture = f"""
        <figure {frame_closeup_attrs(slug)}>
          {img_tag(ctx, slug, cfg['hero_alt_ar'], cfg['hero_alt_en'], lazy=False, slot="hero", force_ar=bool(cfg.get('hero_arabic_claim')))}
          <figcaption>
            <span>{tr(cfg['hero_cap_ar'], cfg['hero_cap_en'])}</span>
            <span class="mono"><bdi dir="ltr">{key} {tag}</bdi></span>
          </figcaption>
        </figure>""" if show_picture else ""
    hero_layout = "hero-grid app-hero-grid" if show_picture else "text-only-hero"
    main_html = f"""
    <section class="hero"{' data-arabic-claim="true"' if cfg.get('hero_arabic_claim') else ''}>
      <div class="container {hero_layout}">
        <div>
          <div class="app-hero-top">
            {icon3d_tag(ctx, slug, "app-hero-3d", "(max-width: 640px) 88px, 104px", alt="", lazy=False)}
            <div class="eyebrow">
              {tr(f"{a['ar_role']} في حزمة «مكتب» · {tag}", f"{a['en_role']} in Maktab · {tag}")}
            </div>
          </div>
          <h1>{tr(cfg['h1_ar'], cfg['h1_en'])}</h1>
          <p class="hero-lead">{tr(cfg['lead_ar'], cfg['lead_en'])}</p>
          <div class="hero-ctas">
            <a class="btn btn-primary btn-dl" id="app-primary-dl" data-app-key="{key}" href="{win_url}">{tr(f'<span class="btn-label">تنزيل {a["ar"]} لنظام Windows</span> <span class="btn-size">({win_mb}\u00a0ميجابايت)</span>', f'<span class="btn-label">Download {a["en"]} for Windows</span> <span class="btn-size">({win_mb}\u00a0MB)</span>')}</a>
            {extra_cta}
          </div>
          <ul class="hero-facts">{hero_facts}</ul>
        </div>

{hero_picture}
      </div>
    </section>

    {features_block}

    <section class="section section-band" id="formats">
      <div class="container">
        <div class="section-head">
          <span class="section-kicker">{tr("الصيغ والملفات", "Files & formats", False)}</span>
          <h2>{tr(cfg['fmt_h_ar'], cfg['fmt_h_en'])}</h2>
        </div>
        <div class="spec-grid">
          <div class="spec-card supported">
            <h3>{tr("ما يمكنك فتحه وحفظه", "What you can open and save", False)}</h3>
            <dl class="spec-dl">{sup_rows}</dl>
          </div>
          <div class="spec-card limits">
            <h3>{tr("أمور يحسن معرفتها", "Good to know", False)}</h3>
            <dl class="spec-dl">{lim_rows}</dl>
          </div>
        </div>
      </div>
    </section>

    <section class="section section-base" id="shortcuts">
      <div class="container">
        <div class="section-head">
          <span class="section-kicker">{tr("لوحة المفاتيح", "Keyboard shortcuts", False)}</span>
          <h2>{tr("اختصارات " + a['ar'], a['en'] + " shortcuts", False)}</h2>
        </div>
        <div class="keys-grid">{keys_html}</div>
      </div>
    </section>

    {render_measurements(ctx, key)}
    {render_app_downloads(ctx, key, dl)}

    <section class="section section-band" id="faq">
      <div class="container">
        <div class="section-head">
          <span class="section-kicker">{tr("أسئلة حول " + a['ar'], a['en'] + " questions", False)}</span>
          <h2>{tr("إجابات مباشرة", "Direct answers", False)}</h2>
        </div>
        <div class="faq-list">{faqs_html}</div>
      </div>
    </section>

    {render_siblings(ctx, slug, dl)}"""

    hero_meta = build_shot_meta().get(slug, {"w1": 1280, "w2": None})
    hero_lang = "ar" if cfg.get("hero_arabic_claim") else (ctx.fixed_lang or "ar")
    hero_src1_dark = f"{ctx.prefix}img/{slug}-{hero_lang}-dark.webp"
    hero_srcset_dark = f"{hero_src1_dark} {hero_meta['w1']}w, {ctx.prefix}img/{slug}-{hero_lang}-dark@2x.webp {hero_meta['w2']}w" if hero_meta.get("w2") else f"{hero_src1_dark} {hero_meta['w1']}w"
    hero_src1_light = f"{ctx.prefix}img/{slug}-{hero_lang}-light.webp"
    hero_srcset_light = f"{hero_src1_light} {hero_meta['w1']}w, {ctx.prefix}img/{slug}-{hero_lang}-light@2x.webp {hero_meta['w2']}w" if hero_meta.get("w2") else f"{hero_src1_light} {hero_meta['w1']}w"
    hero_sizes = shot_sizes_attr(slug, "hero")
    preload = (
        f'<link rel="preload" as="image" media="(prefers-color-scheme: light)" href="{hero_src1_light}" imagesrcset="{hero_srcset_light}" imagesizes="{hero_sizes}" />\n  '
        f'<link rel="preload" as="image" media="not (prefers-color-scheme: light)" href="{hero_src1_dark}" imagesrcset="{hero_srcset_dark}" imagesizes="{hero_sizes}" />'
    )
    lang = ctx.fixed_lang or "ar"
    og_file = f"og-{slug}-{lang}.png"
    graph = [] if ctx.preview else [
        seo.application(a, lang, dl["apps"][key], cfg["desc_" + lang]),
        seo.breadcrumbs([("مكتب" if lang == "ar" else "Maktab", ctx.suite_url), (a[lang], seo.urls(ctx)[lang])]),
        seo.questions(main_html),
    ]
    return wrap_html(ctx, f"app-{slug}", cfg["title_ar"], cfg["title_en"], cfg["desc_ar"], cfg["desc_en"], slug, main_html, og_image=og_file, preload_html=preload if show_picture else "", graph=graph)


def suite_crumbs(ctx: RouteCtx, ar: str, en: str) -> dict:
    home, name = ("Maktab", en) if ctx.fixed_lang == "en" else ("مكتب", ar)
    return seo.breadcrumbs([(home, ctx.suite_url), (name, ctx.suite_url + ctx.path)])


def render_missing_html(lang: str) -> str:
    ctx = suite_ctx("404", lang)
    tr = ctx.tr
    main_html = f"""
    <section class="hero">
      <div class="container hero-single">
        <h1>{tr("هذه الصفحة غير موجودة", "This page does not exist", False)}</h1>
        <p class="hero-lead">{tr("ربما تغيّر عنوانها. ابدأ من إحدى هذه الصفحات.", "Its address may have changed. Start from one of these pages.", False)}</p>
        <div class="hero-ctas">
          <a class="btn btn-primary" href="{ctx.home_href}">{tr("الرئيسية", "Home", False)}</a>
          <a class="btn btn-secondary" href="{ctx.downloads_href}">{tr("التنزيل", "Downloads", False)}</a>
          <a class="btn btn-secondary" href="{ctx.help_href}">{tr("المساعدة", "Help", False)}</a>
        </div>
      </div>
    </section>"""
    return wrap_html(
        ctx, "page-404", "هذه الصفحة غير موجودة — مكتب", "This page does not exist — Maktab",
        "ربما تغيّر عنوان الصفحة.", "The address of the page may have changed.", "maktab", main_html,
    )


def render_home_html(dl: dict, lang: str = "ar", preview: bool = False) -> str:
    ctx = suite_ctx("index", lang, preview)
    tr = ctx.tr
    en = lang == "en"
    app_cards = []
    for a in APPS_META:
        tag = dl["apps"][a["key"]]["tag"]
        fmts = "".join(f'<span class="format-tag code"><bdi dir="ltr">{f}</bdi></span>' for f in a["formats"])
        app_cards.append(
            f"""<a class="app-hub-card" href="{ctx.app_href(a['slug'])}"{ctx.app_link_attrs(a['slug'])} style="--app-color: {a['color']}; --app-text: {a['text_color']};">
              <div class="app-hub-body">
                <div class="app-hub-top">
                  <div class="app-hub-id">
                    <img src="{ctx.prefix}img/{a['slug']}.svg" alt="" width="34" height="34" />
                    <div>
                      <span class="app-hub-name">{tr(a['ar'], a['en'], False)}</span>
                      <span class="app-hub-role">{tr(a['ar_role'], a['en_role'], False)}</span>
                    </div>
                  </div>
                  <span class="version-pill">{tag}</span>
                </div>
                <p class="app-hub-desc">{tr(a['ar_card_desc'], a['en_card_desc'])}</p>
                <div class="format-row">{fmts}</div>
                <span class="app-hub-link">{tr("تعرّف على " + a['ar'], "Explore " + a['en'], False)}</span>
              </div>
            </a>"""
        )

    jobs = [
        ("report", "nosos", "nosos-report", False, "تقرير عربي وإنجليزي", "An Arabic & English report",
         "تقرير مبيعات يجمع العربية والإنجليزية في الصفحة نفسها", "A quarterly report with Arabic and English on one page",
         "بلغت مبيعات المشغل 480 قطعة في الربع الثاني. قارن أرقام الأشهر في الجدول واقرأ الملخّص باللغتين.",
         "The studio sold 480 pieces in the second quarter. Compare monthly sales in the table and read the summary in both languages.",
         "ملخّص مبيعات الخزف بالعربية والإنجليزية وجدول المبيعات الشهرية", "Pottery sales report with Arabic and English summaries and monthly figures", "Nosos · DOCX"),
        ("sales", "jadawel", "jadawel-hijri-detail", False, "مواعيد الفواتير", "Invoice deadlines",
         "تاريخ الاستحقاق بالهجري والميلادي", "Hijri and Gregorian due dates side by side",
         "تجمع الورقة العربية 8 فواتير. قارن تاريخي الاستحقاق في كل صف وتابع حالة السداد في العمود الأخير.",
         "Compare the same deadline in two calendars for each of 8 invoices. The last column shows which invoices are paid.",
         "جدول عربي يعرض مبالغ الفواتير وتواريخها بتقويم أم القرى والتقويم الميلادي وحالة السداد", "Invoice amounts, Umm al-Qura and Gregorian dates, and payment status", "Jadawel · XLSX"),
        ("deck", "shara2e7", "shara2e7-slide2", False, "عرض تقديمي للنتائج", "A quarterly results deck",
         "شرائح عربية للأرقام والنتائج من اليمين إلى اليسار", "Evening service in three figures",
         "ابنِ شرائحك بالعربية ورتّب بطاقات الأرقام والقوائم من اليمين، ثم اضغط F5 ليرى الجمهور الشريحة وحدها.",
         "Compare evening ridership with total ridership and the average per sailing. Press F5 to present the slide.",
         "شريحة حصيلة الرحلات المسائية بثلاث بطاقات أرقام في تطبيق شرائح", "Evening service slide with three ridership figures in Shara2e7", "Shara2e7 · PPTX"),
        ("approval", "rosoom", "rosoom-detail", False, "مخطط اعتماد عقد", "Contract approval",
         "مسارا المراجعة القانونية والمالية يلتقيان عند قرار واحد", "Legal review and a budget check lead to one decision",
         "تتبّع السهمين من المراجعة القانونية والمالية إلى «اعتماد؟». يبيّن السهم الأخضر مسار الموافقة، ويعيد السهم المتقطّع العقد للمراجعة.",
         "Follow both paths to the approval decision. The green Yes arrow leads to signing. The dashed Revise arrow sends the contract back for changes.",
         "مخطط عقد في رسوم يعرض مساري المراجعة وأسهم نعم وإعادة", "Rosoom contract approval diagram with Yes and Revise arrows", "Rosoom · .drawio"),
        ("contract", "wathaeq", "wathaeq-detail", False, "عقد بصيغة PDF", "A PDF contract",
         "كبّر الصفحة لتقرأ البنود والأسعار", "Zoom in to read prices and terms",
         "ابحث عن أي بند عربي داخل ملف PDF، ودوّر الصفحات أو ضع علامة مائية واحفظ نسخة مستقلة تبقي الأصل كما هو.",
         "Search for a clause in a PDF with selectable text, rotate pages or add a watermark, and save a separate copy.",
         "لقطة مقرّبة لبنود عقد توريد وجدول أسعاره في تطبيق وثائق", "Close-up of a recording equipment agreement in Wathaeq", "Wathaeq · PDF"),
    ]
    job_tabs_html, job_panels_html = [], []
    for idx, (jid, slug, shot, arabic_claim, ar_tab, en_tab, ar_h, en_h, ar_p, en_p, ar_alt, en_alt, tag) in enumerate(jobs):
        a = APPS_BY_SLUG[slug]
        job_tabs_html.append(
            f"""<button type="button" class="job-tab" role="tab" aria-selected="{'true' if idx == 0 else 'false'}" data-job="{jid}">
              <img src="{ctx.prefix}img/{slug}.svg" alt="" width="20" height="20" />
              <span>{tr(ar_tab, en_tab)}</span>
            </button>"""
        )
        job_panels_html.append(
            f"""<div class="job-panel" role="tabpanel" data-job-panel="{jid}"{' data-arabic-claim="true"' if arabic_claim else ''}{'' if idx == 0 else ' hidden'}>
              <div class="job-header">
                <div class="job-copy" style="--job-color: {a['color']};">
                  <h3>{tr(ar_h, en_h)}</h3>
                  <p>{tr(ar_p, en_p)}</p>
                </div>
                <a class="btn btn-app" style="--app-btn: {a['btn_color']};" href="{ctx.app_href(slug)}"{ctx.app_link_attrs(slug)}>{tr("تعرّف على " + a['ar'], "Explore " + a['en'], False)}</a>
              </div>
              <figure {frame_closeup_attrs(shot, "shot-frame job-frame", f"--frame-accent: {a['color']}")}>
                {img_tag(ctx, shot, ar_alt, en_alt, lazy=True, slot="job", force_ar=arabic_claim)}
                <figcaption>
                  <span>{tr(ar_tab, en_tab)}</span>
                  <span class="mono">{tag}</span>
                </figcaption>
              </figure>
            </div>"""
        )

    cluster_icons = "\n".join(
        icon3d_tag(ctx, s, f"hero-cluster-icon ic-{s}", "(max-width: 760px) 32vw, 220px", alt="", lazy=False)
        for s in ("shara2e7", "rosoom", "wathaeq", "nosos", "bareed", "jadawel")
    )
    main_html = f"""
    <section class="hero">
      <div class="container hero-grid">
        <div class="hero-copy">
          <div class="eyebrow">
            {tr("تطبيقات لسطح المكتب · Windows وmacOS وLinux", "Desktop office suite · Windows, macOS & Linux")}
          </div>
          <h1>{tr("ستة تطبيقات مكتبية كُتبت للعربية من البداية.", "Six desktop office apps built for Arabic from the start.", False)}</h1>
          <p class="hero-lead">{tr("اكتب التقارير، احسب الأرقام، قدّم الشرائح، ارسم المخططات، راجع ملفات PDF، وأدر بريدك. تطبيقات الملفات الخمسة تعمل على جهازك دون حساب ودون اتصال، ويتصل «بريد» بحسابات البريد التي تستخدمها.", "Write reports, track spreadsheets, present decks, draw diagrams, review PDFs, and manage email. The five document apps work offline with no account; Bareed connects to the mail accounts you already have.")}</p>
          <div class="hero-ctas">
            <a class="btn btn-primary" href="{ctx.downloads_href}">{tr("تنزيل تطبيقات مكتب", "Download Maktab", False)}</a>
          </div>
          <ul class="hero-facts">
            <li>{tr("تطبيقات الملفات الخمسة دون حساب ودون اتصال", "Five document apps work offline, no account")}</li>
            <li>{tr("واجهة عربية وإنجليزية", "Arabic & English interface")}</li>
            <li>{tr("مجانية ومفتوحة المصدر (MPL-2.0)", "Free and open source (MPL-2.0)")}</li>
          </ul>
        </div>

        <div class="hero-art-box">
          <div class="hero-cluster" role="img" {ctx.aria("أيقونات تطبيقات مكتب الستة ثلاثية الأبعاد: شرائح ورسوم ووثائق ونصوص وبريد وجداول", "The six Maktab 3D app icons: Shara2e7, Rosoom, Wathaeq, Nosos, Bareed, and Jadawel")}>
            {cluster_icons}
          </div>
        </div>
      </div>
    </section>

    <section class="section section-band" id="live-stage">
      <div class="container">
        <div class="stage-wrap live-stage-wrap">
          <figure class="stage-frame" id="hero-stage" style="--stage-accent: var(--app-nosos); --stage-text: var(--text-nosos);">
            <div class="stage-bar">
              <span class="stage-app-id">
                <img id="stage-icon" src="{ctx.prefix}img/nosos.svg" alt="" width="22" height="22" />
                <span id="stage-title">{"Nosos · Documents" if en else "نصوص · Nosos"}</span>
                <span class="version-pill" id="stage-ver" style="--app-color: var(--app-nosos);">{dl['apps']['Nosos']['tag']}</span>
              </span>
              <a class="stage-app-link" id="stage-link" href="{ctx.app_href('nosos')}" data-app-site="nosos">{tr("تعرّف على نصوص", "Explore Nosos", False)}</a>
            </div>
            <div class="stage-screen">
              <img id="stage-img" src="{ctx.prefix}img/nosos-{lang}-dark.webp" srcset="{ctx.prefix}img/nosos-{lang}-dark.webp 1280w, {ctx.prefix}img/nosos-{lang}-dark@2x.webp 2560w" sizes="(max-width: 1120px) calc(100vw - 32px), 1080px" width="1280" height="800" loading="lazy" alt="{"Nosos showing a workshop sales report beside its outline" if en else "تقرير مبيعات دار الخزف في نصوص مع مخطط المستند"}" />
            </div>
            <figcaption class="stage-caption" id="stage-caption">
              {"A sales report with a list, a quote, and a table, beside the document outline." if en else "تقرير مبيعات فيه قائمة واقتباس وجدول، وبجانبه مخطط المستند."}
            </figcaption>
          </figure>

          <div class="stage-dock" role="tablist" {ctx.aria("اختر تطبيقًا لمعاينته", "Choose an app to preview")}>
            {''.join(f'<button type="button" class="dock-tab" role="tab" aria-selected="{"true" if i == 0 else "false"}" data-stage-app="{a["slug"]}" style="--tab-accent: {a["color"]};"><img src="{ctx.prefix}img/{a["slug"]}.svg" alt="" width="26" height="26" /><span>{tr(a["ar"], a["en"], False)}</span></button>' for i, a in enumerate(APPS_META) if a["shots"])}
          </div>
        </div>
      </div>
    </section>

    <section class="section section-base" id="apps">
      <div class="container">
        <div class="section-head">
          <span class="section-kicker">{tr("التطبيقات الستة", "Six apps", False)}</span>
          <h2>{tr("المستندات والجداول والعروض والمخططات وPDF والبريد", "Documents, sheets, slides, diagrams, PDFs, and mail")}</h2>
          <p>{tr("نزّل ما تحتاجه فقط، وافتح كل تطبيق لتعرف ما يدعمه واختصاراته وروابط تنزيله.", "Download only what you need, and open any app to see what it does, its shortcuts, and downloads.", False)}</p>
        </div>
        <div class="app-cards-grid">{''.join(app_cards)}</div>
      </div>
    </section>

    <section class="section section-band" id="jobs">
      <div class="container">
        <div class="section-head">
          <span class="section-kicker">{tr("من داخل التطبيقات", "Inside the apps", False)}</span>
          <h2>{tr("خمسة ملفات من داخل التطبيقات", "Five documents inside the apps", False)}</h2>
          <p>{tr("تصفّح تقريرًا وجدول فواتير وعرضًا تقديميًا ومخطط اعتماد وعقدًا من داخل التطبيقات.", "Explore a report, an invoice schedule, a slide deck, an approval diagram, and a contract in the apps.", False)}</p>
        </div>
        <div class="job-tabs" role="tablist" {ctx.aria("أمثلة لأعمال يومية", "Real tasks across apps")}>{''.join(job_tabs_html)}</div>
        <div class="job-panels">{''.join(job_panels_html)}</div>
      </div>
    </section>

    <section class="section section-base" id="web">
      <div class="container">
        <div class="web-callout">
          <div>
            <span class="dev-pill">{tr("نسخة تجريبية مفتوحة", "Preview, open now", False)}</span>
            <h2>{tr("مكتب على الويب", "Maktab on the web", False)}</h2>
            <p>{tr("جرّب «مكتب» في المتصفح للمستندات والجداول والعروض والمخططات وملفات PDF. تبقى ملفاتك على جهازك. احتفظ بنسخة من الملف الأصلي قبل التحرير.", "Try Maktab in your browser for documents, spreadsheets, slides, diagrams, and PDFs. Your files stay on your computer. Keep a copy of the original before you edit.", False)}</p>
            <a class="btn btn-secondary" href="{ctx.web_href}">{tr("عن النسخة التجريبية", "About the preview", False)}</a>
          </div>
          <div class="web-status-box">
            <h3>{tr("تطبيقات سطح المكتب متاحة الآن", "Desktop apps are available now", False)}</h3>
            <a class="btn btn-primary" href="{ctx.downloads_href}">{tr("تنزيل تطبيقات سطح المكتب", "Download desktop apps", False)}</a>
          </div>
        </div>
      </div>
    </section>

    <section class="section section-band" id="arabic-first" data-arabic-claim="true">
      <div class="container feature-split">
        <div class="feat-copy">
          <span class="section-kicker">{tr("العربية أولًا", "Arabic first", False)}</span>
          <h2>{tr("العربية في صميم كل مستند وجدول ومخطط", "Built for Arabic in every document, sheet, and diagram", False)}</h2>
          <p>{tr("لا نكتفي بقلب القوائم من اليسار إلى اليمين. كل تطبيق يضبط الاتجاه والتقويم والبحث والأسهم بالطريقة التي يتوقعها الكاتب العربي.", "We do not just mirror menus. Each app handles direction, Hijri dates, connectors, and search the way Arabic work actually flows.", False)}</p>
          <ul class="feat-list">
            <li>{tr("اتجاه مستقل لكل فقرة في «نصوص» لتجمع العربية والإنجليزية في صفحة واحدة.", "Independent paragraph direction in Nosos for bilingual pages.")}</li>
            <li>{tr("عمود A يبدأ من اليمين وتواريخ أم القرى مدمجة في «جداول».", "Column A on the right and built-in Umm al-Qura dates in Jadawel.")}</li>
            <li>{tr("تسميات «نعم» و«إعادة» وأسهم منحنية من اليمين إلى اليسار في «رسوم».", "Right-to-left approval flows and Arabic connector labels in Rosoom.")}</li>
            <li>{tr("قوائم عربية من اليمين في «شرائح»، وبحث عربي في «وثائق» و«بريد».", "Right-to-left lists in Shara2e7, plus Arabic search in Wathaeq and Bareed.")}</li>
          </ul>
        </div>
        <figure class="shot-frame" style="--frame-accent: var(--app-jadawel)">
          {img_tag(ctx, "jadawel-hijri", "فاتورة بتواريخ أم القرى والميلادي في جداول", "Jadawel invoice with Umm al-Qura and Gregorian dates", lazy=True, slot="split", force_ar=True)}
          <figcaption>
            <span>{tr("التاريخ الهجري والميلادي في فاتورة واحدة", "Hijri and Gregorian dates on one invoice", False)}</span>
            <span class="mono">Jadawel · .xlsx</span>
          </figcaption>
        </figure>
      </div>
    </section>

    <section class="section section-base" id="trust-download">
      <div class="container">
        <div class="section-head">
          <span class="section-kicker">{tr("على جهازك · مفتوح المصدر", "Local-first & open source", False)}</span>
          <h2>{tr("تطبيقات سطح المكتب مفتوحة المصدر", "Open-source desktop apps", False)}</h2>
          <p>{tr("نزّل ما تحتاجه على Windows أو macOS أو Linux. تطبيقات الملفات الخمسة لا تطلب حسابًا، و«بريد» يحفظ رسائلك مشفّرة على جهازك.", "Download Maktab for Windows, macOS, or Linux. The five document apps need no account, and Bareed keeps your mail encrypted on your device.")}</p>
        </div>
        <div class="cards-3" style="margin-bottom: 24px;">
          <article class="info-card">
            <span class="info-card-num">01</span>
            <h3>{tr("العمل دون اتصال", "Work offline", False)}</h3>
            <p>{tr("افتح مستنداتك وجداولك وعروضك ومخططاتك وملفات PDF وعدّلها دون حساب ودون اتصال. لا يلزم الاتصال إلا للتحديثات أو لمزامنة البريد.", "Open and edit documents, sheets, slides, diagrams, and PDFs offline with no account. A connection is only needed for updates or syncing mail.")}</p>
          </article>
          <article class="info-card">
            <span class="info-card-num">02</span>
            <h3>{tr("مفتوحة المصدر برخصة MPL-2.0", "Open source under MPL-2.0")}</h3>
            <p>{tr("الشفرة المصدرية لتطبيقات المكتب الخمسة متاحة للمراجعة على GitHub، مع ملفات تحقق لكل حزمة في صفحة التنزيل.", "The source code for the five office apps is public on GitHub under MPL-2.0, with checksum files on Downloads.")}</p>
          </article>
          <article class="info-card">
            <span class="info-card-num">03</span>
            <h3>{tr("تعمل على Windows وmacOS وLinux", "Ready for Windows, macOS & Linux")}</h3>
            <p>{tr("مثبّتات جاهزة لأنظمة Windows x64 وmacOS arm64 وLinux x64. نزّل التطبيق الذي تحتاجه وحده أو نزّلها جميعًا.", "Ready-to-run packages for Windows x64, macOS arm64, and Linux x64. Install one app or all six.")}</p>
          </article>
        </div>
        <div class="dl-verify-bar">
          <span>{tr("احصل على روابط التنزيل المباشرة لجميع الأنظمة من صفحة التنزيل:", "Get direct downloads for every app and operating system:", False)}</span>
          <a class="btn btn-primary btn-sm" href="{ctx.downloads_href}">{tr("فتح صفحة التنزيل", "Open Downloads", False)}</a>
        </div>
      </div>
    </section>

    <section class="section section-band" id="faq">
      <div class="container">
        <div class="section-head">
          <span class="section-kicker">{tr("أسئلة شائعة", "Common questions", False)}</span>
          <h2>{tr("أسئلة قبل التنزيل", "Questions before downloading", False)}</h2>
        </div>
        <div class="faq-list">
          <details class="faq-item" open>
            <summary>{tr("هل تعمل التطبيقات دون حساب ودون اتصال؟", "Do the apps work offline without an account?", False)}</summary>
            <div class="faq-body">{tr("نعم في «نصوص» و«جداول» و«شرائح» و«رسوم» و«وثائق». يحتاج التحقق من التحديثات إلى اتصال، ويحتاج تطبيق «بريد» إلى اتصال لمزامنة رسائلك وإرسالها.", "Yes in Nosos, Jadawel, Shara2e7, Rosoom, and Wathaeq. Checking for updates needs a connection, and Bareed needs a connection to sync and send mail.", False)}</div>
          </details>
          <details class="faq-item">
            <summary>{tr("هل يوجد مثبّت واحد لكل التطبيقات الستة؟", "Is there one installer for all six apps?", False)}</summary>
            <div class="faq-body">{tr("نعم، على Windows وmacOS وLinux: مثبّت واحد يضيف التطبيقات التي تختارها ويحدّث الموجود منها. ولكل تطبيق أيضًا ملف تنزيل مستقل.", "Yes, on Windows, macOS, and Linux: Maktab Setup installs the apps you pick and updates the ones you already have. Each app also has its own download.", False)} <a href="{ctx.downloads_href}">{tr("صفحة التنزيل", "Download page", False)}</a></div>
          </details>
          <details class="faq-item">
            <summary>{tr("هل يمكنني تجربة «مكتب على الويب» الآن؟", "Can I use Maktab on the web now?", False)}</summary>
            <div class="faq-body">{tr("نعم، كنسخة تجريبية تعمل في المتصفح. تبقى ملفاتك على جهازك. احتفظ بنسخة من الملف الأصلي قبل التحرير.", "Yes, as a preview that runs in your browser. Your files stay on your computer. Keep a copy of the original before you edit.", False)} <a href="{ctx.web_href}">{tr("عن النسخة التجريبية", "About the preview", False)}</a></div>
          </details>
          <details class="faq-item">
            <summary>{tr("أين أجد اختصارات لوحة المفاتيح وبقية الأسئلة؟", "Where can I find shortcuts and more help?", False)}</summary>
            <div class="faq-body">{tr("في صفحة ", "On the ", False)}<a href="{ctx.help_href}">{tr("المساعدة", "Help page", False)}</a>{tr(" ستجد الأسئلة الكاملة واختصارات لوحة المفاتيح للتطبيقات الستة.", " you will find full answers and keyboard shortcuts for all six apps.", False)}</div>
          </details>
        </div>
      </div>
    </section>"""

    bareed3d = ARTWORK_3D["bareed"]
    bareed_srcset = ", ".join(f"{ctx.prefix}img/{s['file']} {s['w']}w" for s in bareed3d["sizes"])
    preload = f'<link rel="preload" as="image" href="{ctx.prefix}img/{bareed3d["sizes"][1]["file"]}" imagesrcset="{bareed_srcset}" imagesizes="(max-width: 760px) 32vw, 220px" />'
    return wrap_html(
        ctx, "page-home",
        "مكتب — حزمة مكتبية عربية مجانية لأنظمة Windows وmacOS وLinux",
        "Maktab — Free Arabic and English office suite for desktop",
        "ستة تطبيقات مكتبية مجانية ومفتوحة المصدر بالعربية والإنجليزية: مستندات وجداول وعروض ومخططات وPDF وبريد. تعمل على Windows وmacOS وLinux.",
        "Six free, open-source office apps in Arabic and English: documents, spreadsheets, slides, diagrams, PDF, and mail. For Windows, macOS, and Linux.",
        "maktab", main_html, preload_html=preload,
        graph=[seo.organization(), seo.website(lang), seo.questions(main_html)],
    )


# Named web capture slots populated from the web-captures CI artifact once the
# redesigned web editors are ready:
#   web-launcher, web-nosos, web-jadawel, web-shara2e7, web-presenter, web-rosoom, web-wathaeq
WEB_SHOT_SLOTS = ("web-launcher", "web-nosos", "web-jadawel", "web-shara2e7", "web-presenter", "web-rosoom", "web-wathaeq")


def render_web_html(lang: str = "ar", preview: bool = False) -> str:
    ctx = suite_ctx("web", lang, preview)
    tr = ctx.tr
    main_html = f"""
    <section class="hero">
      <div class="container hero-single">
        <span class="dev-pill">{tr("نسخة تجريبية مفتوحة", "Preview, open now", False)}</span>
        <h1>{tr("مكتب على الويب", "Maktab on the web", False)}</h1>
        <p class="hero-lead">{tr("افتح ملفًا من جهازك في المتصفح وحرّره دون تثبيت شيء. هذه نسخة تجريبية من «مكتب»، فلا تعتمد عليها وحدها في ملفاتك المهمة.", "Open a file from your computer in the browser and edit it, with nothing to install. This is a preview of Maktab, so do not rely on it alone for important files.")}</p>
        <div class="hero-ctas">
          <a class="btn btn-primary" href="{seo.WEB_APP}">{tr("افتح النسخة التجريبية", "Open the preview", False)}</a>
          <a class="btn btn-secondary" href="{ctx.downloads_href}">{tr("تنزيل تطبيقات سطح المكتب", "Download desktop apps", False)}</a>
        </div>
      </div>
    </section>

    <section class="section section-band" id="before-you-start">
      <div class="container">
        <div class="section-head">
          <h2>{tr("قبل أن تبدأ", "Before you start", False)}</h2>
        </div>
        <div class="cards-3">
          <article class="info-card">
            <h3>{tr("ملفاتك تبقى على جهازك", "Your files stay on your computer", False)}</h3>
            <p>{tr("يفتح المتصفح الملف ويحرّره على جهازك، ولا يُرفع إلى أي مكان.", "The browser opens and edits the file on your computer. It is never uploaded.", False)}</p>
          </article>
          <article class="info-card">
            <h3>{tr("احتفظ بنسخة من الأصل", "Keep a copy of the original", False)}</h3>
            <p>{tr("انسخ الملف قبل تحريره. وعند الانتهاء اختر «حفظ نسخة»، ثم افتحها وتأكد منها.", "Copy the file before you edit it. When you finish, choose Save a copy, then open that copy and check it.", False)}</p>
          </article>
          <article class="info-card">
            <h3>{tr("خمسة تطبيقات", "Five apps", False)}</h3>
            <p>{tr("«نصوص» و«جداول» و«شرائح» و«رسوم» و«وثائق». وتُفتح بعض الملفات للقراءة فقط. أما «بريد» فلسطح المكتب وحده.", "Nosos, Jadawel, Shara2e7, Rosoom, and Wathaeq. Some files open for reading only. Bareed is for the desktop only.", False)}</p>
          </article>
        </div>
      </div>
    </section>"""
    return wrap_html(
        ctx, "page-web",
        "مكتب على الويب — نسخة تجريبية تعمل في المتصفح",
        "Maktab on the web — Preview that runs in your browser",
        "جرّب «مكتب» في المتصفح: مستندات وجداول وعروض ومخططات وملفات PDF بالعربية والإنجليزية. نسخة تجريبية، وتبقى ملفاتك على جهازك.",
        "Try Maktab in your browser: documents, spreadsheets, slides, diagrams, and PDFs in Arabic and English. A preview, and your files stay on your computer.",
        "maktab", main_html,
        graph=[suite_crumbs(ctx, "مكتب على الويب", "Maktab on the web"), seo.web_application(lang)],
    )


def render_downloads_html(dl: dict, lang: str = "ar", preview: bool = False) -> str:
    ctx = suite_ctx("downloads", lang, preview)
    tr = ctx.tr
    rows = []
    for a in APPS_META:
        key = a["key"]
        info = dl["apps"][key]
        tag = info["tag"]
        wf, mf, lf = info["files"]["windows"], info["files"]["macos"], info["files"]["linux"]
        rows.append(
            f"""<tr>
              <td>
                <a href="{ctx.app_href(a['slug'])}"{ctx.app_link_attrs(a['slug'])} style="display:inline-flex;align-items:center;gap:8px;">
                  <img src="{ctx.prefix}img/{a['slug']}.svg" alt="" width="24" height="24" />
                  <span>{tr(a['ar'], a['en'], False)}</span>
                </a>
              </td>
              <td class="mono"><bdi dir="ltr">{tag}</bdi></td>
              <td><a href="{wf['url']}"><bdi dir="ltr">.exe · {mb_str(wf['bytes'])}\u00a0MB</bdi></a></td>
              <td><a href="{mf['url']}"><bdi dir="ltr">.tar.gz · {mb_str(mf['bytes'])}\u00a0MB</bdi></a></td>
              <td><a href="{lf['url']}"><bdi dir="ltr">.tar.gz · {mb_str(lf['bytes'])}\u00a0MB</bdi></a></td>
              <td><a href="{info['checksums']}" rel="noopener noreferrer"><bdi dir="ltr">SHA256SUMS.txt</bdi></a></td>
            </tr>"""
        )

    setup = dl["setup"]
    setup_links = "\n            ".join(
        f"""<a class="btn btn-{'primary' if os_key == 'windows' else 'secondary'} btn-dl" data-setup="{os_key}" href="{setup['files'][os_key]['url']}">{tr(f'<span class="btn-label">تنزيل لنظام {name}</span> <span class="btn-size">({mb_str(setup["files"][os_key]["bytes"])}\u00a0ميجابايت)</span>', f'<span class="btn-label">Download for {name}</span> <span class="btn-size">({mb_str(setup["files"][os_key]["bytes"])}\u00a0MB)</span>')}</a>"""
        for os_key, name in (("windows", "Windows"), ("macos", "macOS"), ("linux", "Linux"))
    )
    sums = "".join(
        f"""<details class="faq-item">
            <summary>{tr(name_ar, name_en)} <bdi dir="ltr">{entry['tag']}</bdi></summary>
            <div class="faq-body"><dl class="sum-list">{''.join(f'<dt><bdi dir="ltr">{f["url"].rsplit("/", 1)[-1]}</bdi></dt><dd><bdi class="mono" dir="ltr">{f["sha256"]}</bdi></dd>' for f in (entry["files"][os_key] for os_key in SYSTEMS))}</dl></div>
          </details>"""
        for name_ar, name_en, entry in [
            ("مثبّت «مكتب»", "Maktab Setup", setup),
            *((a["ar"], a["en"], dl["apps"][a["key"]]) for a in APPS_META),
        ]
    )

    main_html = f"""
    <section class="hero">
      <div class="container hero-single">
        <div class="eyebrow">{tr("Windows · macOS · Linux", "Windows · macOS · Linux")}</div>
        <h1>{tr("تنزيل تطبيقات مكتب على جهازك", "Download Maktab for your device", False)}</h1>
        <p class="hero-lead">{tr("نزّل كل تطبيق لنظام التشغيل الذي تستخدمه مع حجم الملف ورقم الإصدار وبصمة SHA-256 للتحقق قبل التثبيت.", "Download each app for your operating system with exact file sizes, versions, and SHA-256 checksums.")}</p>
      </div>
    </section>

    <section class="section section-band" id="by-os">
      <div class="container">
        <div class="setup-banner" id="setup-banner">
          <div>
            <h2>{tr("مثبّت واحد للتطبيقات الستة", "One installer for all six apps")} <span class="version-pill"><bdi dir="ltr">{setup['tag']}</bdi></span></h2>
            <p class="suite-dl-note">{tr("اختر ما تريده من التطبيقات الستة. يثبّت غير الموجود منها ويحدّث المثبّت لديك.", "Pick any of the six apps. It installs the ones you don’t have and updates the ones you do.")}</p>
          </div>
          <div class="setup-links">
            {setup_links}
          </div>
          <p class="suite-dl-note setup-how" data-setup-how="macos" hidden>{tr("لأجهزة Mac بمعالج Apple silicon. هذه النسخة غير موثّقة لدى Apple، فإذا منع النظام فتحها، فافتح إعدادات النظام ثم «الخصوصية والأمن» واختر «فتح على أي حال».", "For Macs with Apple silicon. This version is not notarized by Apple. If macOS blocks it, open System Settings, then Privacy & Security, and choose Open Anyway.")}</p>
          <p class="suite-dl-note setup-how" data-setup-how="linux" hidden>{tr("لأنظمة Linux x64. فك ضغط الملف، ثم شغّل MaktabSetup-linux-x64 بحسابك المعتاد دون sudo.", "For Linux x64. Extract the file, then run MaktabSetup-linux-x64 from your own account, without sudo.")}</p>
        </div>

        <div class="os-bar">
          <div class="os-tabs" role="tablist" {ctx.aria("اختر نظام التشغيل", "Choose operating system")}>
            <button type="button" class="os-tab" role="tab" aria-selected="true" data-os="windows"><bdi dir="ltr">Windows (x64)</bdi></button>
            <button type="button" class="os-tab" role="tab" aria-selected="false" data-os="macos"><bdi dir="ltr">macOS (arm64)</bdi></button>
            <button type="button" class="os-tab" role="tab" aria-selected="false" data-os="linux"><bdi dir="ltr">Linux (x64)</bdi></button>
          </div>
          <span class="suite-dl-note">{tr("لكل تطبيق ملف تثبيت مستقل.", "Each app has its own installer.", False)}</span>
        </div>

        <div class="dl-grid" id="dl-grid"></div>
      </div>
    </section>

    <section class="section section-base" id="all-systems">
      <div class="container">
        <div class="section-head">
          <span class="section-kicker">{tr("كل الأنظمة", "All platforms", False)}</span>
          <h2>{tr("جميع التطبيقات والأحجام وبصمات التحقق", "Every app, system, size, and checksum", False)}</h2>
        </div>
        <div class="table-wrap">
          <table class="data-table">
            <thead>
              <tr>
                <th>{tr("التطبيق", "App", False)}</th>
                <th>{tr("الإصدار", "Version", False)}</th>
                <th><bdi dir="ltr">Windows x64</bdi></th>
                <th><bdi dir="ltr">macOS arm64</bdi></th>
                <th><bdi dir="ltr">Linux x64</bdi></th>
                <th>{tr("التحقق", "Checksum", False)}</th>
              </tr>
            </thead>
            <tbody>{''.join(rows)}</tbody>
          </table>
        </div>
      </div>
    </section>

    <section class="section section-band" id="verify">
      <div class="container">
        <div class="section-head">
          <span class="section-kicker">{tr("التحقق من التنزيل", "Verify downloads", False)}</span>
          <h2>{tr('التحقق من بصمة <bdi class="keep" dir="ltr">SHA-256</bdi> قبل التثبيت', "Check SHA-256 checksums before installing")}</h2>
          <p>{tr("نزّل ملف SHA256SUMS.txt المرافق للتطبيق وقارن البصمة بالملف الذي نزّلته.", "Download the app's SHA256SUMS.txt file and compare the hash against the package you downloaded.")}</p>
        </div>
        <div class="cards-3">
          <article class="info-card">
            <h3><bdi dir="ltr">Windows (PowerShell)</bdi></h3>
            <pre class="code-block">Get-FileHash .\\NososSetup-{dl['apps']['Nosos']['tag'][1:]}-windows-x64.exe -Algorithm SHA256</pre>
          </article>
          <article class="info-card">
            <h3><bdi dir="ltr">macOS (Terminal)</bdi></h3>
            <pre class="code-block">shasum -a 256 -c SHA256SUMS.txt --ignore-missing</pre>
          </article>
          <article class="info-card">
            <h3><bdi dir="ltr">Linux (Terminal)</bdi></h3>
            <pre class="code-block">sha256sum -c SHA256SUMS.txt --ignore-missing</pre>
          </article>
        </div>
        <h3 class="sum-head">{tr("بصمات SHA-256 لكل ملف", "SHA-256 of every file")}</h3>
        <div class="faq-list">{sums}</div>
      </div>
    </section>"""

    return wrap_html(
        ctx, "page-downloads",
        "تنزيل مكتب مجانًا لأنظمة Windows وmacOS وLinux",
        "Download Maktab free for Windows, macOS, and Linux",
        "نزّل نصوص وجداول وشرائح ورسوم ووثائق وبريد، أو مثبّتًا واحدًا لها كلها. روابط مباشرة مع حجم كل ملف وإصداره وبصمة SHA-256.",
        "Download Nosos, Jadawel, Shara2e7, Rosoom, Wathaeq, and Bareed, or one installer for all six. Direct links with the size, version, and SHA-256 of each file.",
        "maktab", main_html,
        graph=[
            suite_crumbs(ctx, "التنزيل", "Downloads"),
            *(seo.application(a, lang, dl["apps"][a["key"]], a[lang + "_line"]) for a in APPS_META),
        ],
    )


def render_help_html(lang: str = "ar", preview: bool = False) -> str:
    ctx = suite_ctx("help", lang, preview)
    tr = ctx.tr
    shortcut_groups = []
    for cfg in APP_PAGES:
        a = APPS_BY_SLUG[cfg["slug"]]
        items = "".join(f'<div class="spec-row"><dt><kbd>{k}</kbd></dt><dd>{tr(ar_l, en_l)}</dd></div>' for k, ar_l, en_l in cfg["shortcuts"])
        shortcut_groups.append(
            f"""<article class="spec-card" style="border-top: 3px solid {a['color']};">
              <div style="display:flex;align-items:center;justify-content:space-between;gap:10px;margin-bottom:14px;">
                <div style="display:flex;align-items:center;gap:10px;">
                  <img src="{ctx.prefix}img/{a['slug']}.svg" alt="" width="28" height="28" />
                  <h3 style="margin:0;">{tr(a['ar'], a['en'], False)}</h3>
                </div>
                <a class="stage-app-link" style="--stage-text:{a['text_color']};" href="{ctx.app_href(a['slug'])}"{ctx.app_link_attrs(a['slug'])}>{tr("تعرّف على " + a['ar'], "Explore " + a['en'], False)}</a>
              </div>
              <dl class="spec-dl">{items}</dl>
            </article>"""
        )

    guide_cards = "".join(
        f"""<a class="guide-link" {ctx.guide_attrs(a['slug'])}>
              <img src="{ctx.prefix}img/{a['slug']}.svg" alt="" width="32" height="32" />
              <span><strong>{tr("دليل " + a['ar'], a['en'] + " guide", False)}</strong> <span>{tr(a['ar_role'], a['en_role'], False)}</span></span>
            </a>"""
        for a in APPS_META if guides.published(a["slug"])
    )
    guides_section = f"""
    <section class="section section-base" id="guides">
      <div class="container">
        <div class="section-head">
          <h2>{tr("أدلة التطبيقات", "App guides", False)}</h2>
        </div>
        <div class="guide-links">{guide_cards}</div>
      </div>
    </section>
""" if guide_cards else ""

    main_html = f"""
    <section class="hero">
      <div class="container hero-single">
        <div class="eyebrow">{tr("المساعدة والاختصارات", "Help & shortcuts", False)}</div>
        <h1>{tr("الأسئلة الشائعة واختصارات لوحة المفاتيح", "Common questions and keyboard shortcuts", False)}</h1>
        <p class="hero-lead">{tr("إجابات واضحة حول العمل دون اتصال وصيغ الملفات، متبوعة باختصارات لوحة المفاتيح للتطبيقات الستة.", "Plain answers about offline use and file formats, followed by keyboard shortcuts for all six apps.", False)}</p>
      </div>
    </section>

{guides_section}
    <section class="section section-band" id="questions">
      <div class="container">
        <div class="section-head">
          <span class="section-kicker">{tr("الأسئلة الشائعة", "Common questions", False)}</span>
          <h2>{tr("كل ما يتكرر السؤال عنه", "Frequently asked questions", False)}</h2>
        </div>
        <div class="faq-list">
          <details class="faq-item" open>
            <summary>{tr("هل أحتاج إلى حساب أو إنترنت لاستخدام «مكتب»؟", "Do I need an account or internet to use Maktab?", False)}</summary>
            <div class="faq-body">{tr("لا في «نصوص» و«جداول» و«شرائح» و«رسوم» و«وثائق»: تفتح ملفاتك على جهازك وتعدّلها وتحفظها دون اتصال ودون حساب. يلزم الاتصال فقط لتنزيل التحديثات، وفي «بريد» لمزامنة رسائلك وإرسالها.", "No for Nosos, Jadawel, Shara2e7, Rosoom, and Wathaeq: open, edit, and save local files offline without an account. A connection is only needed for app updates, and in Bareed to sync and send email.", False)}</div>
          </details>
          <details class="faq-item">
            <summary>{tr("ما الذي يجدر معرفته عن صيغ الملفات والتصدير؟", "What should I know about file formats and export?", False)}</summary>
            <div class="faq-body">{tr("في «نصوص» قد لا تتحوّل بعض ملفات ODT المعقّدة كما هي، وتصدير Markdown وHTML يحفظ النص وحده. في «جداول» يحفظ CSV وTSV قيم الورقة الحالية فقط. في «شرائح» تظهر ملفات ODP كصور عند التحرير. في «رسوم» يحفظ تصدير SVG وPNG صفحة واحدة في كل مرة. وفي «وثائق» يخفي الاقتصاص الهوامش ولا يحذف النص. لحذف المعلومات الحساسة استخدم «حجب نهائي». وإذا حذفت صفحات خاصة، ففعّل «حفظ مضغوط» حتى لا يبقى محتواها في الملف.", "In Nosos, some complex ODT files do not convert cleanly yet and Markdown/HTML exports save words only. In Jadawel, CSV and TSV save only the active sheet's values. In Shara2e7, ODP slides import as pictures in edit mode. In Rosoom, SVG and PNG export one page at a time. In Wathaeq, cropping hides margins and leaves the text in the file. To remove sensitive text, use Black out for good. When you delete private pages, turn on Compact save so that their content does not stay in the file.")}</div>
          </details>
          <details class="faq-item">
            <summary>{tr("ماذا يحدث لعملي إذا انطفأ الجهاز قبل الحفظ؟", "What happens to my work if the computer stops before I save?", False)}</summary>
            <div class="faq-body">{tr("تحتفظ تطبيقات الملفات الخمسة بنسخة مما لم تحفظه وتعرضها عليك عند تشغيلها في المرة التالية، ويحفظ «بريد» مسوداتك المفتوحة في «المسودات». وقد يضيع عمل الثواني الأخيرة إذا انقطعت الكهرباء فجأة، أو عند تسجيل الخروج في بعض أسطح مكتب لينكس.", "The five document apps keep a copy of what is not saved and offer it the next time you start them. Bareed saves your open drafts in Drafts. After a power cut, or when you sign out of some Linux desktops, the work of the last seconds can be missing.", False)}</div>
          </details>
          <details class="faq-item">
            <summary>{tr("كيف أبدّل لغة الواجهة أو المظهر؟", "How do I switch language or theme?", False)}</summary>
            <div class="faq-body">{tr("افتح «الإعدادات» في أي تطبيق من الستة واختر اللغة أو المظهر، فيتغيّر اختيارك أيضًا في تطبيقات مكتب الأخرى التي تستخدم الإعدادات المشتركة، حتى وهي مفتوحة. ولا يغيّر تبديل اللغة اتجاه فقرات مستندك أو أوراقك.", "Open Settings in any of the six apps and choose the language or theme. The other Maktab apps that use the shared Settings change to your choice too, also while they are open. Changing the language never alters your document's paragraph or sheet direction.", False)}</div>
          </details>
          <details class="faq-item">
            <summary>{tr("هل يتوفر مثبّت واحد لكل الحزمة؟", "Is there a combined suite installer?", False)}</summary>
            <div class="faq-body">{tr("نعم، على Windows وmacOS وLinux: مثبّت واحد يضيف التطبيقات التي تختارها ويحدّث الموجود منها. ولكل تطبيق أيضًا ملف تنزيل مستقل.", "Yes, on Windows, macOS, and Linux: Maktab Setup installs the apps you pick and updates the ones you already have. Each app also has its own download.", False)} <a href="{ctx.downloads_href}">{tr("صفحة التنزيل", "Download page", False)}</a></div>
          </details>
          <details class="faq-item">
            <summary>{tr("هل «مكتب على الويب» متاح الآن؟", "Is Maktab on the web open now?", False)}</summary>
            <div class="faq-body">{tr("نعم، كنسخة تجريبية تعمل في المتصفح. تبقى ملفاتك على جهازك. احتفظ بنسخة من الملف الأصلي قبل التحرير.", "Yes, as a preview that runs in your browser. Your files stay on your computer. Keep a copy of the original before you edit.", False)} <a href="{ctx.web_href}">{tr("عن النسخة التجريبية", "About the preview", False)}</a></div>
          </details>
          <details class="faq-item">
            <summary>{tr("كيف أبلّغ عن مشكلة أو أراجع الشفرة المصدرية؟", "How do I report an issue or read the source?", False)}</summary>
            <div class="faq-body">{tr("مستودعات التطبيقات متاحة على ", "The repositories are on ", False)}<a href="https://github.com/Hamza-Labs-Core" rel="noopener noreferrer"><bdi dir="ltr">github.com/Hamza-Labs-Core</bdi></a>{tr("، وللمزيد حول «بريد» راجع ", ", and full Bareed details live at ", False)}<a href="{ctx.bareed_href}" data-bareed-site rel="noopener noreferrer"><bdi dir="ltr">bareed.hamzalabs.dev</bdi></a>.</div>
          </details>
        </div>
      </div>
    </section>

    <section class="section section-base" id="shortcuts">
      <div class="container">
        <div class="section-head">
          <span class="section-kicker">{tr("الاختصارات", "Shortcuts", False)}</span>
          <h2>{tr("اختصارات لوحة المفاتيح في التطبيقات الستة", "Keyboard shortcuts across all six apps", False)}</h2>
        </div>
        <div class="cards-2">{''.join(shortcut_groups)}</div>
      </div>
    </section>"""

    return wrap_html(
        ctx, "page-help",
        "المساعدة واختصارات لوحة المفاتيح — مكتب",
        "Help and keyboard shortcuts — Maktab",
        "أدلة استخدام تطبيقات مكتب الستة، وإجابات عن العمل دون اتصال وصيغ الملفات واللغة والتثبيت، واختصارات لوحة المفاتيح.",
        "User guides for the six Maktab apps, answers about offline use, file formats, language, and installing, and every app’s keyboard shortcuts.",
        "maktab", main_html,
        graph=[suite_crumbs(ctx, "المساعدة", "Help"), seo.questions(main_html)],
    )


def render_site_js(dl: dict) -> str:
    apps_js = {}
    for a in APPS_META:
        key = a["key"]
        info = dl["apps"][key]
        apps_js[key] = {
            "tag": info["tag"],
            "color": a["color"],
            "btnColor": a["btn_color"],
            "icon": f"img/{a['slug']}.svg",
            "arName": a["ar"],
            "enName": a["en"],
            "arRole": a["ar_role"],
            "enRole": a["en_role"],
            "checksums": info["checksums"],
            "files": {os_key: {"url": f["url"], "bytes": f["bytes"]} for os_key, f in info["files"].items()},
        }
    dl_obj = {"web": dl["web"], "apps": apps_js}
    tpl = (HERE / "site.js").read_text(encoding="utf-8")
    out = tpl.replace("/* DOWNLOADS_JSON */null", json.dumps(dl_obj, indent=2, ensure_ascii=False))
    return out.replace("/* SHOT_META_JSON */{}", json.dumps(build_shot_meta(), indent=2, ensure_ascii=False))


def write_files(directory: Path, files: dict[str, Path | str | bytes], check: bool, only: tuple[str, ...] = ("",)) -> None:
    """Write files. A file that is no longer generated is removed, or reported by check,
    under the folders in only."""
    if directory != SITE:
        stale = [
            p for p in directory.rglob("*")
            if p.is_file() and p.name != STATE and not {".wrangler", "node_modules"} & set(p.relative_to(directory).parts)
            and p.relative_to(directory).as_posix().startswith(only) and p.relative_to(directory).as_posix() not in files
        ]
        if check and stale:
            raise SystemExit(f"Unexpected files in {directory}: {sorted(p.name for p in stale)}")
        for p in stale:
            p.unlink()
    elif check:
        existing = {
            p.relative_to(directory).as_posix()
            for p in directory.rglob("*")
            if p.is_file() and ".wrangler" not in p.parts
        }
        keep_extra = {"downloads.json", "wrangler.jsonc", "_headers", ".assetsignore", STATE} if directory == SITE else set()
        extra = existing - set(files.keys()) - keep_extra
        if extra:
            raise SystemExit(f"Unexpected files in {directory}: {sorted(extra)}")
    for rel, source in files.items():
        dest = directory / rel
        content = source.read_bytes() if isinstance(source, Path) else source.encode("utf-8") if isinstance(source, str) else source
        if check:
            actual = dest.read_bytes() if dest.exists() else b""
            if dest.suffix not in (".webp", ".png", ".svg"):
                actual = actual.replace(b"\r\n", b"\n")
                content = content.replace(b"\r\n", b"\n")
            if dest.name == "sitemap.xml":  # publish.py adds the dates.
                actual = re.sub(rb"<lastmod>.*?</lastmod>", b"", actual)
            if actual != content:
                raise SystemExit(f"Stale {dest}. Run python scripts/site/apps.py")
        else:
            dest.parent.mkdir(parents=True, exist_ok=True)
            dest.write_bytes(content)


def build(check: bool = False) -> None:
    dl = json.loads(DATA.read_text(encoding="utf-8"))
    site_css = HERE / "site.css"
    site_js_str = render_site_js(dl)
    headers_src = SITE / "_headers"
    ignore_src = SITE / ".assetsignore"
    bareed_cfg = next(c for c in APP_PAGES if c["slug"] == "bareed")

    # 1. Main suite site: website/ (maktab.hamzalabs.dev)
    suite_files: dict[str, Path | str] = {"site.css": site_css, "site.js": site_js_str}
    for lang, top in (("ar", ""), ("en", "en/")):
        suite_files |= {
            f"{top}index.html": render_home_html(dl, lang),
            f"{top}web/index.html": render_web_html(lang),
            f"{top}downloads/index.html": render_downloads_html(dl, lang),
            f"{top}help/index.html": render_help_html(lang),
            f"{top}bareed/index.html": render_app_page_html(bareed_cfg, dl, suite_ctx("bareed", lang)),
            f"{top}404.html": render_missing_html(lang),
        }
    suite_files |= seo.site_files("maktab", suite_files)
    for svg in IMG_SRC.glob("*.svg"):
        suite_files[f"img/{svg.name}"] = svg
    for webp in IMG_SRC.glob("*.webp"):
        if webp.name.startswith("cover-3d-"):
            continue
        suite_files[f"img/{webp.name}"] = webp
    for png in IMG_SRC.glob("og-*.png"):
        suite_files[f"img/{png.name}"] = png
    write_files(SITE, suite_files, check)

    # 2. Five standalone app sites: sites/<slug>/ (<slug>.hamzalabs.dev with / and /ar/)
    for cfg in APP_PAGES:
        slug = cfg["slug"]
        if slug not in STANDALONE_SLUGS:
            continue
        meta = APPS_BY_SLUG[slug]
        files: dict[str, Path | str] = {
            "_headers": headers_src,
            ".assetsignore": ignore_src,
            "site.css": site_css,
            "site.js": site_js_str,
            "index.html": render_app_page_html(cfg, dl, RouteCtx(slug, prefix="", fixed_lang="en", standalone_slug=slug)),
            "ar/index.html": render_app_page_html(cfg, dl, RouteCtx(slug, prefix="../", fixed_lang="ar", standalone_slug=slug)),
            "wrangler.jsonc": json.dumps({
                "name": slug + "-website",
                "compatibility_date": "2026-01-01",
                "workers_dev": False,
                "preview_urls": False,
                "routes": [{"pattern": slug + ".hamzalabs.dev", "custom_domain": True}],
                "assets": {"directory": ".", "not_found_handling": "404-page"},
            }, indent=2) + "\n",
            **guides.site_files(slug),
        }
        for svg in IMG_SRC.glob("*.svg"):
            files[f"img/{svg.name}"] = svg
        for s in ARTWORK_3D[slug]["sizes"]:
            files[f"img/{s['file']}"] = IMG_SRC / s["file"]
        for og_lang in ("ar", "en"):
            og_name = f"og-{slug}-{og_lang}.png"
            files[f"img/{og_name}"] = IMG_SRC / og_name
        for shot in meta["shots"]:
            for lang in ("ar", "en"):
                for mode in ("dark", "light"):
                    fname = f"{shot}-{lang}-{mode}.webp"
                    files[f"img/{fname}"] = IMG_SRC / fname
                    f2 = IMG_SRC / f"{shot}-{lang}-{mode}@2x.webp"
                    if f2.is_file():
                        files[f"img/{f2.name}"] = f2
        files |= seo.site_files(slug, files)
        write_files(SITES_DIR / slug, files, check, only=GENERATED)

    write_files(SITES_DIR / "bareed", bareed_guide_files(dl) if guides.published("bareed") else {}, check)


def bareed_guide_files(dl: dict, preview: bool = False) -> dict[str, Path | str | bytes]:
    """bareed.hamzalabs.dev comes from Bareed's repository. These routes run before it,
    for the guide only, so everything the guide needs is under /guide/."""
    assets = "guide/assets/"
    files: dict[str, Path | str | bytes] = {
        "_headers": SITE / "_headers",
        ".assetsignore": SITE / ".assetsignore",
        f"{assets}site.css": HERE / "site.css",
        f"{assets}site.js": render_site_js(dl),
        **{f"{assets}img/og-bareed-{lang}.png": IMG_SRC / f"og-bareed-{lang}.png" for lang in ("ar", "en")},
        "wrangler.jsonc": json.dumps({
            "name": "bareed-guide-website",
            "compatibility_date": "2026-01-01",
            "workers_dev": False,
            "preview_urls": False,
            "routes": [
                {"pattern": "bareed.hamzalabs.dev" + path, "zone_name": "hamzalabs.dev"}
                for path in ("/guide", "/guide/*", "/ar/guide", "/ar/guide/*")
            ],
            "assets": {"directory": ".", "not_found_handling": "404-page"},
        }, indent=2) + "\n",
        **guides.site_files("bareed", preview),
    }
    for svg in IMG_SRC.glob("*.svg"):
        files[f"{assets}img/{svg.name}"] = svg
    return files | seo.site_files("bareed", files)


def build_preview(out_dir: Path) -> None:
    """Build a flat clickable multi-page preview bundle (e.g., for Lawh)."""
    dl = json.loads(DATA.read_text(encoding="utf-8"))
    site_css = HERE / "site.css"
    site_js_str = render_site_js(dl)
    files: dict[str, Path | str] = {
        "index.html": render_home_html(dl, preview=True),
        "web.html": render_web_html(preview=True),
        "downloads.html": render_downloads_html(dl, preview=True),
        "help.html": render_help_html(preview=True),
        "site.css": site_css,
        "site.js": site_js_str,
    }
    for cfg in APP_PAGES:
        slug = cfg["slug"]
        files[f"{slug}.html"] = render_app_page_html(cfg, dl, RouteCtx(slug, prefix="", preview=True))
    for svg in IMG_SRC.glob("*.svg"):
        files[f"img/{svg.name}"] = svg
    for webp in IMG_SRC.glob("*.webp"):
        if webp.name.startswith("cover-3d-"):
            continue
        files[f"img/{webp.name}"] = webp
    for png in IMG_SRC.glob("og-*.png"):
        files[f"img/{png.name}"] = png
    write_files(out_dir, files, check=False)
    print(f"Built preview bundle ({len(files)} files) in {out_dir}")


if __name__ == "__main__":
    if "--preview" in sys.argv:
        idx = sys.argv.index("--preview")
        build_preview(Path(sys.argv[idx + 1]))
    else:
        build("--check" in sys.argv)
