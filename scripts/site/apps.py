"""Build each standalone desktop site from the suite's verified downloads."""
import json
import sys
from pathlib import Path
from string import Template

from downloads import APPS, BASE, DATA, SITE, SYSTEMS

HERE = Path(__file__).resolve().parent
OUTPUT = SITE.parent / "sites"

# Accent, screenshot description, headline, introduction, three features,
# reading, writing and Arabic support. Each pair is English then Arabic.
COPY = {
    "Nosos": (
        "#2563EB",
        ("A quarterly report with a table in Nosos", "تقرير ربع سنوي وجدول في نصوص"),
        ("Write and edit documents", "اكتب مستنداتك وحرّرها"),
        ("Read a report or open it in edit mode to make changes.", "اقرأ التقرير، أو افتحه في وضع التحرير لتعديله."),
        ("Format text|Make a selection bold, italic or underlined.", "نسّق النص|حدّد عبارة واجعلها عريضة أو مائلة أو ضع خطًا تحتها."),
        ("Insert a table|Start with two rows and two columns. Press Tab to move between cells.", "أدرج جدولًا|ابدأ بصفّين وعمودين، وتنقّل بين الخلايا بمفتاح Tab."),
        ("Save a copy|Press F12 to save under a new name.", "احتفظ بنسخة|اضغط F12 لحفظ المستند باسم جديد."),
        ("DOCX and ODT", "DOCX وODT"),
        ("DOCX. Export text as Markdown, HTML or TXT. Some ODT content prevents conversion.", "احفظ بصيغة DOCX أو صدّر النص بصيغة Markdown أو HTML أو TXT. قد يتعذّر تحويل بعض ملفات ODT."),
        ("Switch the menus to Arabic without changing paragraph direction.", "حوّل القوائم إلى العربية من دون تغيير اتجاه الفقرات."),
    ),
    "Jadawel": (
        "#10B981",
        ("A sales sheet with a total in Jadawel", "ورقة مبيعات وصفّ الإجمالي في جداول"),
        ("Work with spreadsheets", "رتّب بياناتك واحسب المجاميع"),
        ("Open a workbook to review the figures or use edit mode to update them.", "راجع الأرقام في المصنّف، وافتحه في وضع التحرير لتحديثها."),
        ("Edit formulas|Select a cell and work in the formula bar.", "عدّل الصيغ|اختر الخلية واكتب الصيغة في شريط الصيغ."),
        ("Freeze headings|Keep rows and columns in view as you scroll.", "ثبّت العناوين|أبقِ الصفوف والأعمدة ظاهرة أثناء التمرير."),
        ("Export a sheet|Write the active sheet’s values to a CSV or TSV file.", "صدّر ورقة|احفظ قيم الورقة الحالية في ملف CSV أو TSV."),
        ("XLSX", "XLSX"),
        ("Save as a new XLSX file. Export CSV or TSV.", "احفظ في ملف XLSX جديد أو صدّر بصيغة CSV أو TSV."),
        ("Change the interface language independently of the sheet direction.", "اختر لغة الواجهة من دون تغيير اتجاه ورقة العمل."),
    ),
    "Shara2e7": (
        "#F97316",
        ("A results slide and speaker notes in Shara2e7", "شريحة النتائج وملاحظات المتحدث في شرائح"),
        ("Create and present slides", "صمّم شرائحك وقدّم عرضك"),
        ("Build a deck or open a presentation in edit mode to work on a copy.", "أنشئ عرضًا أو افتح عرضًا سابقًا في وضع التحرير للعمل على نسخة منه."),
        ("Choose a layout|Pick a layout each time you add a slide.", "اختر التخطيط|حدّد ترتيب العناصر عند إضافة كل شريحة."),
        ("Arrange objects|Drag shapes into place and resize them from the corners.", "رتّب العناصر|اسحب الأشكال إلى مواضعها وغيّر حجمها من الزوايا."),
        ("Present with notes|Press F5. See your notes and the next slide in your own window.", "استعن بملاحظاتك|اضغط F5 لتبدأ العرض وتابع ملاحظاتك والشريحة التالية في نافذتك."),
        ("PPTX and ODP. ODP and unsupported slides become pictures in edit mode.", "PPTX وODP. تظهر شرائح ODP والشرائح غير المدعومة كصور عند التحرير."),
        ("Save as a new PPTX file.", "احفظ العرض في ملف PPTX جديد."),
        ("Use right-to-left text in Arabic slides.", "اكتب نصوص الشرائح بالعربية من اليمين إلى اليسار."),
    ),
    "Rosoom": (
        "#06B6D4",
        ("An approval flowchart in Rosoom", "مخطط مسار الموافقات في رسوم"),
        ("Draw diagrams and flows", "ارسم خطوات العمل"),
        ("Map a process with shapes, labels and arrows on your desktop.", "وضّح مراحل العمل بالأشكال والأسهم على حاسوبك."),
        ("Add shapes|Press R for a rectangle or D for a decision diamond.", "أضف الأشكال|اضغط R لرسم مستطيل أو D لرسم مُعيّن لنقطة قرار."),
        ("Connect steps|Choose two connection points and pick an arrowhead.", "اربط الخطوات|حدّد نقطتي الاتصال واختر شكل رأس السهم."),
        ("Align shapes|Hold Shift and click several shapes to align them.", "حاذِ الأشكال|اضغط باستمرار على Shift واختر الأشكال التي تريد محاذاتها."),
        ("draw.io diagrams with supported shapes", "مخططات draw.io التي تستخدم الأشكال المدعومة"),
        ("Save as a new .drawio file. Export a page as SVG or PNG.", "احفظ المخطط في ملف ‎.drawio جديد أو صدّر صفحة بصيغة SVG أو PNG."),
        ("Mix Arabic and English labels in the same diagram.", "اجمع التسميات العربية والإنجليزية في مخطط واحد."),
    ),
    "Wathaeq": (
        "#E11D48",
        ("An Arabic PDF contract and page thumbnails in Wathaeq", "جزء من عقد عربي ومصغّرات الصفحات في وثائق"),
        ("Read and search PDFs", "اقرأ ملفات PDF وابحث فيها"),
        ("Review a document on your computer, from the first page to the fine print.", "تصفّح المستند على حاسوبك وكبّر التفاصيل الدقيقة."),
        ("Browse pages|Use thumbnails to jump to a page.", "تصفّح الصفحات|اختر مصغّر الصفحة للانتقال إليها مباشرة."),
        ("Find text|Search for a word in a PDF with selectable text.", "ابحث عن كلمة|اعثر على الكلمات في الملفات التي تحتوي على نص قابل للتحديد."),
        ("Adjust the view|Zoom in to read small type.", "كبّر الصفحة|قرّب الصفحة لقراءة الخط الصغير."),
        ("PDF", "PDF"),
        ("Rotate pages and save a new PDF.", "دوّر الصفحات واحفظ نسخة جديدة بصيغة PDF."),
        ("Search Arabic text and use the viewer in Arabic.", "ابحث في النص العربي واستخدم العارض بواجهة عربية."),
    ),
}


KINDS = {
    "Nosos": ("Documents", "المستندات"), "Jadawel": ("Spreadsheets", "الجداول"),
    "Shara2e7": ("Slides", "العروض"), "Wathaeq": ("PDF", "ملفات PDF"),
    "Rosoom": ("Diagrams", "المخططات"), "Bareed": ("Mail", "البريد"),
}


def page(app, info, ar):
    def tr(en, arabic):
        return arabic if ar else en

    accent, *pairs = COPY[app]
    alt, headline, intro, *items, read, write, arabic = [tr(*pair) for pair in pairs]
    root = "../" if ar else ""
    features = []
    for item in items:
        title, body = item.split("|")
        features.append(f'    <div><h2 class="feature-title">{title}</h2>\n'
                        f'      <p class="feature-copy">{body}</p></div>')
    download = tr("Download", "تنزيل")
    platforms = []
    for system, (label, suffix) in SYSTEMS.items():
        file = info["files"][system]
        size = file["bytes"] / 1_000_000
        os, arch = label.split(" ", 1)
        platforms.append(f'''      <div class="platform-col">
        <h3 class="platform-title">{os}</h3>
        <p class="platform-copy"><bdi dir="ltr">{arch} · {suffix.split(".", 1)[1]}</bdi></p>
        <a class="btn btn-primary platform-btn" id="{system}" href="{file['url']}">{tr("Download for", "تنزيل لنظام")} <bdi>{os}</bdi></a>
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
    template = Template((HERE / "app.html").read_text(encoding="utf8"))
    return template.substitute(
        lang=tr("en", "ar"), direction=tr("ltr", "rtl"), root=root,
        name=tr(app, APPS[app]), slug=app.lower(), accent=accent,
        ink="#fff" if app in ("Nosos", "Wathaeq") else "#101114",
        headline=headline, intro=intro, alt=alt, download=download,
        theme=tr("Switch theme", "تبديل المظهر"), systems=tr("All platforms", "كل الأنظمة"),
        alternate=tr("ar/", "../"), language=tr("العربية", "English"), other=tr("ar", "en"),
        features="\n".join(features), formats=tr("File types", "صيغ الملفات"),
        opens=tr("Open", "فتح"), saves=tr("Save and export", "الحفظ والتصدير"),
        read=read, write=write, support=tr("Arabic support", "دعم العربية"), arabic=arabic,
        platforms="\n".join(platforms), checksums=info["checksums"], tag=info["tag"],
        repo=BASE + app, notes=tr("Release notes", "ملاحظات الإصدار"),
        source=tr("Source code", "الشيفرة المصدرية"), cards="\n".join(cards),
        part=tr("Part of", "ضمن حزمة"), suite=tr("Maktab", "مكتب"),
        made=tr(f"{app} by Hamza Labs", f"{APPS[app]} من مختبرات حمزة"),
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
        for mode in ("dark", "light"):
            source = HERE / "assets" if app == "Wathaeq" else SITE / "assets/ui"
            files[f"{mode}.png"] = source / f"{slug}-{mode}.png"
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
                if dest.suffix not in (".png", ".woff2"):
                    actual = actual.replace(b"\r\n", b"\n")
                    content = content.replace(b"\r\n", b"\n")
                if actual != content:
                    raise SystemExit(f"Stale {dest}. Run python scripts/site/apps.py")
            else:
                dest.parent.mkdir(parents=True, exist_ok=True)
                dest.write_bytes(content)


if __name__ == "__main__":
    build("--check" in sys.argv)
