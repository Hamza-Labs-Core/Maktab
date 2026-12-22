from timing import colors, commands, hashes, measure, shown, window
import time

import psutil
from PIL import Image, ImageGrab
from reportlab.pdfgen.canvas import Canvas

from common import binary, metadata, out, row, save, sha, sp, versions

w = binary('Wathaeq')
for name, package in [('Poppler', 'poppler-utils'), ('MuPDF', 'mupdf-tools'), ('qpdfview', 'qpdfview')]:
    versions[name] = sp.check_output(['dpkg-query', '-W', '-f=${Version}', package], text=True)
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


if __name__ == '__main__':
    commands.update(Wathaeq=[w], qpdfview=['qpdfview'])
    files = {k: fixture(k, n) for k, n in [('small', 1), ('large', 200), ('very-large', 2000)]}
    measure(render, ['Wathaeq', 'MuPDF', 'Poppler'], files)
    measure(window, ['Wathaeq', 'qpdfview'], files)
