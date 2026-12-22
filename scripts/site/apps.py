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
        ("Read before you edit|Open a document in the viewer to check its contents without changing the file.", "راجع قبل أن تعدّل|افتح المستند في العارض لتقرأ محتواه من دون تغيير الملف."),
        ("Set direction by paragraph|Switch the menus to English while keeping your Arabic paragraphs right to left.", "اضبط اتجاه الفقرة|غيّر لغة القوائم إلى الإنجليزية واحتفظ باتجاه الفقرات العربية من اليمين إلى اليسار."),
        ("Find a section|Jump through a long report using its outline or page thumbnails.", "انتقل إلى القسم المطلوب|استخدم مخطط المستند أو مصغّرات الصفحات للوصول إلى أي جزء من تقرير طويل."),
        ("Highlight key words|Use bold, italics or underlining to draw attention to a figure or phrase.", "أبرز الكلمات المهمة|استخدم الخط العريض أو المائل أو التسطير للفت النظر إلى رقم أو عبارة."),
        ("Compare figures|Insert a two-by-two table to put values side by side.", "قارن الأرقام|أدرج جدولًا من صفّين وعمودين لعرض القيم جنبًا إلى جنب."),
        ("Keep another version|Use Save As to try a revision in a new file while keeping the original.", "احتفظ بنسخة|اختر «حفظ باسم» لتجربة تعديلاتك في ملف جديد مع الاحتفاظ بالأصل."),
        ("DOCX and ODT", "DOCX وODT"),
        ("DOCX, Markdown, HTML and plain text. Some ODT content prevents conversion to DOCX.", "DOCX وMarkdown وHTML ونص عادي. قد يتعذّر تحويل بعض ملفات ODT إلى DOCX."),
    ),
    "Jadawel": (
        "#10B981",
        ("Branch sales by Hijri date in Jadawel", "مبيعات الفروع بالتاريخ الهجري في جداول"),
        ("Make sense of your monthly figures", "راجع أرقام الشهر في ورقة واحدة"),
        ("Compare sales, calculate totals and read Hijri dates in the same spreadsheet.", "قارن المبيعات واحسب المجاميع واقرأ التواريخ الهجرية في جدول واحد."),
        ("Find a command|Search for an action by name to run it without looking through the toolbar.", "ابحث عن أمر|اكتب اسم الأمر ونفّذه من قائمة النتائج بدلًا من البحث في شريط الأدوات."),
        ("Format cells|Give totals a distinct fill or a bold label so they stand out from individual entries.", "ميّز المجاميع|غيّر لون الخلية أو اجعل عنوانها عريضًا لتمييز الإجمالي عن بقية الأرقام."),
        ("Read Hijri dates|Supported date formats display the Hijri calendar, including Umm al-Qura.", "اقرأ التواريخ الهجرية|اعرض التواريخ بتنسيقات التقويم الهجري المدعومة، ومنها تقويم أم القرى."),
        ("Check a calculation|Select a cell to inspect or edit its expression in the formula bar.", "راجع طريقة الحساب|حدّد الخلية لقراءة معادلتها أو تعديلها في شريط الصيغ."),
        ("Keep headings visible|Freeze rows or columns to see which month and branch a number belongs to as you scroll.", "ثبّت العناوين|ثبّت الصفوف أو الأعمدة ليبقى الشهر والفرع ظاهرين أثناء التمرير."),
        ("Choose sheet direction|Keep column A on the right of an Arabic sheet even with English menus.", "اختر اتجاه الورقة|أبقِ العمود A على يمين الورقة العربية حتى عند استخدام القوائم الإنجليزية."),
        ("XLSX", "XLSX"),
        ("Save a new XLSX workbook or export the active sheet’s values as CSV or TSV.", "احفظ مصنّف XLSX جديدًا أو صدّر قيم الورقة الحالية بصيغة CSV أو TSV."),
    ),
    "Shara2e7": (
        "#F97316",
        ("The Cities on Water slide in the Shara2e7 editor", "شريحة مدن على الماء في محرّر شرائح"),
        ("Keep your notes in sight as you present", "قدّم عرضك وملاحظاتك أمامك"),
        ("Build a slide deck and show it in a separate audience window while you follow your notes and the next slide.", "جهّز شرائحك واعرضها للجمهور في نافذة مستقلة، وتابع ملاحظاتك والشريحة التالية في نافذتك."),
        ("Prepare your cues|Add speaker notes to each slide so you can keep the slide itself short.", "حضّر نقاط الحديث|أضف ملاحظاتك إلى كل شريحة واكتفِ على الشريحة بالعناوين المهمة."),
        ("Rehearse a section|Start at the current slide to practise one part without replaying the whole deck.", "تدرّب على جزء محدد|ابدأ العرض من الشريحة الحالية لتراجع هذا الجزء من دون العودة إلى البداية."),
        ("Start with a layout|Pick a layout for each new slide to give the title and content a place.", "ابدأ بتخطيط|اختر تخطيطًا لكل شريحة جديدة يحدّد مكان العنوان والمحتوى."),
        ("Arrange the slide|Drag shapes into position and resize them to make room for the text.", "رتّب عناصر الشريحة|اسحب الأشكال وغيّر حجمها لتترك مساحة كافية للنص."),
        ("Write in Arabic|Set text direction from right to left for Arabic headings and lists.", "اكتب بالعربية|اضبط اتجاه النص من اليمين إلى اليسار للعناوين والقوائم العربية."),
        ("Skip optional slides|Hidden slides stay in the deck while the audience sees only the slides you present.", "تجاوز الشرائح الاختيارية|احتفظ بالشرائح المخفية في الملف من دون إظهارها للجمهور أثناء العرض."),
        ("PPTX and ODP. ODP and unsupported slides become pictures in edit mode.", "PPTX وODP. تظهر شرائح ODP والشرائح غير المدعومة كصور عند التحرير."),
        ("Save as a new PPTX file.", "احفظ العرض في ملف PPTX جديد."),
    ),
    "Rosoom": (
        "#06B6D4",
        ("A document review flowchart in Rosoom", "مخطط مراجعة مستند في رسوم"),
        ("Show where each decision leads", "وضّح مسار كل قرار"),
        ("Draw a review process from the first request to approval, including the steps that send it back for changes.", "ارسم مراحل المراجعة من تقديم الطلب إلى اعتماده، وبيّن متى يعود للتعديل."),
        ("Choose a shape|Use rectangles for steps and diamonds for decisions so readers can tell them apart.", "اختر الشكل المناسب|استخدم المستطيلات للخطوات والمُعيّنات للقرارات ليسهل التمييز بينها."),
        ("Connect the steps|Join two points and choose an arrowhead to show which way the work moves.", "اربط الخطوات|صِل بين نقطتين واختر رأس السهم لتوضيح اتجاه سير العمل."),
        ("Label a branch|Add a label to a line to explain what happens after a yes or no.", "سمِّ الفروع|أضف إلى الخط تسمية توضّح ما يترتب على الإجابة بنعم أو لا."),
        ("Align a group|Select several shapes and line them up without moving each one by hand.", "حاذِ مجموعة أشكال|حدّد عدة أشكال وحاذِها معًا من دون نقل كل شكل على حدة."),
        ("Mix languages|Use Arabic and English labels together when a process includes technical terms.", "اجمع بين لغتين|اكتب التسميات بالعربية وأبقِ المصطلحات التقنية بالإنجليزية في المخطط نفسه."),
        ("Share one page|Export just the current page as an image for a report or presentation.", "شارك صفحة واحدة|صدّر الصفحة الحالية كصورة لإدراجها في تقرير أو عرض تقديمي."),
        ("draw.io diagrams with supported shapes", "مخططات draw.io التي تستخدم الأشكال المدعومة"),
        ("Save all pages in a new .drawio file. Export a page as SVG or PNG.", "احفظ كل الصفحات في ملف ‎.drawio جديد أو صدّر صفحة بصيغة SVG أو PNG."),
    ),
    "Wathaeq": (
        "#E11D48",
        ("A sample supply contract and page thumbnails in Wathaeq", "نموذج عقد توريد ومصغّرات الصفحات في وثائق"),
        ("Find the right page and prepare a copy", "اعثر على الصفحة المطلوبة وجهّز نسخة"),
        ("Search an Arabic PDF, rotate sideways pages and mark a copy for review while keeping the original.", "ابحث في ملف PDF عربي ودوّر الصفحات المائلة وأضف علامة مائية إلى نسخة للمراجعة، مع الاحتفاظ بالأصل."),
        ("Mark a draft|Apply a text watermark and adjust its opacity so the page stays readable.", "ميّز المسوّدة|أضف علامة مائية نصية واضبط شفافيتها ليبقى النص واضحًا."),
        ("Trim the margins|Set a visible crop area to bring the useful part of a page into view.", "اضبط الهوامش|حدّد مساحة العرض لإخفاء الهوامش الزائدة من دون حذف محتوى الصفحة."),
        ("Find Arabic text|Search for a word in a PDF with selectable text instead of scanning every page.", "ابحث بالعربية|ابحث عن كلمة في ملف يحتوي على نص قابل للتحديد لتصل إليها دون تصفّح كل الصفحات."),
        ("Browse thumbnails|Recognise a page by its layout and jump straight to it.", "تصفّح المصغّرات|تعرّف على الصفحة من شكلها وانتقل إليها مباشرة."),
        ("Correct orientation|Rotate sideways pages so the document reads in one direction.", "صحّح الاتجاه|دوّر الصفحات المائلة لتقرأ المستند كله في اتجاه واحد."),
        ("Preserve the original|The desktop app writes edits to a separate PDF and picks an unused name if a copy already exists.", "احتفظ بالأصل|يحفظ التطبيق التعديلات في ملف PDF مستقل ويختار اسمًا غير مستخدم إذا وجدت نسخة سابقة."),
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
    ("Work offline|Open local files on your computer without signing in or uploading them.",
     "اعمل بلا اتصال|افتح الملفات على حاسوبك من دون تسجيل الدخول أو رفعها إلى الإنترنت."),
    ("Choose when to update|Check for updates in the app and install a new version when you are ready.",
     "حدّث في الوقت المناسب|تحقّق من التحديثات داخل التطبيق وثبّت الإصدار الجديد عندما يناسبك."),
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
