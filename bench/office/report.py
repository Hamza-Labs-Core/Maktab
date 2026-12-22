"""Update only the performance sections after reviewing the frames."""
from pathlib import Path

from collect import read


def performance(rows):
    return '\n'.join([
        '| Measure | Program | Version | Median and full range or exact bytes | Evidence |',
        '|---|---|---|---|---|',
        *['| {feature} | {app} | {version} | {note} | [run]({evidence_url}) |'.format(**row)
          for row in rows]
    ])


def first_runs(folder):
    lines = ['| Input | Program | Operation | ms | PSS MiB |', '|---|---|---|---:|---:|']
    for path in sorted(folder.glob('office-*.json')):
        ext = path.stem.split('-')[1].replace('allpages', 'pdf').upper()
        for sample in read(path)['first']:
            key, = [k for k in sample if k.endswith(' ms')]
            pss = sample.get('PSS bytes')
            memory = f'{pss / 2**20:.2f}' if pss else '-'
            lines.append(f"| {sample['size']} {ext} | {sample['app']} | {key[:-3]} | "
                         f"{sample[key]:.2f} | {memory} |")
    return '\n'.join(lines)


if __name__ == '__main__':
    root = Path('results')
    report = root / 'report.md'
    text = report.read_text(encoding='utf8')
    before = text.split('\n', 1)[0] + (
        '\n\nGitHub-hosted Ubuntu 24.04 x64. A measurement indicates an observation, '
        'not a win. Compare only programs in the same job and operation. '
        'See the [protocol](../README.md) and [sample stop frames](frames/).')
    after = text.split('## Arabic rendering')[1]
    parts = [before.rstrip(), '## Performance', performance(read(root / 'performance.json')),
             'Each warm median uses ten launches. See [raw samples](raw/) for the order, '
             'input hashes, CPU, image and versions. The largest inputs have 6,000 paragraphs, '
             '99,000 rows, 500 slides, 60 diagram pages or 2,000 PDF pages.',
             'GUI times end at visible main content. LibreOffice uses view mode while ONLYOFFICE '
             'and draw.io initialize editing controls. Zoom and window sizes vary. PSS is a '
             'process-tree snapshot one second later. CLI timings include PNG encoding and exit. '
             'Package counts exclude system dependencies. LibreOffice unpacking stops at the '
             'bundled DEBs, so do not rank installed sizes.',
             '## First openings', 'One observation per program and operation before warmup. '
             'Setup, including LibreOffice welcome dismissal, may affect this observation. '
             'Shared caches persist and the PDF CLI runs before the viewers. '
             'These observations do not measure controlled cold startup.',
             first_runs(root / 'raw'), '## Arabic rendering' + after]
    report.write_text('\n\n'.join(parts), encoding='utf8')
