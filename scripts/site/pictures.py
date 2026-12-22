"""Import full-window website captures from GitHub Actions into scripts/site/img/.

Rule for every picture on the site: either a whole real capture or ONE uncut
rectangle from one real capture (a single crop() call plus optional resize).
No pasting, removing, moving, redrawing, or retouching.

Requires gh and Pillow. Validates that dark captures have dark documents inside
(center document-area mean luma < 100) and light captures have light documents (> 190).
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
APPS = ("Nosos", "Jadawel", "Shara2e7", "Rosoom", "Wathaeq")
WEB_SLOTS = ("web-launcher", "web-nosos", "web-jadawel", "web-shara2e7", "web-presenter", "web-rosoom", "web-wathaeq")

# Single source-and-rectangle table for every cropped detail picture.
# Whole real captures (nosos-report, jadawel-detail from compact-*, rosoom-detail)
# are imported untouched and do not appear here.
DETAIL_CROPS: dict[str, tuple[str, tuple[int, int, int, int]]] = {
    "wathaeq-detail-ar-dark": ("wathaeq-ar-dark.webp", (120, 36, 980, 574)),
    "wathaeq-detail-ar-light": ("wathaeq-ar-light.webp", (110, 36, 970, 574)),
    "wathaeq-detail-en-dark": ("wathaeq-en-dark.webp", (310, 36, 1170, 574)),
    "wathaeq-detail-en-light": ("wathaeq-en-light.webp", (310, 36, 1170, 574)),
    "bareed-detail-ar-dark": ("bareed-ar-dark.webp", (295, 90, 1265, 696)),
    "bareed-detail-ar-light": ("bareed-ar-light.webp", (15, 90, 985, 696)),
    "bareed-detail-en-dark": ("bareed-en-dark.webp", (295, 90, 1265, 696)),
    "bareed-detail-en-light": ("bareed-en-light.webp", (295, 90, 1265, 696)),
}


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


def encode_verified(image: Image.Image, label: str, mode: str, max_w: int = 1280) -> bytes:
    if image.width > max_w:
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
        raise ValueError(f"{label} failed document-area luminance check: {doc_luma:.1f} for {mode}")
    buf = BytesIO()
    image.save(buf, "WEBP", quality=90, method=6)
    data = buf.getvalue()
    print(f"  {label:34s} {image.width}x{image.height} {len(data) // 1024:3d}KB doc_luma={doc_luma:5.1f}")
    return data


def crop_detail(source: Image.Image, rect: tuple[int, int, int, int], target_w: int = 1280) -> Image.Image:
    """Create a detail view using ONE uncut rectangle crop() plus a single resize."""
    x0, y0, x1, y1 = rect
    if not (0 <= x0 < x1 <= source.width and 0 <= y0 < y1 <= source.height):
        raise ValueError(f"Crop rectangle {rect} out of bounds for {source.size}")
    cropped = source.crop(rect)
    new_h = round(cropped.height * target_w / cropped.width)
    return cropped.resize((target_w, new_h), Image.Resampling.LANCZOS)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="Validate without writing files")
    parser.add_argument("--app", action="append", choices=APPS, help="Limit to specific app(s)")
    parser.add_argument("--artifact", action="append", default=[], metavar="App=ID")
    parser.add_argument("--details", action="store_true", help="Regenerate cropped detail images from DETAIL_CROPS")
    parser.add_argument("--web-artifact", metavar="ID", help="Import web-captures CI artifact from Hamza-Labs-Core/Maktab")
    parser.add_argument("--web-slot", action="append", choices=WEB_SLOTS, help="Limit web capture import to specific slot(s)")
    args = parser.parse_args()

    pins = dict(pair.split("=", 1) for pair in args.artifact)
    selected = args.app or list(pins.keys()) or ([] if (args.web_artifact or args.details) else list(APPS))
    pending: dict[Path, bytes] = {}

    if args.web_artifact:
        url = f"repos/Hamza-Labs-Core/Maktab/actions/artifacts/{args.web_artifact}/zip"
        with ZipFile(BytesIO(subprocess.check_output(["gh", "api", url]))) as archive:
            for slot in (args.web_slot or list(WEB_SLOTS)):
                for lang in ("ar", "en"):
                    for mode in ("dark", "light"):
                        im = extract_image(archive, f"{slot}-{lang}-{mode}.png")
                        if im is not None:
                            pending[IMG_DIR / f"{slot}-{lang}-{mode}.webp"] = encode_verified(
                                im, f"{slot}-{lang}-{mode}", mode
                            )

    for app in selected:
        slug = app.lower()
        with artifact(app, pins.get(app)) as archive:
            for lang in ("ar", "en"):
                for mode in ("dark", "light"):
                    if app == "Wathaeq":
                        candidates = (f"viewer-{lang}-{mode}.png",)
                    elif app == "Jadawel":
                        candidates = (f"retina-{lang}-{mode}.png", f"editor-{lang}-{mode}.png")
                    else:
                        candidates = (f"editor-{lang}-{mode}.png",)
                    im = next((x for name in candidates if (x := extract_image(archive, name)) is not None), None)
                    if im is None:
                        raise ValueError(f"{app}: missing {candidates[0]}")
                    pending[IMG_DIR / f"{slug}-{lang}-{mode}.webp"] = encode_verified(
                        im, f"{slug}-{lang}-{mode}", mode
                    )
                    if app == "Nosos":
                        rep = extract_image(archive, f"report-{lang}-{mode}.png")
                        if rep is not None:
                            pending[IMG_DIR / f"nosos-report-{lang}-{mode}.webp"] = encode_verified(
                                rep, f"nosos-report-{lang}-{mode}", mode
                            )
                    elif app == "Jadawel":
                        compact = extract_image(archive, f"compact-{lang}-{mode}.png")
                        if compact is None:
                            raise ValueError(f"Jadawel: missing compact-{lang}-{mode}.png")
                        pending[IMG_DIR / f"jadawel-detail-{lang}-{mode}.webp"] = encode_verified(
                            compact, f"jadawel-detail-{lang}-{mode}", mode
                        )
                    elif app == "Rosoom":
                        det = extract_image(archive, f"editor-{lang}-detail-{mode}.png")
                        if det is not None:
                            pending[IMG_DIR / f"rosoom-detail-{lang}-{mode}.webp"] = encode_verified(
                                det, f"rosoom-detail-{lang}-{mode}", mode
                            )
                    elif app == "Shara2e7":
                        for n in (2, 3, 4):
                            sl = extract_image(archive, f"slide-{lang}-{mode}-{n}.png")
                            if sl is not None:
                                pending[IMG_DIR / f"shara2e7-slide{n}-{lang}-{mode}.webp"] = encode_verified(
                                    sl, f"shara2e7-slide{n}-{lang}-{mode}", mode
                                )

    if args.details or "Wathaeq" in selected:
        for name, (src_name, rect) in DETAIL_CROPS.items():
            if not args.details and not name.startswith("wathaeq-"):
                continue
            src_path = IMG_DIR / src_name
            if src_path in pending:
                src_im = Image.open(BytesIO(pending[src_path])).convert("RGB")
            else:
                src_im = Image.open(src_path).convert("RGB")
            mode = "dark" if name.endswith("-dark") else "light"
            pending[IMG_DIR / f"{name}.webp"] = encode_verified(
                crop_detail(src_im, rect), name, mode
            )

    if not args.check:
        IMG_DIR.mkdir(parents=True, exist_ok=True)
        for path, data in pending.items():
            path.write_bytes(data)
        subprocess.run([sys.executable, "-B", str(HERE / "apps.py")], check=True)


if __name__ == "__main__":
    main()
