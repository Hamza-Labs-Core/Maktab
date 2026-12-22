"""Build each standalone desktop site from the suite's verified downloads."""
import json
import re
import sys
from pathlib import Path
from string import Template

from downloads import APPS, BASE, DATA, SITE, SYSTEMS

HERE = Path(__file__).resolve().parent
OUTPUT = SITE.parent / "sites"

# Headlines and feature pairs are English then Arabic. The first two explain the detail photo.
COPY = {
    "Nosos": (
        "#2563EB",
        ("Nosos editing an Arabic report", "تقرير عربي في محرّر نصوص"),
        ("Write in two languages on one page", "اكتب بلغتين في صفحة واحدة"),
        ("Draft a report in Arabic, add an English paragraph and keep each one flowing in the right direction.", "اكتب تقريرك بالعربية وأضف إليه فقرة بالإنجليزية، واختر لكل فقرة اتجاهها."),
        ("Each paragraph in its own direction|Arabic runs from the right and English from the left, on the same page.", "لكل فقرة اتجاهها|العربية من اليمين والإنجليزية من اليسار، في الصفحة نفسها."),
        ("Find your place in a long report|The outline and page thumbnails take you straight to any section.", "تنقّل في التقارير الطويلة|ينقلك مخطط المستند ومصغّرات الصفحات إلى أي قسم مباشرة."),
        ("Menus in the language you prefer|Switch between Arabic and English. Your document stays as you wrote it.", "القوائم باللغة التي تفضّلها|بدّل بين العربية والإنجليزية، ويبقى مستندك كما كتبته."),
        ("Use your text elsewhere|Export it as Markdown, HTML or plain text.", "انقل نصّك إلى أي مكان|صدّره بصيغة Markdown أو HTML أو نصًا عاديًا."),
        ("DOCX and ODT", "DOCX وODT"),
        ("DOCX, Markdown, HTML and plain text. Some ODT content prevents conversion to DOCX.", "DOCX وMarkdown وHTML ونص عادي. قد يتعذّر تحويل بعض ملفات ODT إلى DOCX."),
    ),
    "Jadawel": (
        "#10B981",
        ("Branch sales by Hijri date in Jadawel", "مبيعات الفروع بالتاريخ الهجري في جداول"),
        ("Make sense of your monthly figures", "راجع أرقام الشهر في ورقة واحدة"),
        ("Compare sales, calculate totals and read Hijri dates in the same spreadsheet.", "قارن المبيعات واحسب المجاميع واقرأ التواريخ الهجرية في جدول واحد."),
        ("Type the command you want|Press Ctrl+K and type its name instead of hunting through the toolbar.", "اكتب الأمر الذي تريده|اضغط Ctrl+K واكتب اسمه بدلًا من البحث في شريط الأدوات."),
        ("Formatting beside your figures|Colours, bold and number formats sit in a panel next to the sheet.", "التنسيق بجانب أرقامك|الألوان والخط العريض وتنسيق الأرقام في لوحة بجوار الورقة."),
        ("Hijri dates built in|Show the dates in your cells in the Umm al-Qura calendar.", "التاريخ الهجري جزء من التطبيق|اعرض تواريخ الخلايا بتقويم أم القرى."),
        ("Column A on the right|An Arabic sheet starts from the right, even when the menus are in English.", "العمود A على اليمين|تبدأ الورقة العربية من اليمين حتى إن كانت القوائم بالإنجليزية."),
        ("XLSX", "XLSX"),
        ("Save a new XLSX workbook or export the active sheet’s values as CSV or TSV.", "احفظ مصنّف XLSX جديدًا أو صدّر قيم الورقة الحالية بصيغة CSV أو TSV."),
    ),
    "Shara2e7": (
        "#F97316",
        ("The Cities on Water slide in the Shara2e7 editor", "شريحة مدن على الماء في محرّر شرائح"),
        ("Keep your notes in sight as you present", "قدّم عرضك وملاحظاتك أمامك"),
        ("Build a slide deck and show it in a separate audience window while you follow your notes and the next slide.", "جهّز شرائحك واعرضها للجمهور في نافذة مستقلة، وتابع ملاحظاتك والشريحة التالية في نافذتك."),
        ("Your notes stay with you|The audience sees the slide. You see your notes and the slide that comes next.", "ملاحظاتك لك وحدك|يرى الجمهور الشريحة، وترى أنت ملاحظاتك والشريحة التالية."),
        ("Rehearse from any slide|Press Shift+F5 to start where you are instead of from the beginning.", "تدرّب من أي شريحة|اضغط Shift+F5 لتبدأ من الشريحة الحالية لا من أول العرض."),
        ("Slides that start from the right|Set Arabic headings and lists to run right to left.", "شرائح تبدأ من اليمين|اضبط العناوين والقوائم العربية من اليمين إلى اليسار."),
        ("One deck for different audiences|Hide the slides you don’t need today. They stay in the file for next time.", "عرض واحد لأكثر من جمهور|أخفِ الشرائح التي لا تحتاج إليها اليوم، وتبقى في الملف للمرة القادمة."),
        ("PPTX and ODP. ODP and unsupported slides become pictures in edit mode.", "PPTX وODP. تظهر شرائح ODP والشرائح غير المدعومة كصور عند التحرير."),
        ("Save as a new PPTX file.", "احفظ العرض في ملف PPTX جديد."),
    ),
    "Rosoom": (
        "#06B6D4",
        ("A document review flowchart in Rosoom", "مخطط مراجعة مستند في رسوم"),
        ("Show where each decision leads", "وضّح مسار كل قرار"),
        ("Draw a review process from the first request to approval, including the steps that send it back for changes.", "ارسم مراحل المراجعة من تقديم الطلب إلى اعتماده، وبيّن متى يعود للتعديل."),
        ("Flowchart shapes at hand|Steps, decisions and other symbols sit in a panel beside your drawing.", "رموز المخططات بين يديك|الخطوات والقرارات وغيرها في لوحة بجوار الرسم."),
        ("Draw from the keyboard|Press R for a rectangle, D for a diamond and C to connect them.", "ارسم من لوحة المفاتيح|اضغط R للمستطيل وD للمُعيّن وC للتوصيل بينهما."),
        ("Two languages in one diagram|Write the steps in Arabic and keep technical terms in English.", "لغتان في مخطط واحد|اكتب الخطوات بالعربية وأبقِ المصطلحات التقنية بالإنجليزية."),
        ("Works with draw.io files|Open diagrams made with supported draw.io shapes, and save yours as .drawio.", "يعمل مع ملفات draw.io|افتح مخططات draw.io التي تستخدم الأشكال المدعومة، واحفظ مخططاتك بصيغة ‎.drawio."),
        ("draw.io diagrams with supported shapes", "مخططات draw.io التي تستخدم الأشكال المدعومة"),
        ("Save all pages in a new .drawio file. Export a page as SVG or PNG.", "احفظ كل الصفحات في ملف ‎.drawio جديد أو صدّر صفحة بصيغة SVG أو PNG."),
    ),
    "Wathaeq": (
        "#E11D48",
        ("A sample supply contract and page thumbnails in Wathaeq", "نموذج عقد توريد ومصغّرات الصفحات في وثائق"),
        ("Find the right page and prepare a copy", "اعثر على الصفحة المطلوبة وجهّز نسخة"),
        ("Search an Arabic PDF, rotate sideways pages and mark a copy for review while keeping the original.", "ابحث في ملف PDF عربي ودوّر الصفحات المائلة وأضف علامة مائية إلى نسخة للمراجعة، مع الاحتفاظ بالأصل."),
        ("Mark a copy as a draft|Put a text watermark on the pages and choose how strongly it shows.", "ميّز نسخة المسوّدة|ضع علامة مائية نصية على الصفحات واختر درجة شفافيتها."),
        ("Hide wide margins|Crop the page to the part you want to see. The rest is hidden, not deleted.", "أخفِ الهوامش الواسعة|اقتصّ الصفحة إلى الجزء الذي تريده. يُخفى الباقي ولا يُحذف."),
        ("Search in Arabic|Find a word in any PDF that has selectable text.", "ابحث بالعربية|اعثر على كلمة في أي ملف PDF يمكن تحديد نصّه."),
        ("Your original stays untouched|Every change is saved to a separate PDF.", "يبقى الأصل كما هو|تُحفظ كل التعديلات في ملف PDF مستقل."),
        ("PDF", "PDF"),
        ("Save a new PDF. Visual cropping only hides content and is unsuitable for redaction.", "احفظ نسخة PDF جديدة. الاقتصاص يخفي المحتوى فقط ولا يصلح لطمس المعلومات الحساسة."),
    ),
}


# Section order follows each app's workflow. The first shortcut is the most relevant one.
ORDER = {
    "Nosos": "detail features formats keys",
    "Jadawel": "features detail keys formats",
    "Shara2e7": "detail keys features formats",
    "Rosoom": "features detail formats keys",
    "Wathaeq": "detail formats features keys",
}
KEYS = {
    "Nosos": [("F12", "Save As", "حفظ باسم"), ("Ctrl+B", "Bold", "خط عريض"), ("Ctrl+Z", "Undo", "تراجع")],
    "Jadawel": [("Ctrl+K", "Find a command", "بحث عن أمر"), ("F2", "Edit cell", "تحرير الخلية"), ("Tab", "Next column", "العمود التالي")],
    "Shara2e7": [("F5", "Present", "بدء العرض"), ("Shift+F5", "From this slide", "من هذه الشريحة"), ("Esc", "End show", "إنهاء العرض")],
    "Rosoom": [("R", "Rectangle", "مستطيل"), ("D", "Diamond", "مُعيّن"), ("C", "Connect", "توصيل")],
    "Wathaeq": [("Ctrl+F", "Find", "بحث"), ("Ctrl+0", "Fit width", "ملاءمة العرض"), ("Ctrl++", "Zoom in", "تكبير")],
}
DETAIL = {
    "Nosos": (("Right-to-left paragraph controls", "Report in the document viewer"), ("تقرير في عارض المستندات",) * 2),
    "Jadawel": (("Cell formatting controls", "Branch sales with Hijri dates and a bold total"), ("قائمة الأوامر في جداول", "مبيعات الفروع بالتاريخ الهجري وصفّ الإجمالي بخط عريض")),
    "Shara2e7": (("Slide background and speaker notes",) * 2, ("عرض شريحة مدن على الماء",) * 2),
    "Rosoom": (("Shapes panel with flowchart symbols",) * 2, ("لوحة الأشكال ورموز المخطط الانسيابي",) * 2),
    "Wathaeq": (("Page organizer with watermark and crop tools",) * 2, ("أدوات تنظيم الصفحات والعلامة المائية والاقتصاص",) * 2),
}


KINDS = {
    "Nosos": ("Documents", "المستندات"), "Jadawel": ("Spreadsheets", "الجداول"),
    "Shara2e7": ("Slides", "العروض"), "Wathaeq": ("PDF", "ملفات PDF"),
    "Rosoom": ("Diagrams", "المخططات"), "Bareed": ("Mail", "البريد"),
}


COMMON_FEATURES = [
    ("No account needed|Your files open on your computer, without signing in or uploading anything.",
     "بلا حساب|تفتح ملفاتك على حاسوبك من دون تسجيل دخول أو رفع أي شيء إلى الإنترنت."),
    ("Open source|The source code is public under the MPL-2.0 licence.",
     "مفتوح المصدر|الشفرة المصدرية منشورة برخصة MPL-2.0."),
]

BYLINE = ("{name} by Hamza Labs", "{name} من مختبرات حمزة")
LABELS = {
    "theme": ("Switch theme", "تبديل المظهر"),
    "systems": ("All platforms", "كل الأنظمة"),
    "language": ("العربية", "English"),
    "keys": ("Keyboard shortcuts", "اختصارات لوحة المفاتيح"),
    "formats": ("File types", "صيغ الملفات"),
    "opens": ("Open", "فتح"),
    "saves": ("Save and export", "الحفظ والتصدير"),
    "notes": ("Release notes", "ملاحظات الإصدار"),
    "source": ("Open source · MPL-2.0", "مفتوح المصدر · MPL-2.0"),
    "part": ("Part of", "ضمن حزمة"),
    "suite": ("Maktab", "مكتب"),
    "download": ("Download", "تنزيل"),
    "platform": ("Download for", "تنزيل لنظام"),
}


def screenshot(app, ar, detail=False):
    """Read intrinsic size from each lossless WebP header, without an imaging dependency."""
    result = []
    if app == "Shara2e7" and not detail:
        slides = ("arabic-slide" if ar else "english-slide", "pptx-table", "pptx-text")
        result.append('<div class="strip" aria-hidden="true">' + "".join(
            f'<img src="{"../" if ar else ""}{slide}.webp" width="960" height="540" alt="">'
            for slide in slides) + '</div>')
    for index, theme in enumerate(("dark", "light")):
        key = f"{app.lower()}-{'ar' if ar else 'en'}-{theme}.webp"
        source = (HERE / "assets" if detail else SITE / "assets/ui") / key
        with source.open("rb") as file:
            header = file.read(25)
        assert header[12:16] == b"VP8L" and header[20] == 47, source
        size = int.from_bytes(header[21:25], "little")
        width, height = (size & 16383) + 1, ((size >> 14) & 16383) + 1
        alt = DETAIL[app][ar][index] if detail else COPY[app][1][ar]
        src = ("detail-" if detail else "") + theme + ".webp"
        result.append(f'<img class="{theme}" width="{width}" height="{height}" src="{src}" alt="{alt}">')
    return "\n".join(result)


def page(app, info, ar):
    def tr(en, arabic):
        return arabic if ar else en

    accent, *pairs = COPY[app]
    _, headline, intro, *items, read, write = [tr(*pair) for pair in pairs]
    root = "../" if ar else ""
    items.extend(tr(*pair) for pair in COMMON_FEATURES)
    features = []
    for item in items:
        title, body = item.split("|")
        features.append(f'    <div><h2 class="feature-title">{title}</h2>\n'
                        f'      <p class="feature-copy">{body}</p></div>')
    labels = {key: tr(*pair) for key, pair in LABELS.items()}
    platforms = []
    for system, (label, suffix) in SYSTEMS.items():
        file = info["files"][system]
        size = file["bytes"] / 1_000_000
        os, arch = label.split(" ", 1)
        platforms.append(f'''      <div class="platform-col">
        <h3 class="platform-title">{os}</h3>
        <p class="platform-copy"><bdi dir="ltr">{arch} · {suffix.split(".", 1)[1]}</bdi></p>
        <a class="btn btn-primary platform-btn" id="{system}" href="{file['url']}"><span>{labels["platform"]} <bdi>{os}</bdi></span></a>
        <p class="platform-meta" dir="ltr">{info['tag']} · {size:.1f} MB</p>
      </div>''')
    cards = []
    for other, name in APPS.items():
        if other == app:
            continue
        slug = other.lower()
        path = "ar/" if ar and other != "Bareed" else ""
        cards.append(f'''      <a class="app-card" href="https://{slug}.hamzalabs.dev/{path}">
        <span class="app-tile"><img width="52" height="52" src="{root}icons/{slug}.svg" alt=""></span>
        <span class="app-name">{tr(other, name)}</span>
        <span class="app-desc">{tr(*KINDS[other])}</span>
      </a>''')
    shortcuts = "".join(f'<li><kbd dir="ltr">{key}</kbd> {tr(en, arabic)}</li>'
                        for key, en, arabic in KEYS[app])
    template = (HERE / "app.html").read_text(encoding="utf8")
    sections = dict(re.findall(r"<!-- (detail|features|formats|keys) -->\n(.*?)<!-- end -->", template, re.S))
    before, after = template.split("<!-- sections -->")
    template = Template(before + "".join(sections[k] for k in ORDER[app].split())
                        + after.split("<!-- end -->")[-1])
    return template.substitute(
        lang=tr("en", "ar"), direction=tr("ltr", "rtl"), root=root,
        name=tr(app, APPS[app]), slug=app.lower(), accent=accent,
        ink="#fff" if app in ("Nosos", "Wathaeq") else "#101114",
        headline=headline, intro=intro, kind=tr(*KINDS[app]), **labels,
        alternate=tr("ar/", "../"), other=tr("ar", "en"),
        main=screenshot(app, ar), detail=screenshot(app, ar, True),
        focus="\n".join(features[:2]), features="\n".join(features[2:]),
        shortcuts=shortcuts,
        read=read, write=write,
        platforms="\n".join(platforms), checksums=info["checksums"], tag=info["tag"],
        repo=BASE + app,
        cards="\n".join(cards),
        made=tr(*BYLINE).format(name=tr(app, APPS[app])),
    )


def build(check=False):
    data = json.loads(DATA.read_text(encoding="utf8"))["apps"]
    shared = {
        "_headers": SITE / "_headers", ".assetsignore": SITE / ".assetsignore",
        "app.css": HERE / "app.css", "app.js": HERE / "app.js",
        "fonts/roboto.woff2": HERE / "assets/roboto.woff2",
        "fonts/Roboto-OFL.txt": HERE / "assets/Roboto-OFL.txt",
        "fonts/fb351b4fc0e6.woff2": SITE / "fonts/fb351b4fc0e6.woff2",
        "fonts/alexandria-OFL.txt": SITE.parent / "crates/maktab-web/fonts/alexandria-OFL.txt",
        "MadeWithSlint-logo-dark.svg": HERE / "assets/MadeWithSlint-logo-dark.svg",
    }
    for name in APPS:
        icon = f"icons/{name.lower()}.svg"
        shared[icon] = SITE / icon
    for app in COPY:
        slug = app.lower()
        directory = OUTPUT / slug
        files = shared.copy()
        if app == "Shara2e7":
            for slide in ("arabic-slide", "english-slide", "pptx-table", "pptx-text"):
                files[slide + ".webp"] = HERE / "assets" / (slide + ".webp")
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
        if check:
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
