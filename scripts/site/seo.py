"""What search engines and share previews read: the address of each language, structured
data, robots.txt and the sitemaps. check_seo.py checks the result."""
import hashlib
import html
import json
import re

ORG = "Hamza Labs"
SUITE = "https://maktab.hamzalabs.dev/"
WEB_APP = "https://app.maktab.hamzalabs.dev/"  # Published by web.yml, and left out of search there
LOCALE = {"ar": "ar_AR", "en": "en_US"}
ORG_ID = SUITE + "#organization"


def urls(ctx) -> dict[str, str]:
    """The address of a page in each language. The suite starts in Arabic, the apps in English."""
    if ctx.standalone_slug:
        host = f"https://{ctx.standalone_slug}.hamzalabs.dev/"
        return {"en": host + ctx.path, "ar": host + "ar/" + ctx.path}
    return {"en": SUITE + "en/" + ctx.path, "ar": SUITE + ctx.path}


def head(ctx, title: str, desc: str, image: str, image_alt: str) -> str:
    """Everything about the page that is not its title and description."""
    if ctx.preview or ctx.page == "404":
        lines = ['<meta name="robots" content="noindex" />']
    else:
        url = urls(ctx)
        other = "en" if ctx.fixed_lang == "ar" else "ar"
        lines = [
            '<meta name="robots" content="max-image-preview:large" />',
            f'<link rel="canonical" href="{url[ctx.fixed_lang]}" />',
            *(f'<link rel="alternate" hreflang="{x}" href="{url[x]}" />' for x in ("en", "ar")),
            f'<link rel="alternate" hreflang="x-default" href="{url["en"]}" />',
            f'<meta property="og:url" content="{url[ctx.fixed_lang]}" />',
            f'<meta property="og:locale" content="{LOCALE[ctx.fixed_lang]}" />',
            f'<meta property="og:locale:alternate" content="{LOCALE[other]}" />',
        ]
    lines += [
        '<meta property="og:type" content="website" />',
        f'<meta property="og:site_name" content="{"مكتب" if ctx.fixed_lang != "en" else "Maktab"}" />',
        f'<meta property="og:title" content="{title}" />',
        f'<meta property="og:description" content="{desc}" />',
        f'<meta property="og:image" content="{image}" />',
        '<meta property="og:image:width" content="1200" />',
        '<meta property="og:image:height" content="630" />',
        f'<meta property="og:image:alt" content="{image_alt}" />',
        '<meta name="twitter:card" content="summary_large_image" />',
        f'<meta name="twitter:title" content="{title}" />',
        f'<meta name="twitter:description" content="{desc}" />',
        f'<meta name="twitter:image" content="{image}" />',
    ]
    return "\n  ".join(lines)


def script(graph: list[dict]) -> str:
    if not graph:
        return ""
    data = json.dumps({"@context": "https://schema.org", "@graph": graph}, ensure_ascii=False, separators=(",", ":"))
    return '\n  <script type="application/ld+json">' + data.replace("<", "\\u003c") + "</script>"


def organization() -> dict:
    return {
        "@type": "Organization", "@id": ORG_ID, "name": ORG, "alternateName": "مختبرات حمزة",
        "url": SUITE, "logo": SUITE + "img/maktab.svg", "sameAs": ["https://github.com/Hamza-Labs-Core"],
    }


def website(lang: str) -> dict:
    return {
        "@type": "WebSite", "@id": SUITE + "#website", "name": "Maktab" if lang == "en" else "مكتب",
        "alternateName": "مكتب" if lang == "en" else "Maktab", "url": SUITE, "inLanguage": ["ar", "en"],
        "publisher": {"@id": ORG_ID},
    }


def application(app: dict, lang: str, info: dict, desc: str) -> dict:
    """One app. Only facts that the page also shows, and no ratings."""
    slug = app["slug"]
    home = f"https://{slug}.hamzalabs.dev/" + ("ar/" if lang == "ar" else "")
    return {
        "@type": "SoftwareApplication", "@id": f"https://{slug}.hamzalabs.dev/#app",
        "name": app[lang], "alternateName": app["ar" if lang == "en" else "en"],
        "description": desc, "url": home, "inLanguage": ["ar", "en"],
        "applicationCategory": "BusinessApplication", "applicationSubCategory": app[lang + "_role"],
        "operatingSystem": "Windows, macOS, Linux", "softwareVersion": info["tag"].removeprefix("v"),
        "downloadUrl": [f["url"] for f in info["files"].values()],
        "releaseNotes": f"https://github.com/Hamza-Labs-Core/{app['key']}/releases/tag/{info['tag']}",
        "license": "https://www.mozilla.org/MPL/2.0/",
        "image": f"{SUITE}img/og-{slug}-{lang}.png",
        "offers": {"@type": "Offer", "price": "0", "priceCurrency": "USD"},
        "publisher": organization(),
    }


def web_application(lang: str) -> dict:
    return {
        "@type": "WebApplication", "name": "Maktab on the web" if lang == "en" else "مكتب على الويب",
        "description": "A preview of Maktab in the browser. Files stay on your computer." if lang == "en"
        else "نسخة تجريبية من مكتب في المتصفح. تبقى ملفاتك على جهازك.",
        "url": WEB_APP, "inLanguage": ["ar", "en"], "applicationCategory": "BusinessApplication",
        "operatingSystem": "Any", "browserRequirements": "Requires JavaScript and WebAssembly",
        "offers": {"@type": "Offer", "price": "0", "priceCurrency": "USD"}, "publisher": organization(),
    }


def breadcrumbs(crumbs: list[tuple[str, str]]) -> dict:
    return {"@type": "BreadcrumbList", "itemListElement": [
        {"@type": "ListItem", "position": n, "name": name, "item": url} for n, (name, url) in enumerate(crumbs, 1)
    ]}


def words(source: str) -> str:
    return re.sub(r"\s+", " ", html.unescape(re.sub(r"<[^>]+>", "", source))).strip()


def questions(main: str) -> dict:
    """The questions that are on the page, in the words of the page."""
    found = re.findall(r'<details class="faq-item"[^>]*>\s*<summary>(.*?)</summary>\s*<div class="faq-body">(.*?)</div>\s*</details>', main, re.S)
    assert found, "this page has no questions"
    return {"@type": "FAQPage", "mainEntity": [
        {"@type": "Question", "name": words(q), "acceptedAnswer": {"@type": "Answer", "text": words(a)}} for q, a in found
    ]}


# --- robots.txt and sitemaps ---

def pages(files: dict[str, str]) -> dict[str, str]:
    """The pages for a search engine: address in the site -> HTML."""
    return {
        re.sub(r"(^|/)index$", r"\1", name.removesuffix(".html")): text
        for name, text in sorted(files.items()) if name.endswith(".html") and not name.endswith("404.html")
    }


def fingerprint(text: str) -> str:
    """Changes when what the page says changes, but not with the menus around it or the
    versions of the other apps at its end."""
    main = re.search(r"<main.*?</main>", text, re.S)[0]
    main = re.sub(r'<section[^>]* id="family">.*?</section>', "", main, flags=re.S)
    title = re.search(r"<title>.*?</title>", text, re.S)[0]
    return hashlib.sha256(words(title + " " + main).encode()).hexdigest()


def sitemap(host: str, found: dict[str, str], dates: dict[str, str]) -> str:
    entries = []
    for path, text in found.items():
        links = "".join(
            f'<xhtml:link rel="alternate" hreflang="{lang}" href="{url}"/>'
            for lang, url in re.findall(r'<link rel="alternate" hreflang="([^"]+)" href="([^"]+)"', text)
        )
        date = f"<lastmod>{dates[path]}</lastmod>" if path in dates else ""
        entries.append(f"<url><loc>{host}{path}</loc>{date}{links}</url>\n")
    return (
        '<?xml version="1.0" encoding="UTF-8"?>\n'
        '<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9" xmlns:xhtml="http://www.w3.org/1999/xhtml">\n'
        + "".join(entries) + "</urlset>\n"
    )


def site_files(slug: str, files: dict, dates: dict[str, str] | None = None) -> dict[str, str]:
    """robots.txt and the sitemaps of a site. The dates are known only when it is published."""
    host = f"https://{slug}.hamzalabs.dev/"
    found = pages({n: t for n, t in files.items() if isinstance(t, str)})
    dates = dates or {}
    if slug == "bareed":
        # A sitemap can only name pages in its own folder, and only the guide is ours there.
        return {
            folder + "sitemap.xml": sitemap(host, {p: t for p, t in found.items() if p.startswith(folder)}, dates)
            for folder in ("guide/", "ar/guide/")
        }
    return {
        "robots.txt": f"User-agent: *\nAllow: /\n\nSitemap: {host}sitemap.xml\n",
        "sitemap.xml": sitemap(host, found, dates),
    }
