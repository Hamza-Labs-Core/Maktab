import random
import statistics
import time

import psutil
from PIL import Image, ImageGrab

from common import metadata, out, row, save, sp

commands = {}
rng = random.Random(413)
samples = []
rows = []
hashes = {}
colors = ['#d0217a', '#1aba81', '#2546bc']


# Main canvas bounds in the fixed Xvfb desktop, excluding thumbnail rails.
bounds = {
    'Nosos': (450, 280, 1280, 980), 'Wathaeq': (470, 275, 1340, 990),
    'qpdfview': (500, 250, 1085, 980), 'Shara2e7': (390, 340, 1090, 850),
    'DesktopEditors': (560, 400, 1350, 1120), 'LibreOffice': (180, 120, 1450, 1160),
    'Rosoom': (340, 350, 1250, 990), 'drawio-desktop': (260, 140, 1030, 990),
}


def mask(im, rgb):
    from PIL import ImageChops
    channels = [band.point([255 if abs(v-c) < 8 else 0 for v in range(256)])
                for band, c in zip(im.split(), rgb)]
    return ImageChops.darker(channels[0], ImageChops.darker(*channels[1:]))


def shown(im, app=None, ext='pdf'):
    if app:
        area = (40, 130, 1400, 1040) if ext == 'xlsx' else bounds[app]
        if app == 'Jadawel':
            area = (265, 335, 1330, 880)
        if app == 'DesktopEditors' and ext == 'docx':
            area = (300, 400, 1350, 1120)
        im = im.crop(area)
    im = im.resize((im.width // 2, im.height // 2), Image.Resampling.NEAREST)
    if mask(im, (255, 232, 196)).histogram()[255] > 900:
        return False  # Truncation warning, including when the first page rendered.
    boxes = []
    for color in colors:
        channel = mask(im, bytes.fromhex(color[1:]))
        box = channel.getbbox()
        if not box:
            return False
        x, y, r, b = box
        w, h = r - x, b - y
        if len(boxes) == 2 and r >= im.width-3:
            # Default viewport clips the blue band at its right edge.
            if w < .5 * (boxes[1][2] - boxes[1][0]):
                return False
            w = boxes[1][2] - boxes[1][0]
        if w < 24 or h < 18 or channel.histogram()[255] < .8 * (r-x) * h:
            return False
        if not (.36 <= h/w <= (.72 if ext != 'xlsx' else 1.3)):
            return False
        if boxes:
            l, t, right, bottom = boxes[-1]
            if not (-1 <= x-right <= .32*w and abs(w-(right-l)) <= .15*w
                    and abs(t-y) <= 3 and abs(bottom-b) <= 3):
                return False
        boxes.append(box)
    left = boxes[0][0]
    # Require ink in adjacent rows or the slide title, outside the marker.
    if ext == 'pptx':
        region = (left, max(0, y-4*h), r, y-2)
    elif ext == 'drawio':
        region = (left, b+h//2, r, b+4*h//3)
    else:
        region = (max(0, left-w), b+2, r, min(im.height, b+2*h))
    if region[3] <= region[1]:
        return False
    ink = im.crop(region).convert('L').histogram()
    return sum(ink[:160]) >= (5 if ext in ('drawio', 'xlsx') else 30) and sum(ink[190:]) > sum(ink)*.6


def welcome():
    return sp.run(['xdotool', 'search', '--onlyvisible', '--name', '^Welcome to LibreOffice'],
                  stdout=sp.DEVNULL).returncode == 0


def window(app, file, trial):
    ext = file.suffix[1:]
    if shown(ImageGrab.grab(), app, ext):
        raise RuntimeError('stale document')
    start = time.perf_counter()
    proc = sp.Popen([*commands[app], file])
    setup = app == 'LibreOffice' and trial == 'first'
    while time.perf_counter() - start < 30:
        if proc.poll() is not None:
            raise RuntimeError((app, 'early exit', proc.returncode))
        if setup and welcome():
            sp.run(['xdotool', 'key', 'alt+F4'], check=True)
            setup = False
            continue
        im = ImageGrab.grab()
        captured = time.perf_counter()
        if setup and time.perf_counter() - start < 6:
            continue  # Allow the one-time onboarding dialog to appear.
        if shown(im, app, ext):
            break
        time.sleep(.025)
    else:
        im.save(out / f'failed-{app}.png')
        raise RuntimeError(app)
    time.sleep(max(0, captured + 1 - time.perf_counter()))
    root = psutil.Process(proc.pid)
    memory = root.memory_full_info().pss
    for child in root.children(recursive=True):
        try:
            memory += child.memory_full_info().pss
        except psutil.NoSuchProcess:
            continue
    settled = ImageGrab.grab()
    im.save(out / f'{app}-{file.stem}-{trial}.png')
    settled.save(out / f'{app}-{file.stem}-{trial}-settled.png')
    if app == 'LibreOffice' and welcome():
        raise RuntimeError('onboarding obscures document')
    if proc.poll() is not None:
        raise RuntimeError((app, 'early exit'))
    sp.run(['xdotool', 'key', 'alt+F4'], check=True)
    code = proc.wait(timeout=12)
    if code or not shown(settled, app, ext):
        raise RuntimeError((app, file.name, 'import or exit failed', code))
    return {'open ms': (captured-start)*1000, 'PSS bytes': memory}


first = []


def measure(fn, apps, files):
    sizes = list(files)
    rng.shuffle(apps)
    for app in apps:
        values = fn(app, files[sizes[0]], 'first')
        first.append(dict(size=sizes[0], app=app, **values))
    for size, file in files.items():
        rng.shuffle(apps)
        for app in apps:
            fn(app, file, 'warmup')
    for trial in range(10):
        rng.shuffle(sizes)
        for size in sizes:
            rng.shuffle(apps)
            for app in apps:
                values = fn(app, files[size], trial)
                samples.append(dict(size=size, app=app, trial=trial, **values))
                save('raw.json', dict(metadata(), hashes=hashes, first=first, samples=samples))
    for size, file in files.items():
        for app in apps:
            for key in values:
                data = [r[key] for r in samples if r['app'] == app and r['size'] == size and key in r]
                rows.append(row('performance', f'{size} {file.suffix[1:].upper()} {key}', app, 'yes',
                                f'median {statistics.median(data):.3f}, range {min(data):.3f}–{max(data):.3f}, n={len(data)}'))
    save('timings.json', rows)
