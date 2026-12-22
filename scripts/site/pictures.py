"""Import complete website captures from GitHub Actions. Requires gh and Pillow."""
import argparse
from io import BytesIO
import json
from pathlib import Path
import subprocess
import sys
from zipfile import ZipFile

from PIL import Image, ImageStat

from downloads import SITE

HERE = Path(__file__).resolve().parent
# Left coordinate in Arabic and English, top, width, height on a 1440 × 900 capture.
CROPS = {
    "Nosos": (0, 1190, 0, 245, 334),
    "Jadawel": (760, 760, 100, 410, 255),
    "Shara2e7": (240, 290, 0, 900, 735),
    "Rosoom": (240, 240, 80, 960, 715),
    "Wathaeq": (1220, 0, 88, 220, 240),
}


def artifact(app, number):
    url = f"repos/Hamza-Labs-Core/{app}/actions/artifacts"
    if not number:
        name = app.lower() + "-website"
        entries = json.loads(subprocess.check_output(["gh", "api", f"{url}?name={name}"]))["artifacts"]
        number = max(e["id"] for e in entries if not e["expired"] and e["name"] == name)
    print(app, number, flush=True)
    return ZipFile(BytesIO(subprocess.check_output(["gh", "api", f"{url}/{number}/zip"])))


def capture(archive, name):
    entry, = [item for item in archive.namelist() if Path(item).name == name]
    with Image.open(BytesIO(archive.read(entry))) as image:
        if image.size != (1440, 900) or image.format != "PNG":
            raise ValueError(f"{name} expected 1440 × 900 PNG, got {image.size} {image.format}")
        return image.convert("RGB")


def crop(image, box, lang):
    ar, en, y, w, h = box
    x = ar if lang == "ar" else en
    return image.crop((x, y, x + w, y + h))


def encode(image, app, lang, mode, kind):
    sample = image
    if app == "Shara2e7" or (app == "Nosos" and kind != "detail"):
        sample = image.crop((0, 0, image.width, 80))
    if app == "Wathaeq" and kind == "ui":
        x = image.width - 85 if lang == "ar" else 0
        sample = image.crop((x, 0, x + 85, 34))
    mean = ImageStat.Stat(sample.convert("L")).mean[0]
    if (mode == "dark" and mean >= 70) or (mode == "light" and mean <= 200):
        raise ValueError(f"{app} {lang} {mode} {kind} unexpected brightness {mean:.2f}")
    output = BytesIO()
    image.save(output, "WEBP", lossless=True)
    result = output.getvalue()
    if len(result) > (900 if kind == "ui" else 300) * 1024:
        raise ValueError(f"{app} {lang} {mode} {kind} too large at {len(result)} bytes")
    print(f"  {lang} {mode} {kind} {len(result)} bytes, luma {mean:.1f}")
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="Validate without writing any files")
    parser.add_argument("--artifact", action="append", default=[], metavar="App=ID")
    args = parser.parse_args()
    pins = dict(pair.split("=", 1) for pair in args.artifact)
    if pins.keys() - CROPS.keys() or not all(n.isdecimal() for n in pins.values()):
        parser.error("Use an app name and numeric ID, e.g. --artifact Nosos=123")
    targets = {"ui": SITE / "assets/ui", "detail": HERE / "assets", "extra": HERE / "assets/extra"}
    pending = {}
    for app, box in CROPS.items():
        with artifact(app, pins.get(app)) as archive:
            for lang in ("ar", "en"):
                for mode in ("dark", "light"):
                    key = f"{app.lower()}-{lang}-{mode}.webp"
                    suffix = f"-{lang}-{mode}.png"
                    pdf = app == "Wathaeq"
                    window = capture(archive, ("viewer" if pdf else "editor") + suffix)
                    source = capture(archive, "detail" + suffix) if pdf else window
                    images = {"ui": window, "detail": crop(source, box, lang)}
                    if app == "Nosos":
                        images["extra"] = crop(window, (748, 342, 0, 380, 336), lang)
                    for kind, image in images.items():
                        pending[targets[kind] / key] = encode(image, app, lang, mode, kind)

    if not args.check:
        for path, data in pending.items():
            path.write_bytes(data)
        subprocess.run([sys.executable, "-B", HERE / "apps.py"], check=True)


if __name__ == "__main__":
    main()
