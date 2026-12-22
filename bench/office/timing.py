from functools import cache
from concurrent.futures import ThreadPoolExecutor
from collections import deque
from capture import Display
import random
import statistics
import time

import psutil
from PIL import Image, ImageChops, ImageFilter

from common import metadata, out, row, save, sp

commands = {}
rng = random.Random(413)
samples = []
rows = []
hashes = {}
colors = ['#d0217a', '#1aba81', '#2546bc']


# Main canvas bounds in the fixed Xvfb desktop, excluding thumbnail rails.
bounds = {
    ('Nosos', 'docx'): (450, 380, 1250, 940),
    ('Wathaeq', 'pdf'): (490, 320, 1320, 950),
    ('qpdfview', 'pdf'): (510, 295, 1085, 940),
    ('Shara2e7', 'pptx'): (390, 375, 1090, 820),
    ('DesktopEditors', 'pptx'): (575, 415, 1260, 855),
    ('DesktopEditors', 'docx'): (400, 485, 1200, 920),
    ('DesktopEditors', 'xlsx'): (265, 435, 1300, 890),
    ('LibreOffice', 'docx'): (340, 155, 1160, 1120),
    ('LibreOffice', 'xlsx'): (40, 140, 1400, 1040),
    ('LibreOffice', 'pptx'): (195, 280, 1160, 1020),
    ('Jadawel', 'xlsx'): (280, 350, 1310, 860),
    ('Rosoom', 'drawio'): (385, 365, 1200, 880),
    ('drawio-desktop', 'drawio'): (265, 205, 885, 740),
}


@cache
def reference(app, ext):
    with Image.open(f'testdata/{app}-{ext}.png') as image:
        return image.copy()


def content(im, app, ext, left, top, width, height):
    # Threshold before resampling so fills and antialiasing cannot become text.
    dark = im.convert('L').point([255 if v < 145 else 0 for v in range(256)])
    # Coordinates are multiples of one marker band, in full-resolution pixels.
    if ext == 'pptx':
        region = (-.15, -2.74, 3.15, -.1)
    elif ext == 'drawio':
        # Only the interiors of the three labelled nodes in row two.
        labels = Image.new('L', (3*width, height))
        for n in range(3):
            cx = left + round((.5 + n*7/6)*width)
            cy = top + round(1.92*height)
            labels.paste(dark.crop((cx-width//4, cy-height//3, cx+width//4, cy+height//3)),
                         (n*width, 0))
        return normalize(labels)
    elif ext == 'xlsx':
        region = (.1, 1.08, 2.99, 2.7)
    elif not app:
        # Stable PDF row prefix, excluding variable page and amount fields.
        region = (-.75, 1.1, -.16, 2.95)
    else:
        region = (-.85 if ext == 'pdf' else -.08, 1.04, 1.65, 2.85)
    box = tuple(round(start + scale * fraction) for start, scale, fraction in
                zip((left, top)*2, (width, height)*2, region))
    glyphs = dark.crop(box)
    if ext == 'xlsx':
        # Suppress even dark rules spanning most of a row or column.
        for axis in (0, 1):
            for y in range(glyphs.height):
                line = (0, y, glyphs.width, y+1)
                if glyphs.crop(line).histogram()[255] > .65 * glyphs.width:
                    glyphs.paste(0, line)
            glyphs = glyphs.transpose(Image.Transpose.TRANSPOSE)
    return normalize(glyphs)


def normalize(glyphs):
    return glyphs.resize((160, 72), Image.Resampling.BOX).filter(ImageFilter.GaussianBlur(1.5))


def matches(patch, expected):
    # Same symmetric soft Dice score for every renderer and format.
    ink = sum(patch.tobytes())
    target = sum(expected.tobytes())
    # Half-resolution marker detection can round the horizontal anchor.
    overlap = max(sum(ImageChops.darker(ImageChops.offset(patch, dx, 0), expected).tobytes())
                  for dx in (-2, 0, 2))
    return target > 0 and 2 * overlap >= .65 * (ink + target)


def mask(im, rgb):
    channels = [band.point([255 if abs(v-c) < 8 else 0 for v in range(256)])
                for band, c in zip(im.split(), rgb)]
    return ImageChops.darker(channels[0], ImageChops.darker(*channels[1:]))


def shown(im, app=None, ext='pdf'):
    if app:
        im = im.crop(bounds[app, ext])
    original = im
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
    if ext == 'xlsx' and h < .85 * (boxes[0][2]-left):
        h = boxes[0][2]-left
        y = b-h
    patch = content(original, app, ext, 2*left, 2*y, 2*(boxes[0][2]-left), 2*h)
    return matches(patch, reference(app or 'CLI', ext))


def welcome():
    return sp.run(['xdotool', 'search', '--onlyvisible', '--name', '^Welcome to LibreOffice'],
                  stdout=sp.DEVNULL).returncode == 0


@cache
def display():
    return Display()


def deadline(start, now, interval=.05):
    return start + (int((now-start)/interval) + 1)*interval


def first_frame(proc, app, ext, start, setup):
    pending = deque()
    with ThreadPoolExecutor(max_workers=1) as worker:
        while time.perf_counter() - start < 30:
            if proc.poll() is not None:
                raise RuntimeError((app, 'early exit', proc.returncode))
            if setup and welcome():
                title = sp.run(['xdotool', 'getactivewindow', 'getwindowname'],
                               capture_output=True, text=True)
                if title.stdout.startswith('Welcome to LibreOffice'):
                    sp.run(['xdotool', 'key', 'alt+F4'], check=True)
                    setup = False
            due = deadline(start, time.perf_counter())
            time.sleep(max(0, due-time.perf_counter()))
            frame = display().capture(proc)
            # Fresh LibreOffice profiles show onboarding asynchronously. Never
            # admit a pre-dialog frame solely because a timeout elapsed.
            if frame and not setup:
                pending.append((worker.submit(shown, frame[2], app, ext), frame))
            while pending and pending[0][0].done():
                verdict, candidate = pending.popleft()
                if verdict.result():
                    if frame is None or frame[1] != candidate[1]:
                        raise RuntimeError((app, 'covered or changed after capture'))
                    return candidate
    if frame:
        frame[2].save(out / f'failed-{app}.png')
    raise RuntimeError((app, 'no verified document window'))


def window(app, file, trial):
    ext = file.suffix[1:]
    display()
    start = time.perf_counter()
    proc = sp.Popen([*commands[app], file])
    captured, client, im, end = first_frame(proc, app, ext, start,
                                       app == 'LibreOffice' and trial == 'first')
    time.sleep(max(0, captured + 1 - time.perf_counter()))
    root = psutil.Process(proc.pid)
    memory = root.memory_full_info().pss
    for child in root.children(recursive=True):
        try:
            memory += child.memory_full_info().pss
        except psutil.NoSuchProcess:
            continue
    check = display().capture(proc)
    if not check or check[1] != client:
        raise RuntimeError((app, 'missing, covered or changed client'))
    settled = check[2]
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
    save(f'{app}-{file.stem}-{trial}.json',
         dict(launcher=proc.pid, owner=client.pid, xid=client.xid, region=client.rect,
              captured_ms=(captured-start)*1000, capture_end_ms=(end-start)*1000,
              settled_ms=(check[0]-start)*1000, settled_end_ms=(check[3]-start)*1000))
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
