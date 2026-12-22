import random
import statistics
import time

import psutil
from PIL import Image, ImageGrab


from common import binary, metadata, out, row, save, sha, sp, versions

commands = {}
rng = random.Random(413)
samples = []
rows = []
hashes = {}
colors = ['#d0217a', '#1aba81', '#2546bc']


def shown(im):
    pixels = im.resize((400, 300), Image.Resampling.NEAREST).getcolors(120001)
    return all(any(n > 15 and max(abs(a-b) for a, b in zip(rgb, bytes.fromhex(color[1:]))) < 8
                   for n, rgb in pixels) for color in colors)


def window(app, file, trial):
    assert not shown(ImageGrab.grab())
    start = time.perf_counter()
    proc = sp.Popen([*commands[app], file])
    while time.perf_counter() - start < 12:
        im = ImageGrab.grab()
        if shown(im):
            elapsed = time.perf_counter() - start
            time.sleep(1)
            root = psutil.Process(proc.pid)
            memory = root.memory_full_info().pss
            for child in root.children(recursive=True):
                try:
                    memory += child.memory_full_info().pss
                except psutil.NoSuchProcess:
                    continue  # Child exited during the snapshot.
            if trial == 0:
                ImageGrab.grab().save(out / f'{app}-{file.stem}.png')
            break
        time.sleep(.025)
    else:
        im.save(out / f'failed-{app}.png')
        raise RuntimeError(app)
    sp.run(['xdotool', 'key', 'alt+F4'], check=True)
    proc.wait(timeout=8)
    return {'open ms': elapsed * 1000, 'PSS bytes': memory}


def measure(fn, apps, files):
    for size, file in files.items():
        for trial in range(10):
            rng.shuffle(apps)
            for app in apps:
                values = fn(app, file, trial)
                samples.append(dict(size=size, app=app, trial=trial, **values))
                save('raw.json', dict(metadata(), hashes=hashes, samples=samples))
        for app in apps:
            for key in values:
                data = [r[key] for r in samples if r['app'] == app and r['size'] == size and key in r]
                rows.append(row('performance', f'{size} {file.suffix[1:].upper()} {key}', app, 'yes',
                                f'median {statistics.median(data):.3f}, range {min(data):.3f}–{max(data):.3f}, n={len(data)}'))
        save('timings.json', rows)


