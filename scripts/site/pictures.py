"""Import full-window website captures from GitHub Actions into scripts/site/img/.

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


def encode_verified(image: Image.Image, label: str, mode: str, max_w: int = 1280, min_light: float = 190.0) -> bytes:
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
    if (mode == "dark" and doc_luma >= 100) or (mode == "light" and doc_luma <= min_light):
        raise ValueError(f"{label} failed document-area luminance check: {doc_luma:.1f} for {mode}")
    buf = BytesIO()
    image.save(buf, "WEBP", quality=90, method=6)
    data = buf.getvalue()
    print(f"  {label:34s} {image.width}x{image.height} {len(data) // 1024:3d}KB doc_luma={doc_luma:5.1f}")
    return data


def build_jadawel_detail(im: Image.Image, lang: str) -> Image.Image:
    """Build a crisp 1280x740 formula/buttons/E15/status detail view from a 2x 2880x1800 retina capture."""
    w, h = im.size
    if w < 2400 or h < 1500:
        raise ValueError(f"Expected 2x Jadawel retina capture (>=2400x1500), got {w}x{h}")
    cw = 1617  # colA (772) + colEF (845)
    ch = 90 + 72 + 51 + 96 + 564 + 62  # 935 -> scales to 1280x740
    canvas = Image.new("RGB", (cw, ch))
    if lang == "en":
        y = 0
        # 1. Toolbar: Formula + formatting on left, Number format / Hijri date / SAR on right
        canvas.paste(im.crop((0, 77, 995, 167)), (0, y))
        canvas.paste(im.crop((2258, 77, 2880, 167)), (995, y)); y += 90
        # 2. Formula bar: E15 fx =SUM(E4:E14)
        canvas.paste(im.crop((0, 167, cw, 239)), (0, y)); y += 72
        # 3. Column headers: A | E (green) | F
        canvas.paste(im.crop((0, 239, 772, 290)), (0, y))
        canvas.paste(im.crop((2033, 239, 2878, 290)), (772, y)); y += 51
        # 4. Row 2 headers: Branch | Q1 sales | Target
        canvas.paste(im.crop((0, 439, 772, 535)), (0, y))
        canvas.paste(im.crop((2033, 439, 2878, 535)), (772, y)); y += 96
        # 5. Rows 10-15 including green E15 cell
        canvas.paste(im.crop((0, 1174, 772, 1738)), (0, y))
        canvas.paste(im.crop((2033, 1174, 2878, 1738)), (772, y)); y += 564
        # 6. Status bar: Q1 sales · Sum · Average + Saved on this device + 100%
        canvas.paste(im.crop((0, 1738, 950, 1800)), (0, y))
        canvas.paste(im.crop((2213, 1738, 2880, 1800)), (950, y))
    else:
        y = 0
        # 1. Toolbar (RTL): SAR / Hijri date / Number format on left, formatting + Formula on right
        canvas.paste(im.crop((0, 77, 615, 167)), (0, y))
        canvas.paste(im.crop((1878, 77, 2880, 167)), (615, y)); y += 90
        # 2. Formula bar (RTL): =SUM(E4:E14) fx E15
        canvas.paste(im.crop((w - cw, 167, w, 239)), (0, y)); y += 72
        # 3. Column headers (RTL): F | E (green) | A
        canvas.paste(im.crop((2, 239, 847, 290)), (0, y))
        canvas.paste(im.crop((2108, 239, 2880, 290)), (845, y)); y += 51
        # 4. Row 2 headers (RTL): Target | Q1 sales | Branch
        canvas.paste(im.crop((2, 439, 847, 535)), (0, y))
        canvas.paste(im.crop((2108, 439, 2880, 535)), (845, y)); y += 96
        # 5. Rows 10-15 (RTL) including green E15 cell
        canvas.paste(im.crop((2, 1174, 847, 1738)), (0, y))
        canvas.paste(im.crop((2108, 1174, 2880, 1738)), (845, y)); y += 564
        # 6. Status bar (RTL): 100% + Saved on this device on left, Sum & Average on right
        canvas.paste(im.crop((0, 1738, 667, 1800)), (0, y))
        canvas.paste(im.crop((1930, 1738, 2880, 1800)), (667, y))
    return canvas


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="Validate without writing files")
    parser.add_argument("--app", action="append", choices=APPS, help="Limit to specific app(s)")
    parser.add_argument("--artifact", action="append", default=[], metavar="App=ID")
    parser.add_argument("--web-artifact", metavar="ID", help="Import web-captures CI artifact from Hamza-Labs-Core/Maktab")
    parser.add_argument("--web-slot", action="append", choices=WEB_SLOTS, help="Limit web capture import to specific slot(s)")
    args = parser.parse_args()

    pins = dict(pair.split("=", 1) for pair in args.artifact)
    selected = args.app or list(pins.keys()) or ([] if args.web_artifact else list(APPS))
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
                        if im.width >= 2400 and im.height >= 1500:
                            det = build_jadawel_detail(im, lang)
                            pending[IMG_DIR / f"jadawel-detail-{lang}-{mode}.webp"] = encode_verified(
                                det, f"jadawel-detail-{lang}-{mode}", mode, min_light=155.0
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

    if not args.check:
        IMG_DIR.mkdir(parents=True, exist_ok=True)
        for path, data in pending.items():
            path.write_bytes(data)
        subprocess.run([sys.executable, "-B", str(HERE / "apps.py")], check=True)


if __name__ == "__main__":
    main()
