"""Import 1x and real 2x website captures from GitHub Actions or local dirs into scripts/site/img/.

Rules for every picture on the site:
1. Either a whole real capture or ONE uncut rectangle from one real capture
   (a single crop() call plus optional scale-down resize). Never enlarge.
   No pasting, removing, moving, redrawing, or retouching.
2. Dark captures must have dark documents inside (center mean luma < 100)
   and light captures must have light documents (> 190).
3. Sections making an Arabic, RTL, or Hijri claim use an always-Arabic picture
   on both Arabic and English pages (marked in PICTURES / data-shot-lang="ar").
"""
import argparse
from io import BytesIO
import json
from pathlib import Path
import subprocess
import sys
from zipfile import ZipFile

from PIL import Image, ImageStat

HERE = Path(__file__).resolve().parent
IMG_DIR = HERE / "img"
APPS = ("Bareed", "Nosos", "Jadawel", "Shara2e7", "Rosoom", "Wathaeq")
WEB_SLOTS = ("web-launcher", "web-nosos", "web-jadawel", "web-shara2e7", "web-presenter", "web-rosoom", "web-wathaeq")
WEBP_QUALITY = 95

# Single picture metadata table:
# - w, h: 1x logical dimensions (keeps layout stable; never upscaled)
# - always_ar: True when every appearance of this shot is in an Arabic/RTL claim
# - closeup: True when the shot is a close-up / compact view with a display width cap
# - max_display_w: CSS max display width in px (caps close-ups so they never enlarge)
PICTURES: dict[str, dict] = {
    "nosos":           {"w": 1280, "h": 800, "always_ar": False, "closeup": False},
    "nosos-report":    {"w": 1264, "h": 790, "always_ar": False, "closeup": False},
    "nosos-styles":    {"w": 1280, "h": 800, "always_ar": False, "closeup": False},
    "jadawel":         {"w": 1280, "h": 800,  "always_ar": False, "closeup": False},
    "jadawel-hijri":   {"w": 1440, "h": 900, "always_ar": False, "closeup": False},
    "jadawel-hijri-detail": {"w": 1316, "h": 716, "always_ar": False, "closeup": False},
    "jadawel-detail":  {"w": 1024, "h": 700,  "always_ar": False, "closeup": True,  "max_display_w": 840},
    "shara2e7":        {"w": 1280, "h": 800,  "always_ar": False, "closeup": False},
    "shara2e7-slide2": {"w": 1280, "h": 720,  "always_ar": False,  "closeup": False},
    "shara2e7-slide3": {"w": 1280, "h": 720,  "always_ar": False, "closeup": False},
    "shara2e7-slide4": {"w": 1280, "h": 720,  "always_ar": False, "closeup": False},
    "rosoom":          {"w": 1280, "h": 800,  "always_ar": False, "closeup": False},
    "rosoom-compact":  {"w": 1024, "h": 700, "always_ar": True, "closeup": True, "max_display_w": 840},
    "rosoom-detail":   {"w": 1280, "h": 800,  "always_ar": False,  "closeup": False},
    "rosoom-tables":   {"w": 1280, "h": 800,  "always_ar": False,  "closeup": False},
    "rosoom-visio":    {"w": 1280, "h": 800,  "always_ar": False,  "closeup": False},
    "wathaeq":         {"w": 1280, "h": 800,  "always_ar": False, "closeup": False},
    "wathaeq-detail":  {"w": 1280, "h": 800,  "always_ar": False,  "closeup": False},
    "wathaeq-text":    {"w": 1280, "h": 800,  "always_ar": False,  "closeup": False},
    "wathaeq-compare": {"w": 1280, "h": 800,  "always_ar": False,  "closeup": False},
    "wathaeq-blackout": {"w": 1120, "h": 350, "always_ar": False, "closeup": False},
    "bareed":          {"w": 1280, "h": 803,  "always_ar": False, "closeup": False},
    "bareed-calendar": {"w": 1280, "h": 800, "always_ar": False, "closeup": False},
    "bareed-rules":    {"w": 1280, "h": 800, "always_ar": False, "closeup": False},
    "bareed-compose":  {"w": 1280, "h": 800, "always_ar": True, "closeup": False},
    "bareed-detail":   {"w": 970,  "h": 606,  "always_ar": False, "closeup": True,  "max_display_w": 760},
}

PENDING_2X: set[str] = set()
DETAIL_CROPS: dict[str, tuple[str, tuple[int, int, int, int], int]] = {}


def artifact(app: str, number: str | None) -> ZipFile:
    url = f"repos/Hamza-Labs-Core/{app}/actions/artifacts"
    if not number:
        name = app.lower() + "-website"
        entries = json.loads(subprocess.check_output(["gh", "api", f"{url}?name={name}"]))["artifacts"]
        number = str(max(e["id"] for e in entries if not e["expired"] and e["name"] == name))
    print(app, number, flush=True)
    return ZipFile(BytesIO(subprocess.check_output(["gh", "api", f"{url}/{number}/zip"])))


def extract_image(archive: ZipFile, filename: str) -> Image.Image | None:
    matches = [item for item in archive.namelist() if Path(item).name == filename]
    if not matches:
        return None
    with Image.open(BytesIO(archive.read(matches[0]))) as im:
        return im.convert("RGB")


def load_local_image(directory: Path, candidates: tuple[str, ...]) -> Image.Image | None:
    for name in candidates:
        p = directory / name
        if p.is_file():
            with Image.open(p) as im:
                return im.convert("RGB")
    return None


def encode_verified(image: Image.Image, label: str, mode: str, max_w: int | None = 1280) -> bytes:
    """Scale down only (never enlarge), validate theme luminance, and encode crisp WebP."""
    if max_w is not None and image.width > max_w:
        new_h = round(image.height * max_w / image.width)
        image = image.resize((max_w, new_h), Image.Resampling.LANCZOS)
    box = (
        int(image.width * 0.22),
        int(image.height * 0.22),
        int(image.width * 0.78),
        int(image.height * 0.78),
    )
    doc_luma = ImageStat.Stat(image.crop(box).convert("L")).mean[0]
    if (mode == "dark" and doc_luma >= 100) or (mode == "light" and doc_luma <= 190):
        raise ValueError(f"{label} failed luminance check: {doc_luma:.1f} for {mode}")
    buf = BytesIO()
    image.save(buf, "WEBP", quality=WEBP_QUALITY, method=6)
    data = buf.getvalue()
    print(f"  {label:38s} {image.width}x{image.height} {len(data) // 1024:3d}KB doc_luma={doc_luma:5.1f}")
    return data


def crop_detail(source: Image.Image, rect: tuple[int, int, int, int], base_w: int = 1280, max_w: int | None = None) -> Image.Image:
    """Create a detail view using ONE uncut rectangle crop() plus optional scale-down only."""
    scale = source.width / base_w
    x0, y0, x1, y1 = (round(c * scale) for c in rect)
    if not (0 <= x0 < x1 <= source.width and 0 <= y0 < y1 <= source.height):
        raise ValueError(f"Crop rectangle {(x0, y0, x1, y1)} out of bounds for {source.size}")
    cropped = source.crop((x0, y0, x1, y1))
    if max_w is not None and cropped.width > max_w:
        new_h = round(cropped.height * max_w / cropped.width)
        return cropped.resize((max_w, new_h), Image.Resampling.LANCZOS)
    return cropped


def queue_pair(
    pending: dict[Path, bytes],
    shot: str,
    lang: str,
    mode: str,
    im_1x: Image.Image | None,
    im_2x: Image.Image | None,
    max_w_1x: int = 1280,
    max_w_2x: int = 2560,
) -> None:
    """Queue verified 1x and (when genuinely available) 2x WebP outputs without ever enlarging."""
    src_for_1x = im_2x if im_2x is not None else im_1x
    if src_for_1x is None:
        raise ValueError(f"Missing image source for {shot}-{lang}-{mode}")
    pending[IMG_DIR / f"{shot}-{lang}-{mode}.webp"] = encode_verified(
        src_for_1x, f"{shot}-{lang}-{mode}", mode, max_w=max_w_1x
    )
    if im_2x is not None and im_2x.width > max_w_1x:
        pending[IMG_DIR / f"{shot}-{lang}-{mode}@2x.webp"] = encode_verified(
            im_2x, f"{shot}-{lang}-{mode}@2x", mode, max_w=max_w_2x
        )


def import_app_images(
    pending: dict[Path, bytes],
    app: str,
    getter,
    include_rosoom_detail: bool = False,
) -> None:
    slug = app.lower()
    for lang in ("ar", "en"):
        for mode in ("dark", "light"):
            if app == "Bareed":
                for view in ("inbox", "calendar", "rules", "compose"):
                    name = f"{view}-{lang}-{mode}.png"
                    image = getter((name,))
                    if image is None or image.size != (2880, 1800):
                        raise ValueError(f"Expected {name} at 2880x1800")
                    shot = "bareed" if view == "inbox" else f"bareed-{view}"
                    queue_pair(pending, shot, lang, mode, None, image)
                continue
            if app == "Nosos":
                for view, shot in (("retina", "nosos"), ("report", "nosos-report")):
                    source = getter((f"{view}-{lang}-{mode}@2x.png", f"{view}-{lang}-{mode}.png"))
                    if view == "report" and source is not None and source.width * 5 != source.height * 8:
                        print("  the capture is a bare page in one language: keeping the bilingual nosos-report")
                        continue
                    if source is None or source.width < 2160 or source.width * 5 != source.height * 8:
                        raise ValueError(f"Expected a wide bilingual capture for {shot}-{lang}-{mode} at least 2160 pixels wide")
                    queue_pair(pending, shot, lang, mode, None, source, source.width // 2, source.width)
                styles = getter((f"feature-styles-{lang}-{mode}.png",))
                if styles is not None:
                    queue_pair(pending, "nosos-styles", lang, mode, None, styles, max_w_1x=1280, max_w_2x=2560)
                continue
            if app == "Wathaeq":
                im_2x = getter((f"viewer-{lang}-{mode}@2x.png", f"retina-{lang}-{mode}.png"))
                im_1x = getter((f"viewer-{lang}-{mode}.png",))
            elif app == "Jadawel":
                im_2x = getter((f"retina-{lang}-{mode}.png", f"editor-{lang}-{mode}@2x.png"))
                im_1x = getter((f"editor-{lang}-{mode}.png",))
            else:
                im_2x = getter((f"editor-{lang}-{mode}@2x.png", f"retina-{lang}-{mode}.png"))
                im_1x = getter((f"editor-{lang}-{mode}.png",))
            if app == "Jadawel":
                for view, shot in (("retina", "jadawel-hijri"), ("detail", "jadawel-hijri-detail")):
                    image = getter((f"{view}-hijri-{lang}-{mode}.png",))
                    if image is not None:
                        meta = PICTURES[shot]
                        if image.size != (2 * meta["w"], 2 * meta["h"]):
                            raise ValueError(f"Unexpected {shot} size {image.size}")
                        queue_pair(pending, shot, lang, mode, None, image, meta["w"], image.width)
                if im_1x is None and im_2x is None:
                    continue
            queue_pair(pending, slug, lang, mode, im_1x, im_2x, max_w_1x=1280, max_w_2x=2560)

            if app == "Jadawel":
                cmp_2x = getter((f"compact-{lang}-{mode}@2x.png",))
                cmp_1x = getter((f"compact-{lang}-{mode}.png",))
                if cmp_2x is None and cmp_1x is not None and cmp_1x.width > 1024:
                    cmp_2x = cmp_1x
                if cmp_1x is None and cmp_2x is None:
                    raise ValueError(f"Jadawel: missing compact-{lang}-{mode}.png")
                queue_pair(pending, "jadawel-detail", lang, mode, cmp_1x, cmp_2x, max_w_1x=1024, max_w_2x=2048)
            elif app == "Rosoom":
                compact = getter((f"editor-{lang}-compact-{mode}@2x.png",))
                if compact is None or compact.size != (2048, 1400):
                    raise ValueError(f"Missing 2x compact Rosoom window for {lang}-{mode}")
                queue_pair(pending, "rosoom-compact", lang, mode, None, compact, 1024, 2048)
                # The tables of a shop fill the page. The older sample is mostly empty canvas.
                tables = getter((f"editor-{lang}-shop-{mode}@2x.png",))
                if tables is None:
                    print("  no capture of the shop tables: keeping the present rosoom-tables")
                elif tables.size != (2880, 1800):
                    raise ValueError(f"Expected a 2x capture of the Rosoom tables for {lang}-{mode}")
                else:
                    queue_pair(pending, "rosoom-tables", lang, mode, None, tables)
                visio = getter((f"editor-visio-network-{lang}-{mode}@2x.png",))
                if visio is not None:
                    queue_pair(pending, "rosoom-visio", lang, mode, None, visio, max_w_1x=1280, max_w_2x=2560)
                if include_rosoom_detail:
                    detail = getter((f"editor-{lang}-detail-{mode}@2x.png",))
                    if detail is None or detail.size != (2880, 1800):
                        raise ValueError(f"Missing 2x Rosoom detail for {lang}-{mode}")
                    queue_pair(pending, "rosoom-detail", lang, mode, None, detail)
            elif app == "Wathaeq":
                det_2x = getter((f"detail-{lang}-{mode}.png", f"detail-{lang}-{mode}@2x.png"))
                if det_2x is not None:
                    queue_pair(pending, "wathaeq-detail", lang, mode, None, det_2x, max_w_1x=1280, max_w_2x=2560)
                typed = getter((f"retina-{lang}-text-{mode}.png",))
                if typed is not None:
                    queue_pair(pending, "wathaeq-text", lang, mode, None, typed, max_w_1x=1280, max_w_2x=2560)
                versions = getter((f"retina-{lang}-compare-contract-{mode}.png",))
                if versions is not None:
                    queue_pair(pending, "wathaeq-compare", lang, mode, None, versions, max_w_1x=1280, max_w_2x=2560)
                marks = getter((f"retina-{lang}-blacked-out-{mode}.png",))
                if marks is not None:
                    # The top of the page down to the line above the table, where only whole words are covered.
                    x, y = (93, 362) if lang == "ar" else (540, 388)
                    marks = crop_detail(marks, (x, y, x + 2240, y + 700), base_w=2880)
                    queue_pair(pending, "wathaeq-blackout", lang, mode, None, marks, max_w_1x=1120, max_w_2x=2240)
            elif app == "Shara2e7":
                for n in (2, 3, 4):
                    sl_2x = getter((f"slide-{lang}-{mode}-{n}@2x.png",))
                    sl_1x = getter((f"slide-{lang}-{mode}-{n}.png",))
                    if sl_2x is None and sl_1x is not None and sl_1x.width > 1280:
                        sl_2x = sl_1x
                    if sl_1x is not None or sl_2x is not None:
                        queue_pair(pending, f"shara2e7-slide{n}", lang, mode, sl_1x, sl_2x, max_w_1x=1280, max_w_2x=2560)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="Validate without writing files")
    parser.add_argument("--app", action="append", choices=APPS, help="Limit to specific app(s)")
    parser.add_argument("--artifact", action="append", default=[], metavar="App=ID")
    parser.add_argument("--local", action="append", default=[], metavar="App=DIR", help="Import from local PNG directory")
    parser.add_argument("--rosoom-detail", action="store_true", help="Include separately approved Rosoom detail captures")
    parser.add_argument("--details", action="store_true", help="Regenerate cropped detail images from DETAIL_CROPS")
    parser.add_argument("--web-artifact", metavar="ID", help="Import web-captures CI artifact from Hamza-Labs-Core/Maktab")
    parser.add_argument("--web-slot", action="append", choices=WEB_SLOTS, help="Limit web capture import to specific slot(s)")
    args = parser.parse_args()

    pins = dict(pair.split("=", 1) for pair in args.artifact)
    locals_map = {k: Path(v) for k, v in (pair.split("=", 1) for pair in args.local)}
    selected = args.app or list(pins.keys()) or list(locals_map.keys()) or ([] if (args.web_artifact or args.details) else list(APPS))
    pending: dict[Path, bytes] = {}

    if args.web_artifact:
        url = f"repos/Hamza-Labs-Core/Maktab/actions/artifacts/{args.web_artifact}/zip"
        with ZipFile(BytesIO(subprocess.check_output(["gh", "api", url]))) as archive:
            for slot in (args.web_slot or list(WEB_SLOTS)):
                for lang in ("ar", "en"):
                    for mode in ("dark", "light"):
                        im_2x = extract_image(archive, f"{slot}-{lang}-{mode}@2x.png")
                        im_1x = extract_image(archive, f"{slot}-{lang}-{mode}.png")
                        if im_1x is not None or im_2x is not None:
                            queue_pair(pending, slot, lang, mode, im_1x, im_2x, max_w_1x=1280, max_w_2x=2560)

    for app in selected:
        if app in locals_map:
            local_dir = locals_map[app]
            print(app, local_dir, flush=True)
            import_app_images(pending, app, lambda cands, d=local_dir: load_local_image(d, cands), args.rosoom_detail)
        else:
            with artifact(app, pins.get(app)) as archive:
                import_app_images(
                    pending,
                    app,
                    lambda cands, a=archive: next((x for name in cands if (x := extract_image(a, name)) is not None), None),
                    args.rosoom_detail,
                )

    if args.details:
        for name, (src_stem, rect, base_w) in DETAIL_CROPS.items():
            mode = "dark" if name.endswith("-dark") else "light"
            crop_w_1x = rect[2] - rect[0]
            p2 = IMG_DIR / f"{src_stem}@2x.webp"
            p1 = IMG_DIR / f"{src_stem}.webp"
            im_2x = None
            if p2 in pending:
                im_2x = Image.open(BytesIO(pending[p2])).convert("RGB")
            elif p2.is_file():
                im_2x = Image.open(p2).convert("RGB")
            if p1 in pending:
                im_1x = Image.open(BytesIO(pending[p1])).convert("RGB")
            else:
                im_1x = Image.open(p1).convert("RGB")
            if im_2x is not None:
                c2 = crop_detail(im_2x, rect, base_w=base_w, max_w=crop_w_1x * 2)
                pending[IMG_DIR / f"{name}@2x.webp"] = encode_verified(c2, f"{name}@2x", mode, max_w=crop_w_1x * 2)
                pending[IMG_DIR / f"{name}.webp"] = encode_verified(c2, name, mode, max_w=crop_w_1x)
            else:
                c1 = crop_detail(im_1x, rect, base_w=base_w, max_w=crop_w_1x)
                pending[IMG_DIR / f"{name}.webp"] = encode_verified(c1, name, mode, max_w=crop_w_1x)

    if not pending:
        raise ValueError("No matching website captures found")
    if not args.check:
        IMG_DIR.mkdir(parents=True, exist_ok=True)
        for path, data in pending.items():
            path.write_bytes(data)
        subprocess.run([sys.executable, "-B", str(HERE / "apps.py")], check=True)


if __name__ == "__main__":
    main()
