import random
import statistics
import time

import psutil
from PIL import Image, ImageGrab
from reportlab.pdfgen.canvas import Canvas

from common import binary, metadata, out, row, save, sha, sp, versions

w = binary('Wathaeq')
for name, package in [('Poppler', 'poppler-utils'), ('MuPDF', 'mupdf-tools'), ('qpdfview', 'qpdfview')]:
    versions[name] = sp.check_output(['dpkg-query', '-W', '-f=${Version}', package], text=True)
rng = random.Random(413)
samples = []
rows = []
hashes = {}
colors = ['#d0217a', '#1aba81', '#2546bc']


def fixture(size, pages):
    file = out / (size + '.pdf')
    c = Canvas(str(file), pagesize=(612, 792), invariant=1, pageCompression=1)
    for p in range(pages):
        for i, color in enumerate(colors):
            c.setFillColor(color)
            c.rect(126 + i * 120, 660, 120, 64, fill=1, stroke=0)
        c.setFillColor('black')
        for i in range(44):
            c.drawString(40, 620 - i * 13, f'Office audit    Page {p+1}    Row {i+1}    Amount {p*i+123}')
        c.showPage()
    c.save()
    hashes[size] = sha(file)
    return file


def shown(im):
    pixels = im.resize((400, 300), Image.Resampling.NEAREST).getcolors(120001)
    return all(any(n > 15 and max(abs(a-b) for a, b in zip(rgb, bytes.fromhex(color[1:]))) < 8
                   for n, rgb in pixels) for color in colors)


def window(app, file, trial):
    assert not shown(ImageGrab.grab())
    start = time.perf_counter()
    proc = sp.Popen([w if app == 'Wathaeq' else 'qpdfview', file])
    while time.perf_counter() - start < 12:
        im = ImageGrab.grab()
        if shown(im):
            elapsed = time.perf_counter() - start
            time.sleep(1)
            root = psutil.Process(proc.pid)
            memory = sum(p.memory_full_info().pss for p in [root, *root.children(recursive=True)])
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


def render(app, file, trial):
    png = file.with_suffix('.png')
    cmd = {
        'Wathaeq': [w, '--render-png', png, '--scale', '1', file],
        'MuPDF': ['mutool', 'draw', '-r', '72', '-o', png, file, '1'],
        'Poppler': ['pdftoppm', '-singlefile', '-png', '-r', '72', file, png.with_suffix('')]
    }
    start = time.perf_counter()
    sp.run(cmd[app], check=True)
    ms = (time.perf_counter() - start) * 1000
    with Image.open(png) as im:
        assert im.size == (612, 792) and shown(im.convert('RGB')), im.size
    if trial == 0:
        png.rename(out / f'{app}-{file.stem}-page.png')
    else:
        png.unlink()
    return {'page 1 PNG ms': ms}


def measure(fn, apps):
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
                rows.append(row('performance', f'{size} PDF {key}', app, 'yes',
                                f'median {statistics.median(data):.3f}, range {min(data):.3f}–{max(data):.3f}, n={len(data)}'))
        save('timings.json', rows)


files = {k: fixture(k, n) for k, n in [('small', 1), ('large', 200), ('very-large', 2000)]}
measure(render, ['Wathaeq', 'MuPDF', 'Poppler'])
measure(window, ['Wathaeq', 'qpdfview'])
