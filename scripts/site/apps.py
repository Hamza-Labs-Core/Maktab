"""Build each standalone desktop site from the suite's verified downloads."""
import json
import re
import sys
from pathlib import Path
from string import Template

from downloads import APPS, BASE, DATA, SITE, bilingual, platforms, render

HERE = Path(__file__).resolve().parent
OUTPUT = SITE.parent / "sites"

# Each entry pairs English and Arabic for the window description, headline, intro and two tasks.
COPY = {
    "Nosos": (
        ("Nosos editing an Arabic report", "تقرير عربي في محرّر نصوص"),
        ("Write in two languages on one page", "اكتب بلغتين في صفحة واحدة"),
        ("Choose right-to-left for your Arabic report and left-to-right for the English summary.", "اكتب تقريرك بالعربية وأضف إليه فقرة بالإنجليزية، واختر لكل فقرة اتجاهها."),
        ("Switch the menus to English|Change the interface language without changing the Arabic text in your report.", "قوائم باللغتين|بدّل لغة القوائم إلى الإنجليزية ويبقى نصّ التقرير بالعربية."),
        ("Find your place in a long report|Jump to a heading in the outline or pick a page from its thumbnail.", "تنقّل في التقارير الطويلة|ينقلك مخطط المستند ومصغّرات الصفحات إلى أي قسم مباشرة."),
    ),
    "Jadawel": (
        ("Branch sales by Hijri date in Jadawel", "مبيعات الفروع بالتاريخ الهجري في جداول"),
        ("Make sense of your monthly figures", "راجع أرقام الشهر في ورقة واحدة"),
        ("Compare sales, calculate totals and read Hijri dates in the same spreadsheet.", "قارن المبيعات واحسب المجاميع واقرأ التواريخ الهجرية في جدول واحد."),
        ("Hijri dates built in|Show the dates in your cells in the Umm al-Qura calendar.", "التاريخ الهجري جزء من التطبيق|اعرض تواريخ الخلايا بتقويم أم القرى."),
        ("Column A on the right|An Arabic sheet starts from the right, even when the menus are in English.", "العمود A على اليمين|تبدأ الورقة العربية من اليمين حتى إن كانت القوائم بالإنجليزية."),
    ),
    "Shara2e7": (
        ("The Cities on Water slide in the Shara2e7 editor", "شريحة مدن على الماء في محرّر شرائح"),
        ("Keep your notes in sight as you present", "قدّم عرضك وملاحظاتك أمامك"),
        ("Build a slide deck and show it in a separate audience window while you follow your notes and the next slide.", "جهّز شرائحك واعرضها للجمهور في نافذة مستقلة، وتابع ملاحظاتك والشريحة التالية في نافذتك."),
        ("Rehearse from any slide|Press Shift+F5 to start where you are instead of from the beginning.", "تدرّب من أي شريحة|اضغط Shift+F5 لتبدأ من الشريحة الحالية لا من أول العرض."),
        ("One deck for different audiences|Hide the slides you don’t need today. They stay in the file for next time.", "عرض واحد لأكثر من جمهور|أخفِ الشرائح التي لا تحتاج إليها اليوم، وتبقى في الملف للمرة القادمة."),
    ),
    "Rosoom": (
        ("A document review flowchart in Rosoom", "مخطط مراجعة مستند في رسوم"),
        ("Show where each decision leads", "وضّح مسار كل قرار"),
        ("Draw a review process from the first request to approval, including the steps that send it back for changes.", "ارسم مراحل المراجعة من تقديم الطلب إلى اعتماده، وبيّن متى يعود للتعديل."),
        ("Draw from the keyboard|Press R for a rectangle, D for a diamond and C to connect them.", "ارسم من لوحة المفاتيح|اضغط R للمستطيل وD للمُعيّن وC للتوصيل بينهما."),
        ("Two languages in one diagram|Write the steps in Arabic and keep technical terms in English.", "لغتان في مخطط واحد|اكتب الخطوات بالعربية وأبقِ المصطلحات التقنية بالإنجليزية."),
    ),
    "Wathaeq": (
        ("A sample supply contract and page thumbnails in Wathaeq", "نموذج عقد توريد ومصغّرات الصفحات في وثائق"),
        ("Find the right page and prepare a copy", "اعثر على الصفحة المطلوبة وجهّز نسخة"),
        ("Search an Arabic PDF, rotate sideways pages and mark a copy for review while keeping the original.", "ابحث في ملف PDF عربي ودوّر الصفحات المائلة وأضف علامة مائية إلى نسخة للمراجعة، مع الاحتفاظ بالأصل."),
        ("Mark a copy as a draft|Put a text watermark on the pages and choose how strongly it shows.", "ميّز نسخة المسوّدة|ضع علامة مائية نصية على الصفحات واختر درجة شفافيتها."),
        ("Search in Arabic|Find a word in any PDF that has selectable text.", "ابحث بالعربية|اعثر على كلمة في أي ملف PDF يمكن تحديد نصّه."),
    ),
}


# Opus stage colours, in display order.
APPS_UI = {
    "Nosos": ("#163781", "#dfe9ff", "Write", "اكتب", "Paragraph direction", "اتجاه الفقرة"),
    "Jadawel": ("#07513c", "#d5f5e7", "Calculate", "احسب", "Sales by Hijri date", "المبيعات بالتاريخ الهجري"),
    "Shara2e7": ("#792f0b", "#ffe8d6", "Present", "اعرض", "Speaker notes", "ملاحظات المتحدث"),
    "Rosoom": ("#074858", "#d3f4fa", "Draw", "ارسم", "Decision branches", "مسارات القرار"),
    "Wathaeq": ("#781335", "#ffe1e6", "Review", "راجع", "Watermark controls", "أدوات العلامة المائية"),
    "Bareed": ("#462280", "#ebe3ff", "Email", "راسل", "Mail folders", "مجلدات البريد"),
}

TASKS = {
    "Nosos": ("Choose a direction for each paragraph", "اختر اتجاه كل فقرة",
              "Open DOCX or ODT and save as DOCX. Some ODT files can’t be converted. Markdown, HTML and plain text exports contain text only.",
              "افتح ملفات DOCX وODT واحفظ بصيغة DOCX. قد يتعذّر تحويل بعض ملفات ODT. عند التصدير بصيغة Markdown أو HTML أو كنص عادي، يُصدَّر النص وحده."),
    "Jadawel": ("Start column A on the right", "ابدأ بالعمود A من اليمين",
                "Open XLSX and save a new workbook. CSV and TSV exports contain only the active sheet’s values.",
                "افتح ملف XLSX واحفظ مصنّفًا جديدًا. يقتصر التصدير بصيغة CSV أو TSV على قيم الورقة الحالية."),
    "Shara2e7": ("See the next slide before your audience does", "تابع الشريحة التالية وأنت تعرض الحالية",
                 "Save a new PPTX. In edit mode, ODP slides and unsupported PPTX slides appear as pictures.",
                 "احفظ نسخة بصيغة PPTX. عند التحرير تظهر شرائح ODP وشرائح PPTX غير المدعومة على هيئة صور."),
    "Rosoom": ("Map an approval process in two languages", "ارسم مسار الموافقة بلغتين",
               "Open supported draw.io diagrams. Save all pages in a new .drawio file or export one page as SVG or PNG.",
               "افتح مخططات draw.io ذات الأشكال المدعومة. احفظ كل الصفحات في ملف .drawio جديد أو صدّر صفحة واحدة بصيغة SVG أو PNG."),
    "Wathaeq": ("Find a clause in an Arabic contract", "اعثر على بند في عقد عربي",
                "Save a separate PDF. Cropping hides content without deleting it. Don’t use it to redact sensitive information.",
                "احفظ نسخة PDF مستقلة. يخفي الاقتصاص المحتوى دون حذفه، فلا تستخدمه لطمس المعلومات الحساسة."),
    "Bareed": ("Read a message beside your inbox", "اقرأ الرسالة بجوار قائمة الوارد",
               "Keep the message list in view while you read in the reading pane.",
               "اختر رسالة من البريد الوارد لعرضها في جزء القراءة وتبقى القائمة أمامك."),
}


def isolate(value):
    return re.sub(r'[.]?[A-Za-z][A-Za-z0-9.+]*(?<!\.)', r'<bdi>\g<0></bdi>', value)


def colors(app):
    dark, light = APPS_UI[app][:2]
    return f'--dark:{dark};--light:{light}'


def icon(app, root=""):
    return f'<img src="{root}icons/{app.lower()}.svg" alt="" width="36" height="36">'


def site(app, ar):
    suffix = "ar/" if ar and app != "Bareed" else ""
    return f"https://{app.lower()}.hamzalabs.dev/{suffix}"


def photo(app, lang, home=False):
    slug = app.lower()
    ar = lang == "ar"
    images = []
    for mode in ("dark", "light"):
        if app == "Bareed" and ar and mode == "dark":
            continue
        key = f"{slug}-{lang}-{mode}.webp"
        for detail in (False, True):
            if detail and app == "Bareed":
                continue
            folder = "detail" if detail else "ui"
            source = (HERE / "assets" if detail else SITE / "assets/ui") / key
            header = source.read_bytes()[:25]
            assert header[12:16] == b"VP8L"
            size = int.from_bytes(header[21:25], "little")
            w, h = (size & 16383) + 1, ((size >> 14) & 16383) + 1
            src = f"assets/{folder}/{key}" if home else ("detail-" if detail else "") + mode + ".webp"
            alt = (APPS_UI[app][4:] if detail or app == "Bareed" else COPY[app][0])[ar]
            kind = "detail" if detail else "window"
            images.append(f'<a class="picture {kind} {mode}" href="{src}">'
                          f'<img loading="lazy" width="{w}" height="{h}" src="{src}" alt="{alt}"></a>')
    return f'<div class="photos {slug} {lang}">' + "\n".join(images) + '</div>'


def shell(app, lang, content, footer, tr):
    ar = lang == "ar"
    root = "../" if ar and app else ""
    name = app or "Maktab"
    if app:
        title = tr(app, APPS[app]) + " — " + tr(*COPY[app][1])
        description = tr(*COPY[app][2])
        other, href = ("en", "../") if ar else ("ar", "ar/")
        language = f'<a class="switch" lang="{other}" href="{href}">{tr("العربية", "English")}</a>'
    else:
        title = "مكتب — تطبيقات بالعربية والإنجليزية"
        description = "ستة تطبيقات للمستندات والجداول والعروض والمخططات وملفات PDF والبريد."
        language = '<button hidden id="language"><span class="ar" lang="en">English</span><span class="en" lang="ar">العربية</span></button>'
    return Template((HERE / "app.html").read_text(encoding="utf8")).substitute(
        lang=lang, direction="rtl" if ar else "ltr", root=root, slug=name.lower(),
        title=title, description=description, language=language,
        home=("https://maktab.hamzalabs.dev/" + ("" if ar else "?lang=en")) if app else "#main",
        brand=icon("Maktab", root) + tr("Maktab", "مكتب"), skip=tr("Skip to content", "تخطّي إلى المحتوى"),
        light=tr("Light mode", "مظهر فاتح"), dark=tr("Dark mode", "مظهر داكن"),
        content=content, footer=footer)


def home_page(data):
    tr = bilingual
    tabs, panels, bands = [], [], []
    for app, (_, _, verb, arabic, *_) in APPS_UI.items():
        slug = app.lower()
        name = tr(app, APPS[app])
        headline, ar_headline, limit, ar_limit = TASKS[app]
        selected = app == "Nosos"
        tabs.append(f'''<button role="tab" id="tab-{slug}" aria-controls="show-{slug}"
          tabindex="{0 if selected else -1}" aria-selected="{str(selected).lower()}" style="{colors(app)}">
          <strong>{tr(verb, arabic)}</strong><small>{icon(app)}{name}</small></button>''')
        panels.append(f'''<div role="tabpanel" tabindex="0" id="show-{slug}" aria-labelledby="tab-{slug}"
          style="{colors(app)}" {"" if selected else "hidden"}>
          <div class="wrap"><div class="caption"><h2>{tr(headline, isolate(ar_headline))}</h2>
          <a href="#get-{slug}">{tr("Download", "تنزيل")} {name} ↓</a></div>
          {photo(app, "ar", True)}{photo(app, "en", True)}</div></div>''')
        links = tr(f'<a href="{site(app, False)}">Explore {app}</a>',
                   f'<a href="{site(app, True)}">تعرّف على تطبيق {APPS[app]}</a>')
        bands.append(f'''<section class="band" id="get-{slug}" style="{colors(app)}"><div class="wrap row">
          <div><h3>{icon(app)}{name}</h3><p>{tr(limit, isolate(ar_limit))}</p>{links}</div>
          <div><!-- {app} --><!-- /{app} --></div></div></section>''')
    content = f'''<div class="wrap opening">
      <h1>{tr("An office that starts from the right", "مكتبك يبدأ من اليمين")}</h1>
      <div><p>{tr("Six desktop apps for documents, sheets, slides, diagrams, PDFs and mail in Arabic and English.", "ستة تطبيقات على جهازك للمستندات والجداول والعروض والمخططات وملفات <bdi>PDF</bdi> والبريد، بالعربية والإنجليزية.")}</p>
      <a class="btn" href="#downloads">{tr("Download the apps", "تنزيل التطبيقات")} ↓</a></div></div>
    <div class="wrap verbs" role="tablist" aria-labelledby="tasks" hidden>
      {"".join(tabs)}</div>
    <span id="tasks" class="sr">{tr("Choose a task", "اختيار مهمة")}</span>
    {"".join(panels)}
    <div class="wrap section"><h2 id="downloads">{tr("Six separate downloads", "لكل تطبيق تنزيل مستقل")}</h2><!-- setup --><!-- /setup --></div>
    {"".join(bands)}'''
    return render(shell(None, "ar", content, '<a href="#main">' + tr("Back to top", "العودة إلى الأعلى") + ' ↑</a>', tr), data)


def page(app, info, ar):
    def tr(en, arabic):
        return arabic if ar else en

    lang = tr("en", "ar")
    root = tr("", "../")
    name = tr(app, APPS[app])
    headline, intro = [tr(*pair) for pair in COPY[app][1:3]]
    limit = tr(*TASKS[app][2:])
    action = tr(f"Download {app}", f"تنزيل تطبيق {name}")
    features = []
    for pair in COPY[app][3:]:
        title, body = tr(*pair).split("|")
        features.append(f'<div><h2>{isolate(title) if ar else title}</h2><p>{isolate(body) if ar else body}</p></div>')
    siblings = "".join(f'<a href="{site(other, ar)}">{icon(other, root)}{tr(other, APPS[other])}</a>'
                       for other in APPS_UI if other != app)
    repo = BASE + app
    content = f'''<div class="band" style="{colors(app)}"><div class="wrap">
      <div class="opening"><div><div class="brand">{icon(app, root)}{name}</div>
      <h1>{headline}</h1></div><div><p>{isolate(intro) if ar else intro}</p>
      <a id="primary" class="btn" href="#downloads">{action} ↓</a></div></div>
      {photo(app, lang)}</div></div>
    <section class="wrap row section">{"".join(features)}</section>
    <section class="band" style="{colors(app)}" id="downloads"><div class="wrap row">
      <div><h2>{action}</h2><p>{isolate(limit) if ar else limit}</p>
      <a href="{repo}/releases/tag/{info['tag']}">{tr("Release notes", "ملاحظات الإصدار")}</a></div>
      <div>{platforms(app, info, tr)}</div></div></section>
    <nav class="wrap section">{siblings}</nav>'''
    return shell(app, lang, content, f'<a href="{repo}">{tr("Source code", "الشفرة المصدرية")} · MPL-2.0</a>', tr)



def build(check=False):
    manifest = json.loads(DATA.read_text(encoding="utf8"))
    data = manifest["apps"]
    shared = {
        "_headers": SITE / "_headers", ".assetsignore": SITE / ".assetsignore",
        "app.css": HERE / "app.css", "app.js": HERE / "app.js",
        "fonts/roboto.woff2": HERE / "assets/roboto.woff2",
        "fonts/Roboto-OFL.txt": HERE / "assets/Roboto-OFL.txt",
        "fonts/fb351b4fc0e6.woff2": SITE / "fonts/fb351b4fc0e6.woff2",
        "fonts/alexandria-OFL.txt": SITE.parent / "crates/maktab-web/fonts/alexandria-OFL.txt",
        "icons/maktab.svg": SITE / "icons/maktab.svg",
    }
    home = {"index.html": home_page(manifest)}
    home.update({k: v for k, v in shared.items() if v != SITE / k})
    for app in COPY:
        for source in (HERE / "assets").glob(app.lower() + "-*.webp"):
            home["assets/detail/" + source.name] = source
    write_files(SITE, home, check)
    for name in APPS:
        icon = f"icons/{name.lower()}.svg"
        shared[icon] = SITE / icon
    for app in COPY:
        slug = app.lower()
        directory = OUTPUT / slug
        files = shared.copy()
        for lang, prefix in (("en", ""), ("ar", "ar/")):
            for mode in ("dark", "light"):
                image = f"{slug}-{lang}-{mode}.webp"
                files[f"{prefix}{mode}.webp"] = SITE / "assets/ui" / image
                files[f"{prefix}detail-{mode}.webp"] = HERE / "assets" / image
        files["index.html"] = page(app, data[app], False)
        files["ar/index.html"] = page(app, data[app], True)
        files["wrangler.jsonc"] = json.dumps({
            "name": slug + "-website", "compatibility_date": "2026-01-01",
            "workers_dev": False, "preview_urls": False,
            "routes": [{"pattern": slug + ".hamzalabs.dev", "custom_domain": True}],
            "assets": {"directory": "."},
        }, indent=2) + "\n"
        write_files(directory, files, check)


def write_files(directory, files, check):
    if check and directory != SITE:
        extra = {p.relative_to(directory).as_posix() for p in directory.rglob("*")
                 if p.is_file() and ".wrangler" not in p.parts} - files.keys()
        if extra:
            raise SystemExit(f"Unexpected files in {directory}: {sorted(extra)}")
    for name, source in files.items():
        dest = directory / name
        content = source.read_bytes() if isinstance(source, Path) else source.encode()
        if name.endswith("-OFL.txt"):
            content = b"\n".join(line.rstrip() for line in content.split(b"\n"))
        if check:
            actual = dest.read_bytes() if dest.exists() else b""
            if dest.suffix not in (".webp", ".woff2"):
                actual = actual.replace(b"\r\n", b"\n")
                content = content.replace(b"\r\n", b"\n")
            if actual != content:
                raise SystemExit(f"Stale {dest}. Run python scripts/site/apps.py")
        else:
            dest.parent.mkdir(parents=True, exist_ok=True)
            dest.write_bytes(content)


if __name__ == "__main__":
    build("--check" in sys.argv)
