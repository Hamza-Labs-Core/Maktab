"""Build each standalone desktop site from the suite's verified downloads."""
import json
import re
import sys
from pathlib import Path
from string import Template

from downloads import APPS, BASE, DATA, SITE, bilingual, platforms, render

HERE = Path(__file__).resolve().parent
OUTPUT = SITE.parent / "sites"

# Each entry pairs English and Arabic for the window description, headline, intro and four tasks.
COPY = {
    "Nosos": (
        ("Nosos editing an Arabic report", "تقرير عربي في محرّر نصوص"),
        ("Write in two languages on one page", "اكتب بلغتين في صفحة واحدة"),
        ("Choose right-to-left for your Arabic report and left-to-right for the English summary.", "اكتب تقريرك بالعربية وأضف إليه فقرة بالإنجليزية، واختر لكل فقرة اتجاهها."),
        ("Each paragraph in its own direction|Arabic runs from the right and English from the left, on the same page.", "لكل فقرة اتجاهها|العربية من اليمين والإنجليزية من اليسار، في الصفحة نفسها."),
        ("Find your place in a long report|The outline and page thumbnails take you straight to any section.", "تنقّل في التقارير الطويلة|ينقلك مخطط المستند ومصغّرات الصفحات إلى أي قسم مباشرة."),
        ("Menus in the language you prefer|Switch between Arabic and English. Your document stays as you wrote it.", "القوائم باللغة التي تفضّلها|بدّل بين العربية والإنجليزية، ويبقى مستندك كما كتبته."),
        ("Use your text elsewhere|Export it as Markdown, HTML or plain text.", "انقل نصّك إلى أي مكان|صدّره بصيغة Markdown أو HTML أو نصًا عاديًا."),
    ),
    "Jadawel": (
        ("Branch sales by Hijri date in Jadawel", "مبيعات الفروع بالتاريخ الهجري في جداول"),
        ("Make sense of your monthly figures", "راجع أرقام الشهر في ورقة واحدة"),
        ("Compare sales, calculate totals and read Hijri dates in the same spreadsheet.", "قارن المبيعات واحسب المجاميع واقرأ التواريخ الهجرية في جدول واحد."),
        ("Column A on the right|An Arabic sheet starts from the right, even when the menus are in English.", "العمود A على اليمين|تبدأ الورقة العربية من اليمين حتى إن كانت القوائم بالإنجليزية."),
        ("Type the command you want|Press Ctrl+K and type its name instead of hunting through the toolbar.", "اكتب الأمر الذي تريده|اضغط Ctrl+K واكتب اسمه بدلًا من البحث في شريط الأدوات."),
        ("Hijri dates built in|Show the dates in your cells in the Umm al-Qura calendar.", "التاريخ الهجري جزء من التطبيق|اعرض تواريخ الخلايا بتقويم أم القرى."),
        ("Formatting beside your figures|Colours, bold and number formats sit in a panel next to the sheet.", "التنسيق بجانب أرقامك|الألوان والخط العريض وتنسيق الأرقام في لوحة بجوار الورقة."),
    ),
    "Shara2e7": (
        ("The Cities on Water slide in the Shara2e7 editor", "شريحة مدن على الماء في محرّر شرائح"),
        ("Keep your notes in sight as you present", "قدّم عرضك وملاحظاتك أمامك"),
        ("Build a slide deck and show it in a separate audience window while you follow your notes and the next slide.", "جهّز شرائحك واعرضها للجمهور في نافذة مستقلة، وتابع ملاحظاتك والشريحة التالية في نافذتك."),
        ("Your notes stay with you|The audience sees the slide. You see your notes and the slide that comes next.", "ملاحظاتك لك وحدك|يرى الجمهور الشريحة، وترى أنت ملاحظاتك والشريحة التالية."),
        ("Slides that start from the right|Set Arabic headings and lists to run right to left.", "شرائح تبدأ من اليمين|اضبط العناوين والقوائم العربية من اليمين إلى اليسار."),
        ("Rehearse from any slide|Press Shift+F5 to start where you are instead of from the beginning.", "تدرّب من أي شريحة|اضغط Shift+F5 لتبدأ من الشريحة الحالية لا من أول العرض."),
        ("One deck for different audiences|Hide the slides you don’t need today. They stay in the file for next time.", "عرض واحد لأكثر من جمهور|أخفِ الشرائح التي لا تحتاج إليها اليوم، وتبقى في الملف للمرة القادمة."),
    ),
    "Rosoom": (
        ("A document review flowchart in Rosoom", "مخطط مراجعة مستند في رسوم"),
        ("Show where each decision leads", "وضّح مسار كل قرار"),
        ("Draw a review process from the first request to approval, including the steps that send it back for changes.", "ارسم مراحل المراجعة من تقديم الطلب إلى اعتماده، وبيّن متى يعود للتعديل."),
        ("Flowchart shapes at hand|Steps, decisions and other symbols sit in a panel beside your drawing.", "رموز المخططات بين يديك|الخطوات والقرارات وغيرها في لوحة بجوار الرسم."),
        ("Two languages in one diagram|Write the steps in Arabic and keep technical terms in English.", "لغتان في مخطط واحد|اكتب الخطوات بالعربية وأبقِ المصطلحات التقنية بالإنجليزية."),
        ("Draw from the keyboard|Press R for a rectangle, D for a diamond and C to connect them.", "ارسم من لوحة المفاتيح|اضغط R للمستطيل وD للمُعيّن وC للتوصيل بينهما."),
        ("Works with draw.io files|Open diagrams made with supported draw.io shapes, and save yours as .drawio.", "يعمل مع ملفات draw.io|افتح مخططات draw.io التي تستخدم الأشكال المدعومة، واحفظ مخططاتك بصيغة ‎.drawio."),
    ),
    "Wathaeq": (
        ("A sample supply contract and page thumbnails in Wathaeq", "نموذج عقد توريد ومصغّرات الصفحات في وثائق"),
        ("Find the right page and prepare a copy", "اعثر على الصفحة المطلوبة وجهّز نسخة"),
        ("Search an Arabic PDF, rotate sideways pages and mark a copy for review while keeping the original.", "ابحث في ملف PDF عربي ودوّر الصفحات المائلة وأضف علامة مائية إلى نسخة للمراجعة، مع الاحتفاظ بالأصل."),
        ("Mark a copy as a draft|Put a text watermark on the pages and choose how strongly it shows.", "ميّز نسخة المسوّدة|ضع علامة مائية نصية على الصفحات واختر درجة شفافيتها."),
        ("Search in Arabic|Find a word in any PDF that has selectable text.", "ابحث بالعربية|اعثر على كلمة في أي ملف PDF يمكن تحديد نصّه."),
        ("Hide wide margins|Crop the page to the part you want to see. The rest is hidden, not deleted.", "أخفِ الهوامش الواسعة|اقتصّ الصفحة إلى الجزء الذي تريده. يُخفى الباقي ولا يُحذف."),
        ("Your original stays untouched|Every change is saved to a separate PDF.", "يبقى الأصل كما هو|تُحفظ كل التعديلات في ملف PDF مستقل."),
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
              "Save as DOCX. Some ODT files can’t be converted. Markdown, HTML and plain text exports include text only.",
              "افتح DOCX وODT واحفظ بصيغة DOCX. قد يتعذّر تحويل بعض ملفات ODT. صدّر النص وحده بصيغة Markdown أو HTML أو كنص عادي."),
    "Jadawel": ("Start column A on the right", "ابدأ بالعمود A من اليمين",
                "Save an XLSX copy. CSV and TSV include only the active sheet’s values.",
                "افتح ملف XLSX واحفظ مصنّفًا جديدًا. يقتصر التصدير بصيغة CSV أو TSV على قيم الورقة الحالية."),
    "Shara2e7": ("See the next slide before your audience does", "تابع الشريحة التالية وأنت تعرض الحالية",
                 "Save as PPTX. ODP and unsupported PPTX slides import as pictures in edit mode.",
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


KEYS = {
    "Nosos": [("F12", "Save As", "حفظ باسم"), ("Ctrl+B", "Bold", "خط عريض"), ("Ctrl+Z", "Undo", "تراجع")],
    "Jadawel": [("Ctrl+K", "Find a command", "بحث عن أمر"), ("F2", "Edit cell", "تحرير الخلية"), ("Tab", "Next column", "العمود التالي")],
    "Shara2e7": [("F5", "Present", "بدء العرض"), ("Shift+F5", "From this slide", "من هذه الشريحة"), ("Esc", "End show", "إنهاء العرض")],
    "Rosoom": [("R", "Rectangle", "مستطيل"), ("D", "Diamond", "مُعيّن"), ("C", "Connect", "توصيل")],
    "Wathaeq": [("Ctrl+F", "Find", "بحث"), ("Ctrl+0", "Fit width", "ملاءمة العرض"), ("Ctrl++", "Zoom in", "تكبير")],
}

FOCUS = {app: ("detail", "extra") for app in COPY}
FOCUS["Rosoom"] = ("extra", "detail")

EXTRA = {
    "Nosos": ("Report headings in the outline", "عناوين التقرير في مخطط المستند"),
    "Jadawel": ("Command search and Ctrl+K shortcut", "البحث عن الأوامر واختصار Ctrl+K"),
    "Shara2e7": ("Arabic title and right-to-left list", "عنوان عربي وقائمة من اليمين إلى اليسار"),
    "Rosoom": ("Flowchart shapes panel", "لوحة أشكال المخطط الانسيابي"),
    "Wathaeq": ("Page thumbnails", "مصغّرات الصفحات"),
}


def picture(app, lang, folder, home=False):
    slug = app.lower()
    label = APPS_UI[app][4:]
    if folder == "extra":
        label = EXTRA[app]
    elif folder == "ui" and app in COPY:
        label = COPY[app][0]
    alt = label[lang == "ar"]
    images = []
    sources = {"ui": SITE / "assets/ui", "detail": HERE / "assets", "extra": HERE / "assets/extra"}
    for mode in ("dark", "light"):
        if app == "Bareed" and lang == "ar" and mode == "dark":
            continue
        key = f"{slug}-{lang}-{mode}.webp"
        source = sources[folder] / key
        header = source.read_bytes()[:25]
        assert header[12:16] == b"VP8L"
        size = int.from_bytes(header[21:25], "little")
        w, h = (size & 16383) + 1, ((size >> 14) & 16383) + 1
        prefix = "" if folder == "ui" else folder + "-"
        src = f"assets/{folder}/{key}" if home else f"{prefix}{mode}.webp"
        images.append(f'<a class="picture {mode}" href="{src}">'
                      f'<img loading="lazy" width="{w}" height="{h}" src="{src}" alt="{alt}"></a>')
    return "\n".join(images)


def photo(app, lang, home=False):
    window = picture(app, lang, "ui", home)
    if app != "Bareed":
        window = f'<div class="window">{window}</div>'
        if home:
            compact = "detail" if app in ("Jadawel", "Shara2e7") else "extra"
            window += f'<div class="compact">{picture(app, lang, compact, True)}</div>'
        if app == "Wathaeq":
            window += f'<div class="organizer">{picture(app, lang, "detail", home)}</div>'
    return f'<div class="photos {app.lower()} {lang}">{window}</div>'


def band_picture(app):
    folder = {"Bareed": "ui", "Shara2e7": "extra"}.get(app, "detail")
    return "".join(f'<div class="close {lang}">{picture(app, lang, folder, True)}</div>'
                   for lang in ("ar", "en"))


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
        benefit = tr(*COPY[app][1]) if app in COPY else tr(headline, ar_headline)
        bands.append(f'''<section class="band" id="get-{slug}" style="{colors(app)}"><div class="wrap product">
          <div class="pitch"><div class="brand">{icon(app)}{name}</div><h3>{benefit}</h3>{links}</div>
          {band_picture(app)}
          <div class="packages"><p class="formats">{tr(limit, isolate(ar_limit))}</p>
          <!-- {app} --><!-- /{app} --></div></div></section>''')
    content = f'''<div class="wrap opening">
      <h1>{tr("One office for Arabic and English", "مكتبك يبدأ من اليمين")}</h1>
      <div><p>{tr("Six desktop apps for documents, sheets, slides, diagrams, PDFs and mail in Arabic and English.", "ستة تطبيقات على جهازك للمستندات والجداول والعروض والمخططات وملفات <bdi>PDF</bdi> والبريد، بالعربية والإنجليزية.")}</p>
      <a class="btn" href="#downloads">{tr("Download the apps", "تنزيل التطبيقات")} ↓</a></div></div>
    <div class="wrap verbs" role="tablist" aria-labelledby="tasks" hidden>
      {"".join(tabs)}</div>
    <span id="tasks" class="sr">{tr("Choose a task", "اختيار مهمة")}</span>
    {"".join(panels)}
    <div class="wrap section"><h2 id="downloads">{tr("The Maktab apps", "تطبيقات مكتب")}</h2><p>{tr("Download each app separately.", "نزّل كل تطبيق على حدة.")}</p><!-- setup --><!-- /setup --></div>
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
    for index, pair in enumerate(COPY[app][3:]):
        title, body = tr(*pair).split("|")
        text = f'<div><h2>{isolate(title) if ar else title}</h2><p>{isolate(body) if ar else body}</p></div>'
        if index < 2:
            folder = FOCUS[app][index]
            shot = picture(app, lang, folder)
            features.append(f'<section class="wrap story">{text}<div class="close">{shot}</div></section>')
        else:
            features.append(text)
    keys = "".join(f'<li><kbd dir="ltr">{key}</kbd>{tr(en, arabic)}</li>' for key, en, arabic in KEYS[app])
    offline = tr("Open local files offline without signing in.", "افتح ملفاتك على جهازك بلا اتصال بالإنترنت أو تسجيل دخول.")

    siblings = "".join(f'<a href="{site(other, ar)}">{icon(other, root)}{tr(other, APPS[other])}</a>'
                       for other in APPS_UI if other != app)
    repo = BASE + app
    content = f'''<div class="band" style="{colors(app)}"><div class="wrap">
      <div class="opening"><div><div class="brand">{icon(app, root)}{name}</div>
      <h1>{headline}</h1></div><div><p>{isolate(intro) if ar else intro}</p>
      <a id="primary" class="btn" href="#downloads">{action} ↓</a></div></div>
      {photo(app, lang)}</div></div>
    <div class="stories">{"".join(features[:2])}</div>
    <section class="wrap row section">{"".join(features[2:])}</section>
    <section class="wrap keys"><h2>{tr("Keyboard shortcuts", "اختصارات لوحة المفاتيح")}</h2>
      <ul>{keys}</ul></section>
    <section class="band" style="{colors(app)}" id="downloads"><div class="wrap row">
      <div><h2>{action}</h2><p class="formats">{isolate(limit) if ar else limit}</p>
      <a href="{repo}/releases/tag/{info['tag']}">{tr("Release notes", "ملاحظات الإصدار")}</a></div>
      <div>{platforms(app, info, tr)}</div></div></section>
    <section class="wrap row section">
      <div><h2>{tr("No account needed", "بلا حساب")}</h2><p>{offline}</p></div>
      <div><h2>{tr("Open source", "مفتوح المصدر")}</h2>
      <a href="{repo}">{tr(f"Read the {app} source", f"الشفرة المصدرية لتطبيق «{name}»")} · <bdi>MPL-2.0</bdi></a></div>
    </section>
    <nav class="wrap section">{siblings}</nav>'''
    return shell(app, lang, content, '<a href="#main">' + tr("Back to top", "العودة إلى الأعلى") + ' ↑</a>' , tr)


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
            if app != "Jadawel":
                home["assets/extra/" + source.name] = HERE / "assets/extra" / source.name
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
                files[f"{prefix}extra-{mode}.webp"] = HERE / "assets/extra" / image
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
