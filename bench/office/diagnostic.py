"""Paired historical polling comparison, excluded from the benchmark."""
import random
import time

import psutil
from PIL import ImageGrab, Image

from common import out, save, sha, sp
from timing import colors, commands, mask, shown


def original(im):
    pixels = im.resize((400, 300), Image.Resampling.NEAREST).getcolors(120001)
    return all(any(n > 15 and max(abs(a-b) for a, b in zip(rgb, bytes.fromhex(color[1:]))) < 8
                   for n, rgb in pixels) for color in colors)


def previous(im):
    im = im.crop((265, 335, 1330, 880))
    ext = 'xlsx'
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


def paired(file):
    rng = random.Random(413)
    rows = []
    for trial in range(10):
        methods = [original, previous]
        rng.shuffle(methods)
        for detect in methods:
            start = time.perf_counter()
            proc = sp.Popen([*commands['Jadawel'], file])
            analysis = 0
            polls = 0
            while time.perf_counter() - start < 15:
                frame = ImageGrab.grab()
                captured = time.perf_counter()
                polls += 1
                found = detect(frame)
                end = time.perf_counter()
                analysis += end - captured
                if found:
                    break
                time.sleep(.025)
            else:
                raise RuntimeError('no content')
            cpu = psutil.Process(proc.pid).cpu_times()
            time.sleep(1)
            if not shown(frame, 'Jadawel', 'xlsx') or proc.poll() is not None:
                raise RuntimeError('invalid historical stop')
            frame.save(out / f'paired-{detect.__name__}-{trial}.png')
            sp.run(['xdotool', 'key', 'alt+F4'], check=True)
            if proc.wait(timeout=12):
                raise RuntimeError('failed exit')
            # The original included detection, the next revision timestamped the grab.
            stop = end if detect is original else captured
            rows.append(dict(trial=trial, method=detect.__name__, polls=polls,
                             ms=1000*(stop-start), analysis_ms=1000*analysis,
                             cpu_ms=1000*(cpu.user+cpu.system)))
    save('paired.json', dict(sha256=sha(file), samples=rows))
