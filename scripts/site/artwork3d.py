# -*- coding: utf-8 -*-
"""Import trimmed 3D icons, hero cover, and generate 1200x630 Open Graph share images.

Rules:
- Never recolour, mirror, stretch, redraw, or enlarge any 3D artwork.
- Trim empty transparent margins from each icon via a single crop(bbox) call.
- Write responsive scale-down sizes only (160w, 320w, native <=640w; cover 720w, 1440w).
- Generate 1200x630 social share images:
  - og-maktab.png: single uncut crop from cover.webp scaled down to 1200x630.
  - og-maktab-<ar|en>.png: the six icons, scaled down, with the name and one true line.
    python scripts/site/artwork3d.py --suite-card renders only these, from img/.
  - og-<app>-<ar|en>.png: trimmed 3D icon on a dark app-tinted canvas with name and one true line.
"""
import argparse
import base64
from io import BytesIO
import json
from pathlib import Path
import sys
from PIL import Image
from playwright.sync_api import sync_playwright

HERE = Path(__file__).resolve().parent
IMG_DIR = HERE / "img"
DEFAULT_SRC = Path(r"C:\Users\MEYWD\AppData\Local\Temp\site-3d-icons")

APP_OG = [
    ("nosos", "#3B82F6", "نصوص", "Nosos", "اكتب تقاريرك بالعربية والإنجليزية في صفحة واحدة", "Write Arabic and English reports on one page"),
    ("jadawel", "#10B981", "جداول", "Jadawel", "أوراق عمل من اليمين مع تقويم أم القرى وشريط صيغ", "Right-to-left sheets with Umm al-Qura dates and formulas"),
    ("shara2e7", "#F97316", "شرائح", "Shara2e7", "عروض عربية من اليمين وملاحظات متحدث في نافذة مستقلة", "Right-to-left decks with separate speaker notes"),
    ("rosoom", "#06B6D4", "رسوم", "Rosoom", "ارسم مسارات العمل والموافقات بأسهم وتسميات عربية", "Draw workflows and approvals with Arabic and English labels"),
    ("wathaeq", "#F43F5E", "وثائق", "Wathaeq", "اقرأ العقود وابحث فيها بالعربية وضع علامة مائية", "Read PDFs, search in Arabic, and watermark a copy"),
    ("bareed", "#8B5CF6", "بريد", "Bareed", "بريدك وتقويمك وقواعدك محفوظة مشفّرة على جهازك", "Encrypted desktop mail, calendar, and local rules"),
]


def trim_icon(im: Image.Image) -> Image.Image:
    rgba = im.convert("RGBA")
    bbox = rgba.getbbox()
    if not bbox:
        raise ValueError("Empty transparent icon image")
    # Single uncut crop with 2px anti-alias safety margin inside image bounds
    x0 = max(0, bbox[0] - 2)
    y0 = max(0, bbox[1] - 2)
    x1 = min(rgba.width, bbox[2] + 2)
    y1 = min(rgba.height, bbox[3] + 2)
    return rgba.crop((x0, y0, x1, y1))


def save_scaled_webp(im: Image.Image, dest: Path, max_w: int, quality: int = 92) -> tuple[int, int]:
    out = im
    if out.width > max_w:
        out = out.resize((max_w, round(out.height * max_w / out.width)), Image.Resampling.LANCZOS)
    buf = BytesIO()
    out.save(buf, "WEBP", quality=quality, method=6)
    dest.write_bytes(buf.getvalue())
    print(f"  {dest.name:28s} {out.width}x{out.height}  {len(buf.getvalue()) // 1024:3d}KB")
    return out.width, out.height


def generate_og_cards(trimmed_icons: dict[str, Image.Image], cover_im: Image.Image) -> None:
    # 1. Home OG image (1200x630): single uncut crop from cover.webp (1440x979 -> 1440x756 -> 1200x630)
    cw, ch = cover_im.size
    crop_h = round(cw * 630 / 1200)  # 756 for 1440w
    y0 = max(0, min(ch - crop_h, 132))
    og_home = cover_im.crop((0, y0, cw, y0 + crop_h)).resize((1200, 630), Image.Resampling.LANCZOS)
    og_home.save(IMG_DIR / "og-maktab.png", "PNG", optimize=True)
    print(f"  {'og-maktab.png':28s} 1200x630  {(IMG_DIR / 'og-maktab.png').stat().st_size // 1024:3d}KB")

    # 2. App OG images (1200x630, AR and EN) rendered via headless Chromium for crisp Arabic + Latin typography
    with sync_playwright() as pw:
        browser = pw.chromium.launch(headless=True)
        page = browser.new_page(viewport={"width": 1200, "height": 630}, device_scale_factor=1)
        for slug, accent, ar_name, en_name, ar_line, en_line in APP_OG:
            im = trimmed_icons[slug]
            # Fit inside 440px without enlarging
            icon_im = im.resize((440, round(im.height * 440 / im.width)), Image.Resampling.LANCZOS) if im.width > 440 else im
            buf = BytesIO()
            icon_im.save(buf, "PNG")
            data_uri = "data:image/png;base64," + base64.b64encode(buf.getvalue()).decode("ascii")
            for lang, name, line, kicker in [
                ("ar", ar_name, ar_line, "مكتب · مختبرات حمزة"),
                ("en", en_name, en_line, "Maktab · Hamza Labs"),
            ]:
                direction = "rtl" if lang == "ar" else "ltr"
                font = "'Segoe UI', 'Tahoma', 'Arial', sans-serif" if lang == "ar" else "'Segoe UI', system-ui, sans-serif"
                html = f"""<!DOCTYPE html>
<html lang="{lang}" dir="{direction}">
<head><meta charset="utf-8"><style>
  * {{ box-sizing: border-box; margin: 0; padding: 0; }}
  body {{
    width: 1200px; height: 630px; overflow: hidden;
    background:
      radial-gradient(62% 85% at {'26%' if lang == 'ar' else '74%'} 50%, {accent}33 0%, transparent 68%),
      linear-gradient(135deg, #0D1117 0%, #111827 100%);
    color: #F0F6FC; font-family: {font};
    display: grid; grid-template-columns: 1.15fr 0.85fr;
    align-items: center; padding: 64px 76px; gap: 40px;
  }}
  .copy {{ display: flex; flex-direction: column; align-items: flex-start; gap: 22px; }}
  .kicker {{
    display: inline-flex; align-items: center; gap: 10px;
    font-size: 22px; font-weight: 700; color: {accent};
    letter-spacing: 0.01em;
  }}
  .dot {{ width: 12px; height: 12px; border-radius: 3px; background: {accent}; display: inline-block; }}
  h1 {{ font-size: 74px; font-weight: 800; line-height: 1.12; color: #FFFFFF; }}
  p {{ font-size: 30px; line-height: 1.5; color: #C9D1D9; max-width: 24ch; }}
  .domain {{ font-size: 20px; color: #8B949E; font-family: Consolas, monospace; margin-top: 8px; direction: ltr; unicode-bidi: isolate; align-self: flex-start; }}
  .art {{ display: flex; align-items: center; justify-content: center; }}
  .art img {{ width: 420px; height: auto; filter: drop-shadow(0 28px 42px rgba(0, 0, 0, 0.55)); }}
</style></head>
<body>
  <div class="copy">
    <div class="kicker"><span class="dot"></span><span>{kicker}</span></div>
    <h1>{name}</h1>
    <p>{line}</p>
    <div class="domain">{slug}.hamzalabs.dev</div>
  </div>
  <div class="art"><img src="{data_uri}" alt="" /></div>
</body></html>"""
                page.set_content(html, wait_until="load")
                dest = IMG_DIR / f"og-{slug}-{lang}.png"
                page.screenshot(path=str(dest))
                print(f"  {dest.name:28s} 1200x630  {dest.stat().st_size // 1024:3d}KB")
        browser.close()


def generate_suite_cards() -> None:
    icons = "".join(
        '<img src="data:image/webp;base64,' + base64.b64encode((IMG_DIR / f"icon3d-{slug}-320.webp").read_bytes()).decode("ascii") + '" alt="" />'
        for slug, *_ in APP_OG
    )
    with sync_playwright() as pw:
        browser = pw.chromium.launch(headless=True)
        page = browser.new_page(viewport={"width": 1200, "height": 630}, device_scale_factor=1)
        for lang, name, line, kicker in (
            ("ar", "مكتب", "ستة تطبيقات مكتبية مجانية بالعربية والإنجليزية", "مختبرات حمزة"),
            ("en", "Maktab", "Six free office apps in Arabic and English", "Hamza Labs"),
        ):
            page.set_content(f"""<!DOCTYPE html>
<html lang="{lang}" dir="{'rtl' if lang == 'ar' else 'ltr'}">
<head><meta charset="utf-8"><style>
  * {{ box-sizing: border-box; margin: 0; padding: 0; }}
  body {{
    width: 1200px; height: 630px; overflow: hidden;
    background: linear-gradient(135deg, #0D1117 0%, #111827 100%);
    color: #F0F6FC; font-family: 'Segoe UI', 'Tahoma', 'Arial', sans-serif;
    display: grid; grid-template-columns: 0.8fr 1.2fr; align-items: center; padding: 64px 76px; gap: 48px;
  }}
  .copy {{ display: flex; flex-direction: column; align-items: flex-start; gap: 22px; }}
  .kicker {{ font-size: 22px; font-weight: 700; color: #E0AC45; }}
  h1 {{ font-size: 82px; font-weight: 800; line-height: 1.12; color: #FFFFFF; }}
  p {{ font-size: 30px; line-height: 1.5; color: #C9D1D9; }}
  .domain {{ font-size: 20px; color: #8B949E; font-family: Consolas, monospace; direction: ltr; }}
  .art {{ display: grid; grid-template-columns: repeat(3, 1fr); gap: 34px 26px; align-items: center; }}
  .art img {{ width: 100%; height: auto; filter: drop-shadow(0 18px 26px rgba(0, 0, 0, 0.5)); }}
</style></head>
<body>
  <div class="copy"><div class="kicker">{kicker}</div><h1>{name}</h1><p>{line}</p><div class="domain">maktab.hamzalabs.dev</div></div>
  <div class="art">{icons}</div>
</body></html>""", wait_until="load")
            page.screenshot(path=str(IMG_DIR / f"og-maktab-{lang}.png"))
        browser.close()


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--src", type=Path, default=DEFAULT_SRC)
    args = parser.parse_args()

    IMG_DIR.mkdir(parents=True, exist_ok=True)
    manifest: dict[str, dict] = {}

    cover_im = Image.open(args.src / "cover.webp").convert("RGB")
    w1, h1 = save_scaled_webp(cover_im, IMG_DIR / "cover-3d-720.webp", 720, quality=92)
    w2, h2 = save_scaled_webp(cover_im, IMG_DIR / "cover-3d-1440.webp", 1440, quality=94)
    manifest["cover"] = {"w1": w1, "h1": h1, "w2": w2, "h2": h2}

    trimmed_icons: dict[str, Image.Image] = {}
    for slug, *_ in APP_OG:
        im = trim_icon(Image.open(args.src / f"{slug}.webp"))
        trimmed_icons[slug] = im
        s160 = save_scaled_webp(im, IMG_DIR / f"icon3d-{slug}-160.webp", 160, quality=92)
        s320 = save_scaled_webp(im, IMG_DIR / f"icon3d-{slug}-320.webp", 320, quality=92)
        s640 = save_scaled_webp(im, IMG_DIR / f"icon3d-{slug}-640.webp", min(640, im.width), quality=94)
        manifest[slug] = {
            "sizes": [
                {"file": f"icon3d-{slug}-160.webp", "w": s160[0], "h": s160[1]},
                {"file": f"icon3d-{slug}-320.webp", "w": s320[0], "h": s320[1]},
                {"file": f"icon3d-{slug}-640.webp", "w": s640[0], "h": s640[1]},
            ],
            "w": s640[0],
            "h": s640[1],
        }

    (HERE / "artwork3d.json").write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
    generate_og_cards(trimmed_icons, cover_im)
    print("3D artwork and OG cards ready.")


if __name__ == "__main__":
    if "--suite-card" in sys.argv:
        generate_suite_cards()
    else:
        main()
