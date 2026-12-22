"""Recheck downloaded trial evidence using the locked measurement environment."""
import sys
from pathlib import Path

from PIL import Image

from collect import read, verify_samples
from timing import shown


def replay(folder):
    task = folder.name.removeprefix('office-')
    data = read(folder / 'raw.json')
    verify_samples(task, folder, data)
    count = 0
    for sample in data['samples']:
        app = sample['app']
        trial = sample['trial']
        prefix = f"{app}-{sample['size']}"
        if 'open ms' in sample:
            stem = f'{prefix}-{trial}'
            rect = read(folder / (stem + '.json'))['region']
            for suffix in ('.png', '-settled.png'):
                path = folder / (stem + suffix)
                with Image.open(path) as im:
                    x, y, r, b = im.getbbox()
                    if not (rect[0] <= x < r <= rect[2] and rect[1] <= y < b <= rect[3]):
                        raise ValueError((path, 'pixels outside client'))
                    if not shown(im, app, task):
                        raise ValueError((path, 'content mismatch'))
                count += 1
        else:
            name = f'{app}-batch-{trial}.png' if task == 'allpages' else f'{prefix}-page-{trial}.png'
            with Image.open(folder / name) as im:
                if im.size != (612, 792) or not shown(im.convert('RGB')):
                    raise ValueError((folder, name))
            count += 1
    print(task, count, 'frames verified')


if __name__ == '__main__':
    for arg in sys.argv[1:]:
        replay(Path(arg))
