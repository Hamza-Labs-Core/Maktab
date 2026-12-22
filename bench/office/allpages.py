import tempfile
import time
from pathlib import Path

from PIL import Image

from pdf import fixture, w
from timing import measure, shown
from common import out, sp


def render_all(app, file, trial):
    with tempfile.TemporaryDirectory() as temp:
        folder = Path(temp)
        cmd = {
            'Wathaeq': [w, 'export-images', '--format', 'png', '--dpi', '72', '-o', folder, file],
            'MuPDF': ['mutool', 'draw', '-r', '72', '-o', folder / '%d.png', file],
            'Poppler': ['pdftoppm', '-png', '-r', '72', file, folder / 'p']
        }
        start = time.perf_counter()
        sp.run(cmd[app], check=True)
        ms = (time.perf_counter() - start) * 1000
        pages = list(folder.rglob('*.png'))
        assert len(pages) == 20, len(pages)
        for png in pages:
            with Image.open(png) as im:
                assert im.size == (612, 792) and shown(im.convert('RGB'))
        (out / f'{app}-batch-{trial}.png').write_bytes(sorted(pages)[0].read_bytes())
        return {'all pages PNG ms': ms}


measure(render_all, ['Wathaeq', 'MuPDF', 'Poppler'], {'20-page': fixture('20-page', 20)})
