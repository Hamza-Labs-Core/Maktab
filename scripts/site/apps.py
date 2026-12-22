# -*- coding: utf-8 -*-
"""Generate the Maktab suite website (website/) and five standalone app sites (sites/<app>/)."""
import json
import re
import sys
from pathlib import Path
from PIL import Image

from downloads import DATA, SITE
from pictures import PICTURES

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[1]
IMG_SRC = HERE / "img"
SITES_DIR = REPO / "sites"

MEASUREMENTS = json.loads((HERE / "measurements.json").read_text(encoding="utf-8"))
ARTWORK_3D = json.loads((HERE / "artwork3d.json").read_text(encoding="utf-8"))

# Use the complete compact window until an approved detail set is imported.
ROSOOM_DETAIL_READY = all(
    (IMG_SRC / f"rosoom-detail-{lang}-{theme}{suffix}.webp").is_file()
    for lang in ("ar", "en") for theme in ("dark", "light") for suffix in ("", "@2x")
)
ROSOOM_SECONDARY = "rosoom-detail" if ROSOOM_DETAIL_READY else "rosoom-compact"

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
        "shots": ["nosos", "nosos-report"],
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
        "shots": ["rosoom", "rosoom-compact"] + (["rosoom-detail"] if ROSOOM_DETAIL_READY else []),
    },
    {
        "key": "Wathaeq",
        "slug": "wathaeq",
        "ar": "وثائق",
        "en": "Wathaeq",
        "ar_role": "ملفات PDF",
        "en_role": "PDF Viewer",
        "ar_line": "اقرأ العقود وابحث فيها بالعربية وضع علامة مائية",
        "en_line": "Read PDFs, search in Arabic, and watermark a copy",
        "color": "var(--app-wathaeq)",
        "text_color": "var(--text-wathaeq)",
        "btn_color": "var(--btn-wathaeq)",
        "formats": ["PDF"],
        "ar_card_desc": "ابحث في النص العربي ودوّر الصفحات المائلة وأضف علامة مائية إلى نسخة PDF مستقلة تحفظ الأصل.",
        "en_card_desc": "Search Arabic text, rotate sideways pages, and watermark a separate PDF copy while keeping the original.",
        "shots": ["wathaeq", "wathaeq-detail"],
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
        "shots": ["bareed", "bareed-detail"],
    },
]

APPS_BY_SLUG = {a["slug"]: a for a in APPS_META}
STANDALONE_SLUGS = ("nosos", "jadawel", "shara2e7", "rosoom", "wathaeq")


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


def head_script(fixed_lang: str | None) -> str:
    theme_init = (
        "var q=p.get('theme');var s=localStorage.getItem('maktab_theme');"
        "var t=(q==='light'||q==='dark')?q:((s==='light'||s==='dark')?s:"
        "((window.matchMedia&&window.matchMedia('(prefers-color-scheme: light)').matches)?'light':'dark'));"
        "document.documentElement.setAttribute('data-theme',t);"
        "if(t==='light')document.documentElement.classList.add('theme-init');"
    )
    if fixed_lang:
        return f"<script>(function(){{try{{var p=new URLSearchParams(location.search);{theme_init}}}catch(e){{}}}})();</script>"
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
    ):
        self.active = active
        self.prefix = prefix
        self.fixed_lang = fixed_lang
        self.standalone_slug = standalone_slug
        self.preview = preview
        self.tr = make_tr(fixed_lang)

    @property
    def home_href(self) -> str:
        if self.preview:
            return "index.html"
        if self.standalone_slug:
            return "https://maktab.hamzalabs.dev/" + ("?lang=en" if self.fixed_lang == "en" else "")
        return self.prefix or "./"

    @property
    def web_href(self) -> str:
        if self.preview:
            return "web.html"
        if self.standalone_slug:
            return "https://maktab.hamzalabs.dev/web/" + ("?lang=en" if self.fixed_lang == "en" else "")
        return f"{self.prefix}web/"

    @property
    def downloads_href(self) -> str:
        if self.preview:
            return "downloads.html"
        if self.standalone_slug:
            return "https://maktab.hamzalabs.dev/downloads/" + ("?lang=en" if self.fixed_lang == "en" else "")
        return f"{self.prefix}downloads/"

    @property
    def help_href(self) -> str:
        if self.preview:
            return "help.html"
        if self.standalone_slug:
            return "https://maktab.hamzalabs.dev/help/" + ("?lang=en" if self.fixed_lang == "en" else "")
        return f"{self.prefix}help/"

    def app_href(self, slug: str) -> str:
        if self.preview:
            return f"{slug}.html"
        if self.standalone_slug:
            if slug == self.standalone_slug:
                return "./"
            if slug == "bareed":
                return "https://maktab.hamzalabs.dev/bareed/" + ("?lang=en" if self.fixed_lang == "en" else "")
            return f"https://{slug}.hamzalabs.dev/{'ar/' if self.fixed_lang == 'ar' else ''}"
        if slug == "bareed":
            return f"{self.prefix}bareed/"
        return f"https://{slug}.hamzalabs.dev/ar/"

    def app_link_attrs(self, slug: str) -> str:
        if self.standalone_slug:
            return ""
        return f' data-app-site="{slug}"'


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
        <a class="brand" href="./" aria-current="page">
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
        cur = ' aria-current="page"' if ctx.active == a["slug"] else ""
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
        lang_control = '<a class="chip-btn" id="lang-toggle" href="ar/" hreflang="ar" lang="ar" aria-label="التبديل إلى اللغة العربية">العربية</a>'
    elif ctx.fixed_lang == "ar":
        lang_control = '<a class="chip-btn" id="lang-toggle" href="../" hreflang="en" lang="en" aria-label="Switch language to English">English</a>'
    else:
        lang_control = '<button type="button" class="chip-btn" id="lang-toggle" aria-label="Switch language to English"><span id="lang-toggle-text">English</span></button>'

    nav_aria = 'aria-label="Primary navigation"' if ctx.fixed_lang == "en" else 'aria-label="التنقل الرئيسي" data-aria-ar="التنقل الرئيسي" data-aria-en="Primary navigation"'
    menu_aria = 'aria-label="Open menu"' if ctx.fixed_lang == "en" else 'aria-label="فتح القائمة" data-aria-ar="فتح القائمة" data-aria-en="Open menu"'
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
        </div>
        <a class="nav-link" href="{ctx.web_href}"{' aria-current="page"' if ctx.active == 'web' else ''}>
          <span>{tr("مكتب على الويب", "Maktab on the web", False)}</span>
          <span class="nav-dev-tag">{tr("قيد التطوير", "In development", False)}</span>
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
          <div class="mobile-links">
            <a href="{ctx.home_href}"><span>{tr("الرئيسية", "Home", False)}</span></a>
            <a href="{ctx.web_href}">
              <span>{tr("مكتب على الويب", "Maktab on the web", False)}</span>
              <span class="nav-dev-tag">{tr("قيد التطوير", "In development", False)}</span>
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
    bareed_ext = "https://bareed.hamzalabs.dev/ar/" if ctx.fixed_lang == "ar" else "https://bareed.hamzalabs.dev/"
    bareed_attr = "" if ctx.fixed_lang else " data-bareed-site"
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
          <h3>{tr("التطبيقات", "Apps", False)}</h3>
          <ul>
{app_links}
          </ul>
        </div>

        <div class="footer-col">
          <h3>{tr("الويب والتنزيل", "Web & Downloads", False)}</h3>
          <ul>
            <li><a href="{ctx.web_href}">{tr("مكتب على الويب — قيد التطوير", "Maktab on the web — In development", False)}</a></li>
            <li><a href="{ctx.downloads_href}">{tr("التنزيل لكل الأنظمة", "Downloads for all systems", False)}</a></li>
            <li><a href="{bareed_ext}"{bareed_attr} rel="noopener noreferrer">{tr("موقع تطبيق «بريد»", "Bareed website")}</a></li>
          </ul>
        </div>

        <div class="footer-col">
          <h3>{tr("المساعدة والمصدر", "Help & Source", False)}</h3>
          <ul>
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

    host = f"https://{ctx.standalone_slug}.hamzalabs.dev" if ctx.standalone_slug else "https://maktab.hamzalabs.dev"
    og_file = og_image or (f"og-{ctx.standalone_slug}-{lang}.png" if ctx.standalone_slug else "og-maktab.png")
    og_url = f"{host}/img/{og_file}"
    preload_line = f"\n  {preload_html}" if preload_html else ""

    return f"""<!DOCTYPE html>
<html lang="{lang}" dir="{direction}" data-theme="dark">
<head>
  <meta charset="UTF-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1.0" />
  <title>{title}</title>
  <meta name="description" content="{desc}" />
  <meta property="og:type" content="website" />
  <meta property="og:title" content="{title}" />
  <meta property="og:description" content="{desc}" />
  <meta property="og:image" content="{og_url}" />
  <meta property="og:image:width" content="1200" />
  <meta property="og:image:height" content="630" />
  <meta name="twitter:card" content="summary_large_image" />
  <meta name="twitter:image" content="{og_url}" />
  <link rel="icon" type="image/svg+xml" href="{p}img/{icon}.svg" />{preload_line}
  {head_script(ctx.fixed_lang)}
  <link rel="stylesheet" href="{p}site.css" />
</head>
<body {' '.join(body_attrs)}>
{render_header(ctx)}
  <main id="main">
{main_html}
  </main>
{render_footer(ctx)}
  <script src="{p}site.js"></script>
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
          <h2>{tr("زمن فتح الملفات الكبيرة على لينكس", "Opening large files on Linux", False)}</h2>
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
    bareed_ext = "https://bareed.hamzalabs.dev/ar/" if ctx.fixed_lang == "ar" else "https://bareed.hamzalabs.dev/"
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
        "title_ar": "نصوص — اكتب مستنداتك بالعربية والإنجليزية",
        "title_en": "Nosos — Write in Arabic and English on one page",
        "h1_ar": "نصوص — اكتب بلغتين في صفحة واحدة.",
        "h1_en": "Nosos — Write in two languages on one page.",
        "lead_ar": "افتح ملفات DOCX وODT على جهازك دون حساب ودون اتصال، واضبط اتجاه كل فقرة على حدة، واحفظ بصيغة DOCX أو صدّر النص.",
        "lead_en": "Open local DOCX and ODT files offline with no account, set direction paragraph by paragraph, save as DOCX, or export clean text.",
        "facts": [
            ("يعمل على جهازك دون اتصال", "Works offline on your device"),
            ("اتجاه مستقل لكل فقرة", "Independent paragraph direction"),
            ("رخصة MPL-2.0", "MPL-2.0 open source"),
            ("Windows · macOS · Linux", "Windows · macOS · Linux"),
        ],
        "hero_alt_ar": "تطبيق نصوص يعرض تقرير مبيعات دار الخزف مع مخطط المستند المرقّم وأزرار اتجاه الفقرة والمحاذاة",
        "hero_alt_en": "Nosos editing the Loom Yard workshop sales report with the numbered outline and paragraph direction and alignment buttons",
        "hero_cap_ar": "تقرير «دار الخزف» في «نصوص» مع مخطط المستند المرقّم وأزرار الاتجاه والمحاذاة",
        "hero_cap_en": "Loom Yard report in Nosos with numbered outline, direction, and alignment buttons",
        "splits": [
            {
                "k_ar": "صفحة منسّقة باللغتين",
                "k_en": "Clean bilingual pages",
                "h_ar": "جداول وعناوين واقتباسات بترتيب سليم من اليمين إلى اليسار",
                "h_en": "Tables, headings, and callouts lined up in both directions",
                "p_ar": "اكتب الفقرة العربية من اليمين وأضف إليها ملخّصًا أو عنوانًا بالإنجليزية من اليسار في الصفحة نفسها، مع جدول واضح واقتباس مميّز وتعداد نقطي.",
                "p_en": "Start an Arabic paragraph on the right and an English note on the left on the same page, with clean tables, callouts, and bullet lists.",
                "bullets": [
                    ("اتجاه مستقل لكل فقرة بين اليمين واليسار دون إفساد بقية الصفحة.", "Switch RTL and LTR paragraph by paragraph without shifting other blocks."),
                    ("مخطط مستند مرقّم ومصغّرات صفحات للتنقّل بين أقسام التقرير.", "Numbered document outline and page thumbnails to jump across report sections."),
                    ("ورقة داكنة مريحة للقراءة ليلًا مع زر للتبديل إلى صفحة بيضاء عند الحاجة.", "Dark page view in dark mode, plus a one-click white page toggle."),
                ],
                "shot": "nosos-report",
                "arabic_claim": True,
                "alt_ar": "صفحة تقرير دار الخزف النهائية بجدول المبيعات حسب الفرع",
                "alt_en": "Finished Arabic right-to-left report page in Nosos (دار الخزف / Clay Studio) with English subtitle, table, and callout",
                "cap_ar": "التقرير النهائي داخل «نصوص» مع الجدول والعناوين",
                "cap_en": "Arabic right-to-left report page with English subtitle, table, and callout in Nosos",
                "cap_tag": "Nosos · DOCX",
            },
        ],
        "more_h_ar": "القوائم والجداول والتصدير",
        "more_h_en": "Lists, tables, and export",
        "cards": [
            {"h_ar": "القوائم باللغة التي تفضّلها", "h_en": "Menus in the language you prefer", "p_ar": "بدّل قوائم التطبيق بين العربية والإنجليزية في أي وقت، ويبقى مستندك واتجاه فقراته كما كتبته.", "p_en": "Switch the app's menus between Arabic and English anytime. Your document stays as you wrote it."},
            {"h_ar": "تصدير النص بصيغة Markdown أو HTML", "h_en": "Export text as Markdown or HTML", "p_ar": "استخرج كلمات التقرير وحدها بصيغة Markdown أو HTML أو كنص عادي دون تخطيط الصفحات.", "p_en": "Take just the words from a report as Markdown, HTML, or plain text without page layout."},
            {"h_ar": "أوامر سريعة عبر Ctrl+K", "h_en": "Find any command with Ctrl+K", "p_ar": "اضغط Ctrl+K وابحث عن الأمر الذي تريده، واستخدم F12 للحفظ باسم مع اختصارات التنسيق المعتادة.", "p_en": "Press Ctrl+K to run commands by name, and use F12 for Save As alongside standard text shortcuts."},
            {"h_ar": "تحرير المستندات دون اتصال", "h_en": "Edit documents offline", "p_ar": "لا حاجة لتسجيل الدخول أو رفع ملفاتك إلى الإنترنت؛ افتح المستند وعدّله واحفظه مباشرة على جهازك.", "p_en": "No account or upload needed. Open, edit, and save files straight on your own device."},
        ],
        "fmt_h_ar": "ما يفتحه «نصوص» وما يحفظه",
        "fmt_h_en": "What Nosos opens and saves",
        "supported": [
            ("الفتح", "Open", "ملفات DOCX وODT على جهازك دون اتصال.", "Local DOCX and ODT files offline."),
            ("الحفظ", "Save", "يحفظ المستند بصيغة DOCX.", "Saves documents as DOCX."),
            ("تصدير النص", "Text export", "يصدّر النص بصيغة Markdown أو HTML أو نص عادي.", "Exports text as Markdown, HTML, or plain text."),
            ("التحديث", "Updates", "محدّث مدمج يتصل بالإنترنت عند جلب تحديث فقط.", "Built-in updater connects only when fetching an update."),
        ],
        "limits": [
            ("ملفات ODT", "ODT files", "بعض ملفات ODT المعقّدة قد لا تتحوّل كما هي؛ راجع النسخة المحفوظة بصيغة DOCX قبل إرسالها.", "Some complex ODT files do not convert cleanly yet; check the saved DOCX copy before sending."),
            ("تصدير النص", "Text export", "تصدير Markdown وHTML والنص العادي يحفظ الكلمات وحدها دون تخطيط الصفحات.", "Markdown, HTML, and plain text exports keep words only, without page layout."),
        ],
        "shortcuts": [
            ("F12", "حفظ باسم", "Save As"),
            ("Ctrl+B", "خط عريض", "Bold"),
            ("Ctrl+I", "خط مائل", "Italic"),
            ("Ctrl+U", "تسطير", "Underline"),
            ("Ctrl+Z", "تراجع", "Undo"),
            ("Ctrl+K", "بحث أو أمر سريع", "Find a command"),
        ],
        "faqs": [
            ("هل يفتح «نصوص» ملفات DOCX وODT دون اتصال؟", "Does Nosos open DOCX and ODT offline?", "نعم، تفتح ملفاتك المحلية وتعدّلها وتحفظها دون حساب ودون اتصال.", "Yes. Local files open, edit, and save offline without an account."),
            ("هل يحفظ تصدير Markdown أو HTML شكل الصفحة؟", "Do Markdown and HTML exports keep page layout?", "لا، هذه الصيغ تستخرج النص وحده. للاحتفاظ بتنسيق المستند كاملًا احفظه بصيغة DOCX.", "No, they export text only. Save as DOCX to keep formatting and tables."),
            ("كيف أبدّل بين الصفحة الداكنة والصفحة البيضاء؟", "Can I switch between a dark page and a white page?", "في المظهر الداكن يوجد زر «صفحة بيضاء» في الشريط العلوي للتبديل بنقرة واحدة.", "In dark mode, use the White page button in the title bar to switch with one click."),
        ],
    },
    {
        "key": "Jadawel",
        "slug": "jadawel",
        "cards_first": True,
        "title_ar": "جداول — أوراق عمل من اليمين إلى اليسار",
        "title_en": "Jadawel — Right-to-left spreadsheets",
        "h1_ar": "جداول — تابع الأرقام من اليمين إلى اليسار.",
        "h1_en": "Jadawel — Track figures right to left.",
        "lead_ar": "اضبط اتجاه كل ورقة عمل على حدة، واعرض التواريخ بتقويم أم القرى، واستخدم شريط الصيغ وتجميد الأجزاء، واحفظ ملفات XLSX على جهازك.",
        "lead_en": "Set each sheet's direction independently, display dates in the Umm al-Qura calendar, use formulas and frozen panes, and save XLSX workbooks locally.",
        "facts": [
            ("العمود A على اليمين", "Column A on the right"),
            ("تقويم أم القرى مدمج", "Built-in Umm al-Qura dates"),
            ("رخصة MPL-2.0", "MPL-2.0 open source"),
            ("Windows · macOS · Linux", "Windows · macOS · Linux"),
        ],
        "hero_arabic_claim": True,
        "hero_alt_ar": "ورقة مبيعات الفروع بالعربية مع العمود A على اليمين وتحديد خلية الإجمالي E15",
        "hero_alt_en": "Arabic sales sheet with column A on the right and the total in E15 selected",
        "hero_cap_ar": "تجمع الصيغة في E15 مبيعات الفروع خلال الربع الأول.",
        "hero_cap_en": "The formula in E15 adds up first-quarter sales across branches.",
        "more_h_ar": "الأعمدة والتاريخ الهجري والبحث",
        "more_h_en": "Columns, Hijri dates, and search",
        "cards": [
            {"h_ar": "العمود A على اليمين لكل ورقة عربية", "h_en": "Column A on the right for Arabic sheets", "p_ar": "ضع أسماء الفروع على اليمين واقرأ المبيعات والهوامش إلى يسارها، مع إبقاء أوراق أخرى من اليسار إلى اليمين في المصنّف نفسه.", "p_en": "Keep Arabic branch names on the right and figures to their left, while keeping LTR sheets in the same workbook."},
            {"h_ar": "التاريخ الهجري جزء من التطبيق", "h_en": "Umm al-Qura dates built in", "p_ar": "نسّق تواريخ الخلايا بتقويم أم القرى مباشرة دون إضافات خارجية أو اتصال بالإنترنت.", "p_en": "Format dates in the Umm al-Qura calendar directly with no add-ins or internet needed."},
            {"h_ar": "البحث عن أي أمر بـ Ctrl+K", "h_en": "Find any command with Ctrl+K", "p_ar": "اضغط Ctrl+K واكتب اسم الأمر الذي تريده بدل البحث في القوائم.", "p_en": "Press Ctrl+K and type the command name instead of hunting through menus."},
            {"h_ar": "تصدير إلى CSV وTSV", "h_en": "Export CSV and TSV", "p_ar": "احفظ مصنّف XLSX كاملًا، أو صدّر قيم الورقة النشطة إلى CSV أو TSV عند نقل البيانات.", "p_en": "Save complete XLSX workbooks, or export the active sheet's values to CSV or TSV."},
        ],
        "splits": [
            {
                "k_ar": "تقويم أم القرى",
                "k_en": "Umm al-Qura calendar",
                "h_ar": "اعرض موعد سداد الفاتورة بالهجري والميلادي",
                "h_en": "See each invoice deadline in both calendars",
                "p_ar": "في ورقة الفواتير العربية، يعرض العمود C تاريخ الاستحقاق بالهجري ويعرض العمود D اليوم نفسه بالميلادي.",
                "p_en": "In this Arabic invoice sheet, column C shows the Hijri due date. Column D shows the same day in the Gregorian calendar.",
                "bullets": [
                    ("حدّد خلية تاريخ واختر «تاريخ هجري» من شريط الأدوات.", "Select a date cell and choose Hijri date in the toolbar."),
                    ("عدّل التاريخ الميلادي في شريط الصيغة لتحديث التاريخ الهجري في الخلية.", "Edit the Gregorian date in the formula bar to update the Hijri date in the cell."),
                ],
                "shot": "jadawel-hijri",
                "arabic_claim": True,
                "alt_ar": "جدول فواتير عربي يعرض تاريخ الاستحقاق الهجري في الخلية C3 والتاريخ الميلادي في شريط الصيغة",
                "alt_en": "Arabic invoice sheet with a Hijri date selected in C3 and its Gregorian date in the formula bar",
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
            ("التقويم", "Calendar", "تواريخ ميلادية وتقويم أم القرى الهجري.", "Gregorian and Umm al-Qura Hijri date formats."),
        ],
        "limits": [
            ("ملفات CSV وTSV", "CSV & TSV export", "التصدير بصيغة CSV أو TSV يحفظ قيم الورقة الحالية فقط، من دون الصيغ أو التنسيق أو بقية الأوراق.", "CSV and TSV save only the active sheet's values, without formulas, formatting, or other sheets."),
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
            ("ما الذي يُحفظ في ملف CSV؟", "What does CSV export save?", "يحفظ قيم الورقة النشطة وحدها. للاحتفاظ بالصيغ والتنسيق وكل الأوراق احفظ بصيغة XLSX.", "Only the active sheet's values. Save as XLSX to keep all sheets, formulas, and styling."),
        ],
    },
    {
        "key": "Shara2e7",
        "slug": "shara2e7",
        "title_ar": "شرائح — صمّم عروضك من اليمين وقدّمها بملاحظاتك",
        "title_en": "Shara2e7 — Build Arabic slides and present with private notes",
        "h1_ar": "شرائح — صمّم عروضك وقدّمها بملاحظاتك وحدك.",
        "h1_en": "Shara2e7 — Build slides right to left and present with notes.",
        "lead_ar": "اضبط اتجاه العناوين والقوائم العربية من اليمين إلى اليسار، واكتب ملاحظاتك أسفل كل شريحة، واعرض الشرائح للجمهور في نافذة مستقلة.",
        "lead_en": "Align Arabic headings and lists right to left, keep speaker notes under each slide, and present to an audience window while your notes stay private.",
        "facts": [
            ("التعداد العربي من اليمين", "Right-to-left Arabic lists"),
            ("ملاحظات متحدث مستقلة", "Private speaker notes"),
            ("رخصة MPL-2.0", "MPL-2.0 open source"),
            ("Windows · macOS · Linux", "Windows · macOS · Linux"),
        ],
        "hero_arabic_claim": True,
        "hero_alt_ar": "تطبيق شرائح يعرض شريحة نتائج الربع الثالث من اليمين إلى اليسار مع قائمة الشرائح وملاحظات المتحدث",
        "hero_alt_en": "Arabic right-to-left quarterly results slide deck in Shara2e7 with six slides and speaker notes",
        "hero_cap_ar": "محرّر «شرائح» مع قائمة الشرائح الست وشريط ملاحظات المتحدث",
        "hero_cap_en": "Arabic right-to-left deck in Shara2e7 with six slides and the speaker notes bar",
        "splits": [
            {
                "k_ar": "شرائح الأرقام والنتائج",
                "k_en": "Metrics & results",
                "h_ar": "اعرض أرقامك في بطاقات واضحة من اليمين إلى اليسار",
                "h_en": "Show key figures in clean right-to-left cards",
                "p_ar": "رتّب العناوين والبطاقات والتعداد النقطي والرقمي من يمين الشريحة، وانتقل بين شرائح العرض الست من الشريط الجانبي.",
                "p_en": "Place headings, metric cards, and Arabic bullets starting from the right, and reorder or duplicate slides from the slide rail.",
                "bullets": [
                    ("النقاط وأرقام القائمة تظهر على يمين النص العربي تلقائيًا.", "Bullets and list numbers sit on the right of Arabic text."),
                    ("أخفِ أي شريحة غير جاهزة ليتخطاها العرض تلقائيًا.", "Hide draft slides so presentation mode skips them automatically."),
                    ("احفظ عرضك بصيغة PPTX على جهازك دون اتصال.", "Save your deck as PPTX locally without an internet connection."),
                ],
                "shot": "shara2e7-slide2",
                "arabic_claim": True,
                "alt_ar": "شريحة حصيلة الرحلات المسائية بثلاث بطاقات أرقام",
                "alt_en": "Arabic right-to-left evening service slide in Shara2e7 with three metric cards",
                "cap_ar": "شريحة حصيلة الرحلات المسائية في «شرائح»",
                "cap_en": "Arabic right-to-left evening service metrics slide in Shara2e7",
                "cap_tag": "Shara2e7 · Slide 2",
            },
            {
                "k_ar": "المراحل والجدول الزمني",
                "k_en": "Timelines & milestones",
                "h_ar": "خط زمني واضح يقرؤه الجمهور من اليمين إلى اليسار",
                "h_en": "Milestones laid out cleanly for the whole room",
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
                "h_ar": "مقارنات واضحة على شاشة الجمهور وملاحظاتك على شاشتك",
                "h_en": "Clear charts for the audience, private notes for you",
                "p_ar": "عند بدء العرض يرى الجمهور الشريحة وحدها في نافذة العرض، بينما ترى أنت ملاحظات المتحدث والشريحة التالية.",
                "p_en": "During presentation, the audience window shows only the slide while you read your notes and preview what comes next.",
                "bullets": [
                    ("قراءة مريحة للأعمدة والنسب باللغتين وفي المظهرين الداكن والفاتح.", "Readable bar charts and totals in Arabic and English, dark and light."),
                    ("يفتح عروض PPTX من جهازك مباشرة فلا يتوقف عرضك إذا انقطعت الشبكة.", "Opens local PPTX decks directly so weak meeting-room Wi-Fi never stops your talk."),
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
        "more_h_ar": "الملاحظات والتقديم دون اتصال",
        "more_h_en": "Speaker notes and offline presenting",
        "cards": [
            {"h_ar": "ملاحظاتك لك وحدك", "h_en": "Your notes stay with you", "p_ar": "اكتب نقاط حديثك أسفل الشريحة؛ يرى الجمهور الشريحة فقط بينما تتابع ملاحظاتك والشريحة القادمة.", "p_en": "Write speaker cues below each slide; the audience sees only the slide while you follow your notes."},
            {"h_ar": "تدرّب من أي شريحة", "h_en": "Rehearse from any slide", "p_ar": "اضغط Shift+F5 لتبدأ العرض من الشريحة التي تعدّلها الآن لا من البداية.", "p_en": "Press Shift+F5 to start right where you are instead of from slide one."},
            {"h_ar": "يعمل دون اتصال في قاعة العرض", "h_en": "Present offline anywhere", "p_ar": "افتح ملف PPTX من جهازك وقدّمه بثقة دون الحاجة إلى إنترنت أو حساب.", "p_en": "Open local PPTX files and present without depending on an internet connection."},
        ],
        "fmt_h_ar": "ما يفتحه «شرائح» وما يحفظه",
        "fmt_h_en": "What Shara2e7 opens and saves",
        "supported": [
            ("الفتح", "Open", "عروض PPTX وملفات ODP على جهازك.", "Local PPTX decks and ODP files."),
            ("الحفظ", "Save", "يحفظ نسخة بصيغة PPTX.", "Saves decks as PPTX."),
            ("العرض", "Presenting", "وضع العرض بـ F5 وShift+F5، تخطّي الشرائح المخفية، وملاحظات المتحدث.", "F5 / Shift+F5 show mode, skip hidden slides, and speaker notes."),
        ],
        "limits": [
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
            ("هل تظهر ملاحظات المتحدث للجمهور؟", "Can the audience see my speaker notes?", "لا، تبقى الملاحظات في نافذتك وحدك بينما يرى الجمهور الشريحة فقط.", "No. Notes stay on your screen while the audience window shows only the slide."),
            ("هل يتخطّى العرض الشرائح المخفية؟", "Are hidden slides skipped during a presentation?", "نعم، أي شريحة تخفيها في قائمة الشرائح تُتخطّى تلقائيًا عند بدء العرض.", "Yes. Any slide marked hidden is skipped automatically when presenting."),
        ],
    },
    {
        "key": "Rosoom",
        "slug": "rosoom",
        "title_ar": "رسوم — ارسم مسارات العمل والموافقات بالعربية",
        "title_en": "Rosoom — Draw Arabic and English workflows",
        "h1_ar": "رسوم — ارسم مسارات العمل بأسهم وتسميات عربية.",
        "h1_en": "Rosoom — Draw Arabic and English workflows.",
        "lead_ar": "ارسم مخططات الموافقات والإجراءات من اليمين إلى اليسار بأسهم منحنية وطبقات ومحاذاة ذكية، واحفظ ملفات .drawio أو صدّر SVG وPNG.",
        "lead_en": "Map approval workflows right to left with curved connectors, layers, and smart guides—saving .drawio files locally or exporting SVG and PNG.",
        "facts": [
            ("يفتح ويحفظ ملفات .drawio", "Opens & saves .drawio files"),
            ("أسهم منحنية وطبقات ومحاذاة ذكية", "Curved connectors, layers & smart guides"),
            ("تصدير SVG وPNG", "SVG & PNG export"),
            ("رخصة MPL-2.0", "MPL-2.0 open source"),
        ],
        "hero_arabic_claim": True,
        "hero_alt_ar": "تطبيق رسوم يعرض مخطط اعتماد العقود بأسهم منحنية وتسميات عربية وطبقات",
        "hero_alt_en": "Arabic right-to-left contract approval workflow in Rosoom with curved connectors, Arabic labels, and layers",
        "hero_cap_ar": "مخطط اعتماد العقود في «رسوم» مع الطبقات والمحاذاة الذكية",
        "hero_cap_en": "Arabic right-to-left contract approval workflow in Rosoom with layers and smart guides",
        "splits": [
            {
                "k_ar": "تسميات القرار والتفاصيل",
                "k_en": "Decision branches & detail",
                "h_ar": "سمِّ مسارات القرار بالعربية وقرّب لتضبط كل وصلة",
                "h_en": "Label decision branches in Arabic and zoom in on every link",
                "p_ar": "ضع «نعم» و«إعادة» مباشرة على الأسهم المنحنية أو المتقطّعة، واضبط النص الرئيسي والسطر الثاني والأبعاد والحدود من لوحة الخصائص الجانبية.",
                "p_en": "Place labels like نعم and إعادة right on curved or dashed connectors, and fine-tune subtitles, size, and stroke colors from the inspector.",
                "bullets": [
                    ("اتجاه نص مستقل لكل شكل حتى تجمع العربية والمصطلحات الإنجليزية في مخطط واحد.", "Independent text direction per shape so Arabic steps and English terms sit cleanly together."),
                    ("طبقات منفصلة للعناصر الأساسية ولموصلات التدفق مع خيارات الإخفاء والقفل.", "Separate layers for shapes and flow connectors with hide and lock controls."),
                    ("موصلات منحنية ومحاذاة ذكية تحافظ على استقامة الأشكال تلقائيًا.", "Curved bezier connectors and smart guides keep shapes aligned."),
                ],
                "shot": ROSOOM_SECONDARY,
                "arabic_claim": True,
                "alt_ar": "مخطط لمساري المراجعة القانونية والمالية وسهم القرار في تطبيق رسوم",
                "alt_en": "Arabic approval diagram in Rosoom showing المراجعة القانونية (Legal review), المراجعة المالية (Financial review), اعتماد؟ (Approve?), and نعم / إعادة connectors",
                "cap_ar": "تفاصيل مساري المراجعة وأسهم القرار في «رسوم»",
                "cap_en": "Arabic review stages and نعم / إعادة decision connectors in Rosoom",
                "cap_tag": "Rosoom · .drawio",
            },
        ],
        "more_h_ar": "الأشكال والوصلات والتصدير",
        "more_h_en": "Shapes, connectors, and export",
        "cards": [
            {"h_ar": "ارسم من لوحة المفاتيح", "h_en": "Draw from the keyboard", "p_ar": "اضغط R للمستطيل، وD لمُعيّن القرار، وC للتوصيل بينهما دون التنقل المستمر بالفأرة.", "p_en": "Press R for a rectangle, D for a diamond, and C to connect them without leaving the keyboard."},
            {"h_ar": "لغتان في مخطط واحد", "h_en": "Two languages in one diagram", "p_ar": "اكتب خطوات العمل بالعربية وأبقِ أسماء الأنظمة والمصطلحات التقنية بالإنجليزية دون انكسار.", "p_en": "Write workflow steps in Arabic and keep technical terms in English without broken alignment."},
            {"h_ar": "تصدير متجهي SVG ونقطي PNG", "h_en": "Export crisp SVG or PNG", "p_ar": "صدّر الصفحة الحالية بصيغة SVG للمستندات والويب أو بصيغة PNG للعروض التقديمية.", "p_en": "Export the current page as sharp vector SVG for docs and web, or PNG for slides."},
            {"h_ar": "ملفات .drawio على جهازك", "h_en": "Local .drawio files", "p_ar": "افتح مخططات draw.io ذات الأشكال المدعومة واحفظ كل الصفحات في ملف .drawio واحد دون حساب.", "p_en": "Open supported draw.io diagrams and save every page together in one .drawio file offline."},
        ],
        "fmt_h_ar": "ما يفتحه «رسوم» وما يحفظه",
        "fmt_h_en": "What Rosoom opens and saves",
        "supported": [
            ("الفتح", "Open", "مخططات .drawio التي تستخدم الأشكال المدعومة.", "Supported .drawio diagram files."),
            ("الحفظ", "Save", "يحفظ جميع الصفحات في ملف .drawio على جهازك.", "Saves all diagram pages in a .drawio file."),
            ("التصدير", "Export", "يصدّر صفحة واحدة بصيغة SVG أو PNG.", "Exports one page as SVG or PNG."),
        ],
        "limits": [
            ("التصدير لصفحة واحدة", "Single-page export", "التصدير بصيغة SVG أو PNG يحفظ صفحة واحدة في كل مرة. للاحتفاظ بكل الصفحات احفظ بصيغة .drawio.", "Export saves one page at a time as SVG or PNG. Save as .drawio to keep all pages."),
            ("الأشكال الخاصة", "Specialized shape libraries", "يدعم التطبيق الأشكال القياسية في draw.io؛ قد تُبسّط بعض مكتبات الأشكال الخاصة عند الفتح.", "Standard draw.io shapes open cleanly; specialized third-party shape packs may simplify."),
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
            ("كيف أرسم مخطط قرار؟", "How do I draw a flowchart?", "اضغط R لإضافة مستطيل، وD لإضافة مُعيّن قرار، وC لتوصيلهما.", "Press R for a rectangle, D for a decision diamond, and C to connect them."),
        ],
    },
    {
        "key": "Wathaeq",
        "slug": "wathaeq",
        "cards_first": True,
        "title_ar": "وثائق — اقرأ ملفات PDF وابحث فيها بالعربية",
        "title_en": "Wathaeq — Read PDFs, search in Arabic, and watermark a copy",
        "h1_ar": "وثائق — اقرأ ملفات PDF ونظّم صفحاتها بأمان.",
        "h1_en": "Wathaeq — Read PDFs, search in Arabic, and organize pages.",
        "lead_ar": "ابحث في النص العربي داخل ملفات PDF، ودوّر الصفحات المائلة، وأضف علامة مائية إلى نسخة مسوّدة، واحفظ نسخة PDF مستقلة تبقي ملفك الأصلي كما هو.",
        "lead_en": "Search Arabic text inside PDFs, rotate sideways pages, add a text watermark to a review copy, and save a separate PDF while keeping your original untouched.",
        "facts": [
            ("بحث عربي داخل PDF", "Arabic search inside PDFs"),
            ("يحفظ نسخة مستقلة تحمي الأصل", "Saves a separate copy"),
            ("رخصة MPL-2.0", "MPL-2.0 open source"),
            ("Windows · macOS · Linux", "Windows · macOS · Linux"),
        ],
        "hero_arabic_claim": True,
        "hero_alt_ar": "تطبيق وثائق يعرض عقد توريد أجهزة مختبرية بصيغة PDF مع مخطط الأقسام وشريط البحث العربي وزر الصفحة البيضاء",
        "hero_alt_en": "Wathaeq displaying an Arabic lab equipment supply contract PDF with outline, Arabic search bar, and optional dark page view in dark mode",
        "hero_cap_ar": "قراءة عقد PDF بالعربية في «وثائق» مع البحث العربي وخيار الصفحات الداكنة في المظهر الداكن",
        "hero_cap_en": "Reading an Arabic PDF in Wathaeq with Arabic search and optional dark pages in dark mode",
        "more_h_ar": "البحث والعلامة المائية والاقتصاص",
        "more_h_en": "Search, watermarks, and cropping",
        "cards": [
            {"h_ar": "ابحث بالعربية والإنجليزية", "h_en": "Search in Arabic and English", "p_ar": "اضغط Ctrl+F للعثور على أي كلمة داخل ملف PDF يحتوي على نص قابل للتحديد والتنقّل بين النتائج.", "p_en": "Press Ctrl+F to find words in any PDF with selectable text and step between matches."},
            {"h_ar": "ميّز نسخة المسوّدة بعلامة مائية", "h_en": "Mark a copy as a draft", "p_ar": "ضع علامة مائية نصية بالعربية أو الإنجليزية على صفحات النسخة الجديدة واختر درجة شفافيتها.", "p_en": "Put an Arabic or English text watermark on a review copy and choose its opacity."},
            {"h_ar": "أخفِ الهوامش الواسعة", "h_en": "Hide wide margins visually", "p_ar": "اقتصّ الصفحة إلى الجزء الذي تريد عرضه فقط. يُخفى الباقي ولا يُحذف من الملف.", "p_en": "Crop the page to the area you want to see. Content outside is hidden, not deleted."},
            {"h_ar": "احفظ نسخة مستقلة تحمي الأصل", "h_en": "Keep your original file untouched", "p_ar": "عند التدوير أو التنظيم أو إضافة علامة مائية يكتب التطبيق ملف PDF مستقلًا فلا يمسّ الملف الأصلي.", "p_en": "Rotating, reordering, or watermarking writes a separate PDF so the original stays safe."},
        ],
        "splits": [
            {
                "k_ar": "البحث والقراءة الليلية",
                "k_en": "Search & optional dark pages",
                "h_ar": "صفحات داكنة اختيارية في المظهر الداكن وبحث عربي دقيق",
                "h_en": "Optional dark pages in dark mode and Arabic search",
                "p_ar": "تبقى الصفحات البيضاء هي الافتراضية، وفي المظهر الداكن يمكنك تفعيل الصفحات الداكنة بثلاث درجات (رمادي، أزرق رمادي، بني دافئ) أو التبديل بـ Ctrl+Shift+9 أو <bdi dir=\"ltr\">⌘⇧9</bdi>، والبحث داخل النص بـ Ctrl+F.",
                "p_en": "White pages stay the default. In the dark theme, turn on optional dark pages in Graphite, Slate, or Warm charcoal—or toggle with Ctrl+Shift+9 / ⌘⇧9—and search text with Ctrl+F.",
                "bullets": [
                    ("الصفحات البيضاء افتراضية، وفي المظهر الداكن ثلاث درجات داكنة: رمادي وأزرق رمادي وبني دافئ.", "White pages stay the default; choose Graphite, Slate, or Warm charcoal in the dark theme."),
                    ("تدوير الصفحات الممسوحة بالعرض ومنظّم صفحات لترتيب الصفحات وحذف الزائدة في النسخة الجديدة.", "Rotate sideways scans and reorder or remove extra pages in the saved copy."),
                    ("يعمل على جهازك دون رفع عقودك أو ملفاتك إلى الإنترنت.", "Runs locally on your device without uploading contracts."),
                ],
                "shot": "wathaeq-detail",
                "arabic_claim": True,
                "alt_ar": "لقطة مقرّبة لعقد PDF عربي في تطبيق وثائق تُظهر شريط البحث العربي وأدوات التكبير وزر الصفحة البيضاء",
                "alt_en": "Close-up of an Arabic PDF contract in Wathaeq showing the Arabic search bar, zoom controls, White page button, and optional dark page view",
                "cap_ar": "لقطة مقرّبة لشريط البحث العربي وصفحة العقد في «وثائق» مع خيار الصفحات الداكنة",
                "cap_en": "Zoomed Arabic search bar and PDF contract in Wathaeq with optional dark pages",
                "cap_tag": "Wathaeq · 153% zoom",
            },
        ],
        "fmt_h_ar": "ما يفتحه «وثائق» وما يحفظه",
        "fmt_h_en": "What Wathaeq opens and saves",
        "supported": [
            ("الفتح", "Open", "ملفات PDF على جهازك دون اتصال.", "Local PDF files offline."),
            ("الحفظ", "Save", "يكتب نسخة PDF مستقلة بعد التنظيم أو التدوير أو العلامة المائية.", "Writes a separate PDF copy after organizing, rotating, or watermarking."),
            ("البحث", "Search", "بحث بالعربية والإنجليزية داخل النص القابل للتحديد.", "Arabic and English search across selectable text."),
        ],
        "limits": [
            ("الاقتصاص ليس طمسًا", "Cropping is not redaction", "الاقتصاص يخفي الهوامش ولا يحذف النص من داخل الملف، فلا تستخدمه لطمس معلومات حساسة.", "Cropping hides margins without deleting underlying text—never use it to redact sensitive data."),
            ("الصفحات المصوّرة", "Scanned pages", "لا يجري التطبيق تعرّفًا ضوئيًا (OCR) على الصفحات المصوّرة بالكامل.", "Image-only scans without selectable text are not searchable."),
        ],
        "shortcuts": [
            ("Ctrl+F", "بحث في المستند", "Find"),
            ("Ctrl+Shift+9", "تبديل الصفحة الداكنة والبيضاء (<bdi dir=\"ltr\">⌘⇧9</bdi>)", "Toggle dark/white pages (⌘⇧9)"),
            ("Ctrl+0", "ملاءمة العرض", "Fit width"),
            ("Ctrl++", "تكبير", "Zoom in"),
            ("Ctrl+-", "تصغير", "Zoom out"),
            ("Ctrl+K", "بحث أو أمر سريع", "Find a command"),
        ],
        "faqs": [
            ("هل يحذف الاقتصاص النص خارج الإطار؟", "Does cropping delete hidden text?", "لا، الاقتصاص يخفي الباقي عن العرض فقط ولا يحذفه من ملف PDF، فلا تعتمد عليه لإخفاء بيانات سرّية.", "No. Cropping only hides content from view; never rely on it to redact sensitive information."),
            ("هل يكتب «وثائق» فوق ملف PDF الأصلي؟", "Does Wathaeq overwrite my original PDF?", "لا، يحفظ نسخة PDF مستقلة حتى يبقى ملفك الأصلي كما هو.", "No. It saves a separate PDF copy so your original stays intact."),
            ("لماذا لا يجد البحث كلمات في ملف ممسوح ضوئيًا؟", "Why doesn't search match text in a scanned PDF?", "يعمل البحث على النص القابل للتحديد داخل الملف فقط، ولا يجري تعرّفًا ضوئيًا على الصور.", "Search matches selectable text layers; scanned images have no text layer."),
        ],
    },
    {
        "key": "Bareed",
        "slug": "bareed",
        "cards_first": True,
        "title_ar": "بريد — بريدك وتقويمك وقواعدك على جهازك",
        "title_en": "Bareed — Your mail, calendar, and rules on your device",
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
            {"h_ar": "بحث يعمل حتى في وضع الطيران", "h_en": "Search cached mail offline", "p_ar": "ابحث في رسائلك المحفوظة بالعربية بالتشكيل أو دونه، وصفِّ النتائج حسب غير المقروءة والمرفقات والمرسِل والتاريخ.", "p_en": "Search cached mail in airplane mode—finding Arabic words with or without diacritics—and filter by sender, dates, or attachments."},
            {"h_ar": "Outlook وGmail وProton معًا", "h_en": "Outlook, Gmail, and Proton together", "p_ar": "أرشفة حقيقية في Gmail إلى All Mail، وتسجيل دخول مباشر إلى Proton Mail (معاينة) أو عبر Bridge.", "p_en": "Real Gmail archiving into All Mail, plus direct Proton Mail sign-in (preview) alongside Proton Mail Bridge."},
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
            ("البحث دون اتصال", "Offline search", "ابحث في البريد المحفوظ وشغّل القواعد دون اتصال.", "Search cached messages and run local rules offline."),
            ("المرفقات", "Attachments", "المستندات والصور تُفتح كالمعتاد؛ البرامج وملفات الماكرو تُحفظ فقط ولا تُشغَّل مباشرة.", "Documents and photos open normally; executables and macro files can only be saved."),
        ],
        "limits": [
            ("المزامنة والإرسال", "Syncing & sending", "يتطلب جلب الرسائل الجديدة وإرسال البريد اتصالًا بالإنترنت مع مزوّد بريدك.", "Fetching new messages and sending mail require an internet connection."),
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
    splits = cfg["splits"]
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
          <h3>{tr(sp['h_ar'], sp['h_en'])}</h3>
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
    <section class="section {cards_band}"{' id="features"' if cfg.get('cards_first') else ''}>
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

    bareed_ext = "https://bareed.hamzalabs.dev/ar/" if ctx.fixed_lang == "ar" else "https://bareed.hamzalabs.dev/"
    bareed_attr = "" if ctx.fixed_lang else " data-bareed-site"
    extra_cta = (
        f'<a class="btn btn-secondary" href="{bareed_ext}"{bareed_attr} rel="noopener noreferrer">{tr("زيارة bareed.hamzalabs.dev", "Visit bareed.hamzalabs.dev")}</a>'
        if slug == "bareed"
        else f'<a class="btn btn-secondary" href="#download">{tr("كل الأنظمة", "All systems", False)}</a>'
    )
    hero_facts = "".join(f"<li>{tr(ar_f, en_f)}</li>" for ar_f, en_f in cfg["facts"])

    main_html = f"""
    <section class="hero"{' data-arabic-claim="true"' if cfg.get('hero_arabic_claim') else ''}>
      <div class="container hero-grid app-hero-grid">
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

        <figure class="shot-frame">
          {img_tag(ctx, slug, cfg['hero_alt_ar'], cfg['hero_alt_en'], lazy=False, slot="hero", force_ar=bool(cfg.get('hero_arabic_claim')))}
          <figcaption>
            <span>{tr(cfg['hero_cap_ar'], cfg['hero_cap_en'])}</span>
            <span class="mono"><bdi dir="ltr">{key} {tag}</bdi></span>
          </figcaption>
        </figure>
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
    og_file = f"og-{slug}-{ctx.fixed_lang or 'ar'}.png"
    return wrap_html(ctx, f"app-{slug}", cfg["title_ar"], cfg["title_en"], cfg["lead_ar"], cfg["lead_en"], slug, main_html, og_image=og_file, preload_html=preload)


def render_home_html(dl: dict, preview: bool = False) -> str:
    ctx = RouteCtx("index", prefix="", preview=preview)
    tr = ctx.tr
    app_cards = []
    for a in APPS_META:
        tag = dl["apps"][a["key"]]["tag"]
        fmts = "".join(f'<span class="format-tag code"><bdi dir="ltr">{f}</bdi></span>' for f in a["formats"])
        app_cards.append(
            f"""<a class="app-hub-card" href="{ctx.app_href(a['slug'])}"{ctx.app_link_attrs(a['slug'])} style="--app-color: {a['color']}; --app-text: {a['text_color']};">
              <div class="app-hub-body">
                <div class="app-hub-top">
                  <div class="app-hub-id">
                    <img src="img/{a['slug']}.svg" alt="" width="34" height="34" />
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
        ("report", "nosos", "nosos-report", True, "تقرير عربي وإنجليزي", "An Arabic & English report",
         "تقرير مبيعات يجمع العربية والإنجليزية في الصفحة نفسها", "A quarterly report with Arabic and English on one page",
         "اضبط اتجاه كل فقرة على حدة، وأضف الجداول والاقتباسات والعناوين الجانبية في «نصوص» ثم احفظه بصيغة DOCX.",
         "Set direction per paragraph, add tables and callouts in Nosos, and save straight to DOCX.",
         "صفحة تقرير دار الخزف بالعربية والإنجليزية في تطبيق نصوص", "Arabic right-to-left report with English subtitle rendered in Nosos", "Nosos · DOCX"),
        ("sales", "jadawel", "jadawel-hijri-detail", True, "مواعيد الفواتير", "Invoice deadlines",
         "تاريخ الاستحقاق بالهجري والميلادي", "Hijri and Gregorian due dates side by side",
         "تجمع الورقة العربية 8 فواتير. قارن تاريخي الاستحقاق في كل صف وتابع حالة السداد في العمود الأخير.",
         "Compare the same deadline in two calendars for each of 8 invoices. The last column shows which invoices are paid.",
         "جدول عربي يعرض مبالغ الفواتير وتواريخها بتقويم أم القرى والتقويم الميلادي وحالة السداد", "Arabic invoice amounts, Umm al-Qura and Gregorian dates, and payment status", "Jadawel · XLSX"),
        ("deck", "shara2e7", "shara2e7-slide2", True, "عرض تقديمي للنتائج", "A quarterly results deck",
         "شرائح عربية للأرقام والنتائج من اليمين إلى اليسار", "Arabic data slides laid out right to left",
         "ابنِ شرائحك بالعربية ورتّب بطاقات الأرقام والقوائم من اليمين، ثم اضغط F5 ليرى الجمهور الشريحة وحدها.",
         "Build right-to-left metric cards and bullet lists, then press F5 so the room sees only the slide.",
         "شريحة حصيلة الرحلات المسائية بثلاث بطاقات أرقام في تطبيق شرائح", "Arabic right-to-left evening service slide with three metric cards in Shara2e7", "Shara2e7 · PPTX"),
        ("contract", "wathaeq", "wathaeq-detail", True, "عقد بصيغة PDF", "A PDF contract",
         "راجع العقد وابحث فيه بالعربية وضع علامة مائية على نسخة", "Review a contract, search in Arabic, and watermark a copy",
         "ابحث عن أي بند عربي داخل ملف PDF، ودوّر الصفحات أو ضع علامة مائية واحفظ نسخة مستقلة تبقي الأصل كما هو.",
         "Search Arabic clauses inside any selectable PDF, rotate pages or add a watermark, and save a separate copy.",
         "لقطة مقرّبة لشريط البحث ونص عقد التوريد بالعربية في تطبيق وثائق", "Close-up of the Arabic search bar and Arabic supply contract PDF in Wathaeq", "Wathaeq · PDF"),
    ]
    job_tabs_html, job_panels_html = [], []
    for idx, (jid, slug, shot, arabic_claim, ar_tab, en_tab, ar_h, en_h, ar_p, en_p, ar_alt, en_alt, tag) in enumerate(jobs):
        a = APPS_BY_SLUG[slug]
        job_tabs_html.append(
            f"""<button type="button" class="job-tab" role="tab" aria-selected="{'true' if idx == 0 else 'false'}" data-job="{jid}">
              <img src="img/{slug}.svg" alt="" width="20" height="20" />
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
            <li>{tr("مفتوحة المصدر برخصة MPL-2.0", "Open source under MPL-2.0")}</li>
          </ul>
        </div>

        <div class="hero-art-box">
          <div class="hero-cluster" role="img" aria-label="أيقونات تطبيقات مكتب الستة ثلاثية الأبعاد: شرائح ورسوم ووثائق ونصوص وبريد وجداول" data-aria-ar="أيقونات تطبيقات مكتب الستة ثلاثية الأبعاد: شرائح ورسوم ووثائق ونصوص وبريد وجداول" data-aria-en="The six Maktab 3D app icons: Shara2e7, Rosoom, Wathaeq, Nosos, Bareed, and Jadawel">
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
                <img id="stage-icon" src="img/nosos.svg" alt="" width="22" height="22" />
                <span id="stage-title">نصوص · Nosos</span>
                <span class="version-pill" id="stage-ver" style="--app-color: var(--app-nosos);">{dl['apps']['Nosos']['tag']}</span>
              </span>
              <a class="stage-app-link" id="stage-link" href="{ctx.app_href('nosos')}" data-app-site="nosos">{tr("تعرّف على نصوص", "Explore Nosos", False)}</a>
            </div>
            <div class="stage-screen">
              <img id="stage-img" src="img/nosos-ar-dark.webp" srcset="img/nosos-ar-dark.webp 1280w" sizes="(max-width: 1120px) calc(100vw - 32px), 1080px" width="1280" height="800" loading="lazy" alt="نافذة تطبيق نصوص يعرض تقرير مبيعات دار الخزف مع مخطط المستند المرقّم وأزرار الاتجاه والمحاذاة" />
            </div>
            <figcaption class="stage-caption" id="stage-caption">
              مستندات DOCX وODT بمخطط مرقّم وأزرار مستقلة لاتجاه الفقرة والمحاذاة والجداول.
            </figcaption>
          </figure>

          <div class="stage-dock" role="tablist" aria-label="اختر تطبيقًا لمعاينته" data-aria-ar="اختر تطبيقًا لمعاينته" data-aria-en="Choose an app to preview">
            {''.join(f'<button type="button" class="dock-tab" role="tab" aria-selected="{"true" if i == 0 else "false"}" data-stage-app="{a["slug"]}" style="--tab-accent: {a["color"]};"><img src="img/{a["slug"]}.svg" alt="" width="26" height="26" /><span>{tr(a["ar"], a["en"], False)}</span></button>' for i, a in enumerate(APPS_META))}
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
          <h2>{tr("أربعة ملفات من داخل التطبيقات", "Four documents inside the apps", False)}</h2>
          <p>{tr("تصفّح تقريرًا وجدول فواتير وعرضًا تقديميًا وعقدًا من داخل التطبيقات.", "Explore a report, an invoice schedule, a slide deck, and a contract in the apps.", False)}</p>
        </div>
        <div class="job-tabs" role="tablist" aria-label="أمثلة لأعمال يومية" data-aria-ar="أمثلة لأعمال يومية" data-aria-en="Real tasks across apps">{''.join(job_tabs_html)}</div>
        {''.join(job_panels_html)}
      </div>
    </section>

    <section class="section section-base" id="web">
      <div class="container">
        <div class="web-callout">
          <div>
            <span class="dev-pill">{tr("قيد التطوير، غير متاح بعد", "In development, not open yet", False)}</span>
            <h2>{tr("مكتب على الويب: حرّر في المتصفح وشارك مستندك", "Maktab on the web: edit in your browser and share a document", False)}</h2>
            <p>{tr("افتح مستندًا أو جدولًا أو عرضًا أو مخططًا أو ملف PDF في المتصفح دون تثبيت شيء، وقدّم شرائحك في نافذة مستقلة، وشارك مستندًا واحدًا برابط محمي بكلمة مرور، وابحث بالعربية والإنجليزية، وابدأ من قالب جاهز.", "Edit documents, spreadsheets, decks, diagrams, and PDFs in a browser without installing anything, present to a separate audience window, share a document by password-protected link, search in Arabic or English, and start from a template.")}</p>

            <a class="btn btn-secondary btn-dl" href="{ctx.web_href}">{tr('<span class="btn-label">مزايا مكتب على الويب</span> <span class="btn-size">(قيد\u00a0التطوير)</span>', '<span class="btn-label">Explore Maktab on the web</span> <span class="btn-size">(In\u00a0development)</span>', False)}</a>
          </div>
          <div class="web-status-box">
            <h3>{tr("ما الذي سيتيح لك فعله في المتصفح؟", "What you will be able to do", False)}</h3>
            <ul class="feat-list" style="margin-bottom:0;">
              <li>{tr("تحرير DOCX وXLSX وPPTX و.drawio وPDF دون تثبيت", "Edit DOCX, XLSX, PPTX, .drawio, and PDF without installing")}</li>
              <li>{tr("عرض الشرائح للجمهور بينما تتابع ملاحظاتك وحدك", "Present to an audience window while reading private notes", False)}</li>
              <li>{tr("مشاركة مستند برابط (قراءة أو تعليق أو تحرير) وكلمة مرور", "Share by link with view, comment, or edit access and a password", False)}</li>
              <li>{tr("بحث بالعربية والإنجليزية وقوالب ثنائية اللغة جاهزة", "Search shared documents in Arabic or English and start from templates", False)}</li>
            </ul>
          </div>
        </div>
      </div>
    </section>

    <section class="section section-band" id="arabic-first" data-arabic-claim="true">
      <div class="container feature-split">
        <div class="feat-copy">
          <span class="section-kicker">{tr("العربية أولًا", "Arabic first", False)}</span>
          <h3>{tr("العربية في صميم كل مستند وجدول ومخطط", "Built for Arabic in every document, sheet, and diagram", False)}</h3>
          <p>{tr("لا نكتفي بقلب القوائم من اليسار إلى اليمين. كل تطبيق يضبط الاتجاه والتقويم والبحث والأسهم بالطريقة التي يتوقعها الكاتب العربي.", "We do not just mirror menus. Each app handles direction, Hijri dates, connectors, and search the way Arabic work actually flows.", False)}</p>
          <ul class="feat-list">
            <li>{tr("اتجاه مستقل لكل فقرة في «نصوص» لتجمع العربية والإنجليزية في صفحة واحدة.", "Independent paragraph direction in Nosos for bilingual pages.")}</li>
            <li>{tr("عمود A يبدأ من اليمين وتواريخ أم القرى مدمجة في «جداول».", "Column A on the right and built-in Umm al-Qura dates in Jadawel.")}</li>
            <li>{tr("تسميات «نعم» و«إعادة» وأسهم منحنية من اليمين إلى اليسار في «رسوم».", "Right-to-left approval flows and Arabic connector labels in Rosoom.")}</li>
            <li>{tr("قوائم عربية من اليمين في «شرائح»، وبحث عربي في «وثائق» و«بريد».", "Right-to-left lists in Shara2e7, plus Arabic search in Wathaeq and Bareed.")}</li>
          </ul>
        </div>
        <figure {frame_closeup_attrs(ROSOOM_SECONDARY, "shot-frame", "--frame-accent: var(--app-rosoom)")}>
          {img_tag(ctx, ROSOOM_SECONDARY, "تفاصيل مساري المراجعة وأسهم القرار بالعربية في تطبيق رسوم", "Arabic approval diagram in Rosoom showing المراجعة القانونية (Legal review), المراجعة المالية (Financial review), اعتماد؟ (Approve?), and نعم / إعادة connectors", lazy=True, slot="split", force_ar=True)}
          <figcaption>
            <span>{tr("تفاصيل مساري المراجعة وأسهم القرار بالعربية في «رسوم»", "Arabic approval diagram in Rosoom: legal & financial review feeding اعتماد؟ with نعم and إعادة branches", False)}</span>
            <span class="mono">Rosoom · .drawio</span>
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
            <div class="faq-body">{tr("يُثبّت كل تطبيق على حدة الآن، وسيظهر مثبّت «مكتب» المجمّع في صفحة التنزيل فور توفره.", "Each app installs individually today. The combined Maktab Setup installer will appear on Downloads as soon as it is ready.", False)}</div>
          </details>
          <details class="faq-item">
            <summary>{tr("هل يمكنني تجربة «مكتب على الويب» الآن؟", "Can I use Maktab on the web now?", False)}</summary>
            <div class="faq-body">{tr("«مكتب على الويب» قيد التطوير، غير متاح بعد. يمكنك الاطلاع على المزايا التي نعمل عليها في صفحة ", "In development, not open yet. See what is planned for the browser on ", False)}<a href="{ctx.web_href}">{tr("مكتب على الويب (قيد التطوير)", "Maktab on the web (In development)", False)}</a>.</div>
          </details>
          <details class="faq-item">
            <summary>{tr("أين أجد اختصارات لوحة المفاتيح وبقية الأسئلة؟", "Where can I find shortcuts and more help?", False)}</summary>
            <div class="faq-body">{tr("في صفحة ", "On the ", False)}<a href="{ctx.help_href}">{tr("المساعدة", "Help page", False)}</a>{tr(" ستجد الأسئلة الكاملة واختصارات لوحة المفاتيح للتطبيقات الستة.", " you will find full answers and keyboard shortcuts for all six apps.", False)}</div>
          </details>
        </div>
      </div>
    </section>"""

    bareed3d = ARTWORK_3D["bareed"]
    bareed_srcset = ", ".join(f"img/{s['file']} {s['w']}w" for s in bareed3d["sizes"])
    preload = f'<link rel="preload" as="image" href="img/{bareed3d["sizes"][1]["file"]}" imagesrcset="{bareed_srcset}" imagesizes="(max-width: 760px) 32vw, 220px" />'
    return wrap_html(
        ctx, "page-home",
        "مكتب — ستة تطبيقات مكتبية للعربية والإنجليزية",
        "Maktab — Six desktop office apps in Arabic and English",
        "مكتب من مختبرات حمزة: ستة تطبيقات مكتبية لسطح المكتب بالعربية والإنجليزية — نصوص، جداول، شرائح، رسوم، وثائق، وبريد.",
        "Six desktop office apps by Hamza Labs in Arabic and English: Nosos, Jadawel, Shara2e7, Rosoom, Wathaeq, and Bareed.",
        "maktab", main_html, og_image="og-maktab.png", preload_html=preload,
    )


# Named web capture slots populated from the web-captures CI artifact once the
# redesigned web editors are ready:
#   web-launcher, web-nosos, web-jadawel, web-shara2e7, web-presenter, web-rosoom, web-wathaeq
WEB_SHOT_SLOTS = ("web-launcher", "web-nosos", "web-jadawel", "web-shara2e7", "web-presenter", "web-rosoom", "web-wathaeq")


def render_web_html(preview: bool = False) -> str:
    ctx = RouteCtx("web", prefix="" if preview else "../", preview=preview)
    tr = ctx.tr
    main_html = f"""
    <section class="hero">
      <div class="container hero-single">
        <span class="dev-pill">{tr("قيد التطوير، غير متاح بعد", "In development, not open yet", False)}</span>
        <h1>{tr("مكتب على الويب — حرّر في متصفحك وشارك مستندك.", "Maktab on the web — edit in your browser and share a document.", False)}</h1>
        <p class="hero-lead">{tr("نعمل على محررات للمستندات والجداول والعروض والمخططات وملفات PDF في المتصفح، مع روابط لمراجعة مستند واحد.", "We’re building browser editors for documents, spreadsheets, slides, diagrams, and PDFs, with links for reviewing a single document.")}</p>
        <ul class="hero-facts">
          <li>{tr("لا حاجة للتثبيت لفتح الملفات", "Edit in a browser without installing")}</li>
          <li>{tr("روابط لمراجعة مستند واحد", "Review links for individual documents")}</li>
          <li>{tr("قيد التطوير، غير متاح بعد", "In development, not open yet")}</li>
        </ul>
      </div>
    </section>

    <section class="section section-band" id="browser-editors">
      <div class="container">
        <div class="section-head">
          <span class="section-kicker">{tr("تحرير في المتصفح", "Edit in your browser", False)}</span>
          <h2>{tr("خمسة محررات للمتصفح", "Five browser editors", False)}</h2>
          <p>{tr("اختر نوع الملف لمعرفة أدوات التحرير التي نطوّرها لكل تطبيق.", "The table lists the editing tools in development for each file type.", False)}</p>
        </div>
        <div class="web-table-wrap">
          <table class="web-table">
            <thead>
              <tr>
                <th scope="col">{tr("التطبيق", "App", False)}</th>
                <th scope="col">{tr("الصيغ", "Formats", False)}</th>
                <th scope="col">{tr("ما يمكنك فعله في المتصفح", "What you can do in the browser", False)}</th>
              </tr>
            </thead>
            <tbody>
              <tr>
                <th scope="row">{tr("نصوص", "Nosos", False)}</th>
                <td><bdi dir="ltr">DOCX · ODT · MD · HTML</bdi></td>
                <td>{tr("تحرير الفقرات العربية والإنجليزية وتنسيق النص وحفظ نسخة جديدة.", "Edit Arabic and English paragraphs, format text, and save a copy.", False)}</td>
              </tr>
              <tr>
                <th scope="row">{tr("جداول", "Jadawel", False)}</th>
                <td><bdi dir="ltr">XLSX · CSV</bdi></td>
                <td>{tr("تحرير الخلايا والصيغ في أوراق من اليمين إلى اليسار والتصدير إلى XLSX أو CSV.", "Edit cells and formulas in right-to-left sheets and export to XLSX or CSV.")}</td>
              </tr>
              <tr>
                <th scope="row">{tr("شرائح", "Shara2e7", False)}</th>
                <td><bdi dir="ltr">PPTX</bdi></td>
                <td>{tr("تعديل الشرائح وترتيبها وكتابة ملاحظات المتحدث وتقديم العرض.", "Edit and reorder slides, write speaker notes, and present the deck.", False)}</td>
              </tr>
              <tr>
                <th scope="row">{tr("رسوم", "Rosoom", False)}</th>
                <td><bdi dir="ltr">.drawio · SVG</bdi></td>
                <td>{tr("إضافة الأشكال والوصلات وتعديل التسميات العربية وحفظ .drawio أو SVG.", "Add shapes and connectors, edit Arabic labels, and save .drawio or SVG.")}</td>
              </tr>
              <tr>
                <th scope="row">{tr("وثائق", "Wathaeq", False)}</th>
                <td><bdi dir="ltr">PDF</bdi></td>
                <td>{tr("قراءة الملفات والبحث بالعربية وتدوير الصفحات وترتيبها وحفظ نسخة.", "Read PDFs, search in Arabic, rotate and reorder pages, and save a copy.", False)}</td>
              </tr>
            </tbody>
          </table>
        </div>
        <div class="cards-2" style="margin-top: 20px;">
          <article class="info-card">
            <h3>{tr("استعادة التعديلات", "Recovering edits", False)}</h3>
            <p>{tr("نعمل على إعادة تطبيق التعديلات عند إعادة تشغيل محرّك المستند داخل التبويب.", "We’re working on replaying edits if the document engine restarts in an open tab.", False)}</p>
          </article>
          <article class="info-card">
            <h3>{tr("التواقيع في ملفات PDF", "Signatures in PDF files")}</h3>
            <p>{tr("في ملفات PDF الموقّعة: وجود توقيع في الملف لا يكفي لإثبات صحته ولا لإثبات أنه لم يُعدَّل.", "For signed PDFs: a signature alone doesn't establish its validity or tell you whether the file was modified.")}</p>
          </article>
        </div>
      </div>
    </section>

    <section class="section section-base" id="presenter">
      <div class="container">
        <div class="section-head">
          <span class="section-kicker">{tr("وضع المقدّم", "Presenter mode", False)}</span>
          <h2>{tr("نافذة للجمهور ونافذة لملاحظاتك", "One window for the audience, one for your notes", False)}</h2>
          <p>{tr("عند بدء العرض من «شرائح» على الويب تنفصل شاشة الجمهور عن أدوات التحرير وملاحظات المتحدث.", "Starting a presentation in Shara2e7 on the web separates the audience screen from editor controls and speaker notes.", False)}</p>
        </div>
        <div class="spec-grid">
          <div class="spec-card supported">
            <h3>{tr("ما تراه في نافذة المقدّم", "What you see in the presenter window", False)}</h3>
            <dl class="spec-rows">
              <div class="spec-row"><dt>{tr("الملاحظات والشريحة التالية", "Notes and next slide", False)}</dt><dd>{tr("تظهر ملاحظاتك ومؤقّت العرض والشريحة القادمة على شاشتك فقط.", "Speaker notes, an elapsed timer, and the next slide stay on your screen only.", False)}</dd></div>
              <div class="spec-row"><dt>{tr("التحكم السريع بالعرض", "Live show controls", False)}</dt><dd>{tr("شاشة سوداء (B) أو بيضاء (W)، وإيقاف المؤقّت مؤقتًا (K)، والقفز لرقم شريحة (رقم ثم Enter).", "Black screen (B) or white screen (W), pause timer (K), and jump to any slide (number + Enter).")}</dd></div>
              <div class="spec-row"><dt>{tr("أجهزة التقديم", "Presentation clickers", False)}</dt><dd>{tr("يعمل مع مفاتيح الأسهم وPageUp وPageDown وأجهزة التقديم عن بُعد.", "Works with arrow keys, PageUp, PageDown, and presentation clickers.")}</dd></div>
            </dl>
          </div>
          <div class="spec-card">
            <h3>{tr("ما يراه الجمهور", "What the audience sees", False)}</h3>
            <dl class="spec-rows">
              <div class="spec-row"><dt>{tr("الشرائح الظاهرة فقط", "Visible slides only", False)}</dt><dd>{tr("تُعرض الشريحة الحالية وحدها دون أزرار تحرير ودون ملاحظات المتحدث.", "Only the current slide is rendered—no editor buttons and no private notes.", False)}</dd></div>
              <div class="spec-row"><dt>{tr("الشرائح المخفية", "Hidden slides", False)}</dt><dd>{tr("يتخطّى العرض الشرائح المخفية تلقائيًا أثناء التنقل.", "Hidden slides are skipped automatically as you step through the deck.", False)}</dd></div>
              <div class="spec-row"><dt>{tr("في حال منع النوافذ المنبثقة", "When popups are blocked", False)}</dt><dd>{tr("يعرض المتصفح الشرائح داخل التبويب مع إزالة ملاحظاتك الخاصة من الشاشة.", "Falls back to an inline audience view with private notes removed from the page.", False)}</dd></div>
            </dl>
          </div>
        </div>
      </div>
    </section>

    <section class="section section-band" id="share-links">
      <div class="container">
        <div class="section-head">
          <span class="section-kicker">{tr("مشاركة مستند برابط", "Share a document by link", False)}</span>
          <h2>{tr("صلاحيات الرابط وخيارات الحماية", "Link roles and protection choices", False)}</h2>
          <p>{tr("تحدد صلاحية الرابط ما يمكن للمراجع فعله بالمستند، من القراءة إلى التعليق والتحرير.", "The link role determines whether a reviewer can read, comment on, or edit a document.", False)}</p>
        </div>
        <div class="web-table-wrap">
          <table class="web-table">
            <thead>
              <tr>
                <th scope="col">{tr("مستوى الوصول", "Access level", False)}</th>
                <th scope="col">{tr("القراءة", "Read", False)}</th>
                <th scope="col">{tr("التعليق", "Comment", False)}</th>
                <th scope="col">{tr("التحرير", "Edit", False)}</th>
                <th scope="col">{tr("الطباعة والنسخ", "Print & copy", False)}</th>
                <th scope="col">{tr("التنزيل", "Download", False)}</th>
              </tr>
            </thead>
            <tbody>
              <tr>
                <th scope="row">{tr("عرض فقط (بعلامة مائية)", "View-only (watermarked)", False)}</th>
                <td>{tr("صفحات بعلامة مائية فقط", "Watermarked pages only", False)}</td>
                <td>{tr("لا", "No", False)}</td>
                <td>{tr("لا", "No", False)}</td>
                <td>{tr("معطّل", "Off", False)}</td>
                <td>{tr("معطّل", "Off", False)}</td>
              </tr>
              <tr>
                <th scope="row">{tr("عرض", "View", False)}</th>
                <td>{tr("نعم", "Yes", False)}</td>
                <td>{tr("لا", "No", False)}</td>
                <td>{tr("لا", "No", False)}</td>
                <td>{tr("نعم", "Yes", False)}</td>
                <td>{tr("حسب سياسة مساحة العمل", "Per workspace policy", False)}</td>
              </tr>
              <tr>
                <th scope="row">{tr("تعليق", "Comment", False)}</th>
                <td>{tr("نعم", "Yes", False)}</td>
                <td>{tr("نعم", "Yes", False)}</td>
                <td>{tr("لا", "No", False)}</td>
                <td>{tr("نعم", "Yes", False)}</td>
                <td>{tr("حسب سياسة مساحة العمل", "Per workspace policy", False)}</td>
              </tr>
              <tr>
                <th scope="row">{tr("تحرير", "Edit", False)}</th>
                <td>{tr("نعم", "Yes", False)}</td>
                <td>{tr("نعم", "Yes", False)}</td>
                <td>{tr("نعم", "Yes", False)}</td>
                <td>{tr("نعم", "Yes", False)}</td>
                <td>{tr("حسب سياسة مساحة العمل", "Per workspace policy", False)}</td>
              </tr>
            </tbody>
          </table>
        </div>
        <div class="cards-3" style="margin-top: 20px;">
          <article class="info-card">
            <span class="info-card-num">01</span>
            <h3>{tr("كلمة مرور للرابط", "Link password", False)}</h3>
            <p>{tr("يمكنك حماية أي رابط بكلمة مرور اختيارية يُتحقق منها قبل فتح المستند.", "Add an optional password that visitors must enter before opening the document.", False)}</p>
          </article>
          <article class="info-card">
            <span class="info-card-num">02</span>
            <h3>{tr("رمز تحقق عبر البريد", "One-time code by email", False)}</h3>
            <p>{tr("يمكنك طلب رمز مؤقت يُرسل إلى البريد الإلكتروني قبل منح جلسة فتح للرابط.", "Require a one-time code sent by email before a link session is granted.", False)}</p>
          </article>
          <article class="info-card">
            <span class="info-card-num">03</span>
            <h3>{tr("حدود صلاحيات الرابط", "Link permissions", False)}</h3>
            <p>{tr("روابط «أي شخص لديه الرابط» تقتصر على العرض، ولا تمنح الروابط حذف الملف أو إدارة الصلاحيات أو سجل الإصدارات أو التوقيع.", "“Anyone with the link” is capped to View, and links never grant delete, access management, version history, or signing.", False)}</p>
          </article>
        </div>
      </div>
    </section>

    <section class="section section-base" id="search">
      <div class="container">
        <div class="section-head">
          <span class="section-kicker">{tr("البحث بالعربية والإنجليزية", "Arabic & English search", False)}</span>
          <h2>{tr("اعثر على أي كلمة في المستندات المصرح لك بها", "Find words across documents you are permitted to open", False)}</h2>
        </div>
        <div class="cards-3">
          <article class="info-card">
            <span class="info-card-num">01</span>
            <h3>{tr("الصلاحيات قبل النتائج", "Permissions before results", False)}</h3>
            <p>{tr("يُجري البحث تصفية الصلاحيات أولًا، فلا تظهر نتائج أو اقتراحات إلا من الملفات التي يحق لك فتحها. جلسات الروابط فقط لا تملك صلاحية البحث.", "Access permissions are checked first, so results and suggestions come only from files you can open. Link-only sessions cannot search.", False)}</p>
          </article>
          <article class="info-card">
            <span class="info-card-num">02</span>
            <h3>{tr("تطبيع العربية وتصفية حسب التطبيق", "Arabic matching and filters", False)}</h3>
            <p>{tr("يتجاوز الحركات واختلافات الحروف العربية، ويعالج الاستعلامات المختلطة بين العربية والإنجليزية، مع إمكانية التصفية حسب التطبيق أو المجلد.", "Matches across Arabic diacritics and letter variants, handles mixed Arabic and English queries, and filters by app or folder.", False)}</p>
          </article>
          <article class="info-card">
            <span class="info-card-num">03</span>
            <h3>{tr("تظليل المطابقات واقتراح «هل تقصد…؟»", "Highlights and “Did you mean…?”", False)}</h3>
            <p>{tr("يظلّل الكلمة المطابقة في المقتطف، ويقترح تصحيح الأخطاء الإملائية من الملفات المسموح لك بها فقط، ويشير إلى الفقرة أو الخلية أو الشريحة أو الصفحة.", "Highlights exact matches in snippets, suggests spelling fixes only from files you can access, and points to the matching paragraph, cell, slide, shape, or page.", False)}</p>
          </article>
        </div>
      </div>
    </section>

    <section class="section section-band" id="templates">
      <div class="container">
        <div class="section-head">
          <span class="section-kicker">{tr("قوالب ثنائية اللغة", "Bilingual templates", False)}</span>
          <h2>{tr("أربعة قوالب عربية وإنجليزية للبدء منها", "Four bilingual starter templates", False)}</h2>
          <p>{tr("صفِّ القوالب حسب الفئة أو التطبيق، وعاين القالب قبل نسخه إلى مستند جديد نظيف خالٍ من التعليقات وسجل الإصدارات والصلاحيات القديمة.", "Filter templates by category or app, preview before using, and create a fresh sanitized copy with no source comments, history, or permissions.", False)}</p>
        </div>
        <div class="web-table-wrap">
          <table class="web-table">
            <thead>
              <tr>
                <th scope="col">{tr("القالب", "Template", False)}</th>
                <th scope="col">{tr("التطبيق", "App", False)}</th>
                <th scope="col">{tr("المحتوى", "What it includes", False)}</th>
              </tr>
            </thead>
            <tbody>
              <tr>
                <th scope="row">{tr("عقد خدمات مهنية", "Professional Services Contract", False)}</th>
                <td>{tr("نصوص", "Nosos", False)}</td>
                <td>{tr("اتفاقية ثنائية اللغة لنطاق العمل والمدفوعات والسرية.", "Bilingual services agreement covering scope, payment terms, and confidentiality.", False)}</td>
              </tr>
              <tr>
                <th scope="row">{tr("ميزانية مشروع سنوية", "Annual Project Budget", False)}</th>
                <td>{tr("جداول", "Jadawel", False)}</td>
                <td>{tr("جدول مالي للإيرادات والمصروفات التشغيلية والتدفق النقدي.", "Financial workbook for revenue, operating expenses, and cash flow.", False)}</td>
              </tr>
              <tr>
                <th scope="row">{tr("عرض تقديمي للمشروع", "Project Pitch Deck", False)}</th>
                <td>{tr("شرائح", "Shara2e7", False)}</td>
                <td>{tr("شرائح للمشكلة والحل وحجم السوق وخارطة الطريق.", "Slide deck for problem, solution, market sizing, and roadmap.", False)}</td>
              </tr>
              <tr>
                <th scope="row">{tr("مخطط تدفق إجراءات العمل", "Process Workflow Flowchart", False)}</th>
                <td>{tr("رسوم", "Rosoom", False)}</td>
                <td>{tr("مخطط لمراحل الاستلام والمراجعة والاعتماد والتنفيذ.", "Diagram mapping intake, technical review, approval, and execution stages.", False)}</td>
              </tr>
            </tbody>
          </table>
        </div>
      </div>
    </section>

    <section class="section section-base">
      <div class="container">
        <div class="dl-verify-bar">
          <span>{tr("تطبيقات سطح المكتب الستة جاهزة للاستخدام اليوم على Windows وmacOS وLinux.", "All six desktop apps are ready to use today on Windows, macOS, and Linux.")}</span>
          <a class="btn btn-primary btn-sm" href="{ctx.downloads_href}">{tr("تنزيل تطبيقات سطح المكتب", "Download desktop apps", False)}</a>
        </div>
      </div>
    </section>"""

    return wrap_html(
        ctx, "page-web",
        "مكتب على الويب (قيد التطوير، غير متاح بعد) — مكتب",
        "Maktab on the web (In development, not open yet) — Maktab",
        "مكتب على الويب قيد التطوير وغير متاح بعد: تحرير المستندات والجداول والشرائح والمخططات وملفات PDF في المتصفح ومشاركتها.",
        "Maktab on the web is in development and not open yet: browser editors, presenter mode, link sharing, bilingual search, and templates.",
        "maktab", main_html,
    )


def render_downloads_html(dl: dict, preview: bool = False) -> str:
    ctx = RouteCtx("downloads", prefix="" if preview else "../", preview=preview)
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
        <div class="setup-banner" id="setup-banner" hidden>
          <div>
            <h2>{tr("مثبّت «مكتب» المجمّع (Maktab Setup)", "Maktab Setup — Suite installer")}</h2>
            <p class="suite-dl-note">{tr("ثبّت تطبيقات «مكتب» من مثبّت واحد على Windows x64.", "Install Maktab desktop apps from one Windows x64 installer.")}</p>
          </div>
          <a class="btn btn-primary" id="setup-link" href="#">{tr("تنزيل Maktab Setup لنظام Windows x64", "Download Maktab Setup (Windows x64)")}</a>
        </div>

        <div class="os-bar">
          <div class="os-tabs" role="tablist" aria-label="اختر نظام التشغيل" data-aria-ar="اختر نظام التشغيل" data-aria-en="Choose operating system">
            <button type="button" class="os-tab" role="tab" aria-selected="true" data-os="windows"><bdi dir="ltr">Windows (x64)</bdi></button>
            <button type="button" class="os-tab" role="tab" aria-selected="false" data-os="macos"><bdi dir="ltr">macOS (arm64)</bdi></button>
            <button type="button" class="os-tab" role="tab" aria-selected="false" data-os="linux"><bdi dir="ltr">Linux (x64)</bdi></button>
          </div>
          <span class="suite-dl-note" id="setup-note">{tr("يُثبّت كل تطبيق على حدة الآن؛ سيظهر مثبّت Maktab Setup هنا تلقائيًا عند توفره.", "Each app installs individually today; Maktab Setup will appear here once published.")}</span>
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
          <h2>{tr("التحقق من بصمة SHA-256 قبل التثبيت", "Check SHA-256 checksums before installing")}</h2>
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
      </div>
    </section>"""

    return wrap_html(
        ctx, "page-downloads",
        "التنزيل — تطبيقات مكتب لسطح المكتب",
        "Downloads — Maktab desktop apps",
        "تنزيل جميع تطبيقات مكتب على Windows وmacOS وLinux مع الأحجام والإصدارات وبصمات SHA-256.",
        "Download Maktab apps for Windows, macOS, and Linux with exact sizes, versions, and SHA-256 checksums.",
        "maktab", main_html,
    )


def render_help_html(preview: bool = False) -> str:
    ctx = RouteCtx("help", prefix="" if preview else "../", preview=preview)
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

    main_html = f"""
    <section class="hero">
      <div class="container hero-single">
        <div class="eyebrow">{tr("المساعدة والاختصارات", "Help & shortcuts", False)}</div>
        <h1>{tr("الأسئلة الشائعة واختصارات لوحة المفاتيح", "Common questions and keyboard shortcuts", False)}</h1>
        <p class="hero-lead">{tr("إجابات واضحة حول العمل دون اتصال وصيغ الملفات، متبوعة باختصارات لوحة المفاتيح للتطبيقات الستة.", "Plain answers about offline use and file formats, followed by keyboard shortcuts for all six apps.", False)}</p>
      </div>
    </section>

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
            <div class="faq-body">{tr("في «نصوص» قد لا تتحوّل بعض ملفات ODT المعقّدة كما هي، وتصدير Markdown وHTML يحفظ النص وحده. في «جداول» يحفظ CSV وTSV قيم الورقة الحالية فقط. في «شرائح» تظهر ملفات ODP كصور عند التحرير. في «رسوم» يحفظ تصدير SVG وPNG صفحة واحدة في كل مرة. وفي «وثائق» يخفي الاقتصاص الهوامش دون حذف النص فلا يُستخدم لطمس المعلومات الحساسة.", "In Nosos, some complex ODT files do not convert cleanly yet and Markdown/HTML exports save words only. In Jadawel, CSV and TSV save only the active sheet's values. In Shara2e7, ODP slides import as pictures in edit mode. In Rosoom, SVG and PNG export one page at a time. In Wathaeq, cropping hides margins without deleting text and is not redaction.")}</div>
          </details>
          <details class="faq-item">
            <summary>{tr("كيف أبدّل لغة الواجهة أو المظهر؟", "How do I switch language or theme?", False)}</summary>
            <div class="faq-body">{tr("في شريط العنوان داخل كل تطبيق زر لتبديل اللغة بين العربية والإنجليزية وزر للتبديل بين الداكن والفاتح، دون أن يتغير اتجاه فقرات مستندك أو أوراقك.", "Each app has a language toggle (Arabic/English) and a dark/light toggle in its title bar. Changing menus never alters your document's paragraph or sheet direction.", False)}</div>
          </details>
          <details class="faq-item">
            <summary>{tr("هل يتوفر مثبّت واحد لكل الحزمة؟", "Is there a combined suite installer?", False)}</summary>
            <div class="faq-body">{tr("يُثبّت كل تطبيق على حدة الآن، وسيظهر مثبّت «مكتب» المجمّع تلقائيًا في ", "Each app installs individually today. Maktab Setup will appear automatically on the ", False)}<a href="{ctx.downloads_href}">{tr("صفحة التنزيل", "Downloads page", False)}</a>{tr(" فور توفره.", " once available.", False)}</div>
          </details>
          <details class="faq-item">
            <summary>{tr("هل «مكتب على الويب» متاح الآن؟", "Is Maktab on the web open now?", False)}</summary>
            <div class="faq-body">{tr("لا، «مكتب على الويب» قيد التطوير وغير متاح بعد. يمكنك قراءة مزاياه في صفحة ", "No, Maktab on the web is in development and not open yet. Read about its features on ", False)}<a href="{ctx.web_href}">{tr("مكتب على الويب (قيد التطوير)", "Maktab on the web (In development)", False)}</a>.</div>
          </details>
          <details class="faq-item">
            <summary>{tr("كيف أبلّغ عن مشكلة أو أراجع الشفرة المصدرية؟", "How do I report an issue or read the source?", False)}</summary>
            <div class="faq-body">{tr("مستودعات التطبيقات متاحة على ", "The repositories are on ", False)}<a href="https://github.com/Hamza-Labs-Core" rel="noopener noreferrer"><bdi dir="ltr">github.com/Hamza-Labs-Core</bdi></a>{tr("، وللمزيد حول «بريد» راجع ", ", and full Bareed details live at ", False)}<a href="https://bareed.hamzalabs.dev/" data-bareed-site rel="noopener noreferrer"><bdi dir="ltr">bareed.hamzalabs.dev</bdi></a>.</div>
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
        "المساعدة والاختصارات — مكتب",
        "Help & Shortcuts — Maktab",
        "الأسئلة الشائعة واختصارات لوحة المفاتيح لجميع تطبيقات مكتب الستة.",
        "Common questions and keyboard shortcuts across all six Maktab apps.",
        "maktab", main_html,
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
            "files": info["files"],
        }
    dl_obj = {"web": dl["web"], "setupRepo": dl["setupRepo"], "apps": apps_js}
    tpl = (HERE / "site.js").read_text(encoding="utf-8")
    out = tpl.replace("/* DOWNLOADS_JSON */null", json.dumps(dl_obj, indent=2, ensure_ascii=False))
    return out.replace("/* SHOT_META_JSON */{}", json.dumps(build_shot_meta(), indent=2, ensure_ascii=False))


def write_files(directory: Path, files: dict[str, Path | str], check: bool) -> None:
    if check:
        existing = {
            p.relative_to(directory).as_posix()
            for p in directory.rglob("*")
            if p.is_file() and ".wrangler" not in p.parts
        }
        keep_extra = {"downloads.json", "wrangler.jsonc", "_headers", ".assetsignore"} if directory == SITE else set()
        extra = existing - set(files.keys()) - keep_extra
        if extra:
            raise SystemExit(f"Unexpected files in {directory}: {sorted(extra)}")
    for rel, source in files.items():
        dest = directory / rel
        content = source.read_bytes() if isinstance(source, Path) else source.encode("utf-8")
        if check:
            actual = dest.read_bytes() if dest.exists() else b""
            if dest.suffix not in (".webp", ".png", ".svg"):
                actual = actual.replace(b"\r\n", b"\n")
                content = content.replace(b"\r\n", b"\n")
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
    suite_files: dict[str, Path | str] = {
        "index.html": render_home_html(dl),
        "web/index.html": render_web_html(),
        "downloads/index.html": render_downloads_html(dl),
        "help/index.html": render_help_html(),
        "bareed/index.html": render_app_page_html(bareed_cfg, dl, RouteCtx("bareed", prefix="../")),
        "site.css": site_css,
        "site.js": site_js_str,
    }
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
                "assets": {"directory": "."},
            }, indent=2) + "\n",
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
        write_files(SITES_DIR / slug, files, check)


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
