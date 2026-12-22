"""Update only the performance sections after reviewing the frames."""
from pathlib import Path
import re
from statistics import median

from collect import read


def public_summary(folder):
    values = {}
    for path in sorted(folder.glob('office-*.json')):
        ext = path.stem.split('-')[1]
        for sample in read(path)['samples']:
            for key in sample.keys() - {'app', 'trial', 'size'}:
                values.setdefault((ext, sample['app'], sample['size'], key), []).append(sample[key])

    def value(*key):
        return median(values[key])

    labels = {'DesktopEditors': 'ONLYOFFICE', 'drawio-desktop': 'draw.io Desktop'}
    sizes = ('small', 'large', 'very-large')
    lines = [
        '## Public summary', '',
        'Each median covers ten warm launches with synthetic files on a GitHub-hosted '
        'Ubuntu 24.04 runner. We sampled every 50 ms to see when each program showed '
        'the first content in the main document area. LibreOffice ran in view mode. '
        'Default zoom and window sizes differ. Memory is process-tree proportional '
        'set size (PSS) about one second after first content. We timed PDF to PNG '
        'separately at 72 dpi.', '',
        '### First content and memory', '',
        'Times are rounded to the nearest 50 ms and memory to whole MiB. '
        'A first-sample result gives no finer timing. Compare within a format only.', '',
        '| Format | Program | Small | Large | Very large |',
        '|---|---|---|---|---|'
    ]
    for ext in ('docx', 'xlsx', 'pptx', 'drawio', 'pdf'):
        apps = sorted({app for fmt, app, _, metric in values if fmt == ext and metric == 'open ms'})
        for app in apps:
            row = [ext.upper(), labels.get(app, app)]
            for size in sizes:
                ms = 50 * round(value(ext, app, size, 'open ms') / 50)
                mib = round(value(ext, app, size, 'PSS bytes') / 2**20)
                label = 'at the first 50 ms sample' if ms == 50 else f'{ms:,} ms'
                row.append(f'{label}, {mib} MiB')
            lines.append('| ' + ' | '.join(row) + ' |')
    gap = abs(value('pdf', 'Wathaeq', 'small', 'open ms')
              - value('pdf', 'qpdfview', 'small', 'open ms'))
    if gap < 50:
        lines.extend(['', 'Wathaeq and qpdfview differ by less than one sampling step on the small PDF. '
                      'This test cannot reliably distinguish their first-content times there.'])
    else:
        lines.extend(['', 'In the [preceding run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51029527139), '
                      'Wathaeq and qpdfview differed by less than one sampling step on the small PDF. '
                      'The latest run recorded a larger gap.'])
    lines.extend(['', '### PDF to PNG', '',
                  'The first three timings cover the first page only. The batch includes every page. '
                  'Times include command startup, encoding, writing and exit.', '',
                  '| Program | 1-page file | 200-page file | 2,000-page file | 20-page batch |',
                  '|---|---:|---:|---:|---:|'])
    for app in ('MuPDF', 'Poppler', 'Wathaeq'):
        times = [value('pdf', app, size, 'page 1 PNG ms') for size in sizes]
        times.append(value('allpages', app, '20-page', 'all pages PNG ms'))
        lines.append('| ' + app + ' | ' + ' | '.join(f'{round(t):,} ms' for t in times) + ' |')
    return '\n'.join(lines)


def performance(rows):
    return '\n'.join([
        '| Measure | Program | Version | Median and full range or exact bytes | Evidence |',
        '|---|---|---|---|---|',
        *['| {feature} | {app} | {version} | {note} | [run]({evidence_url}) |'.format(**row)
          .replace(' open ms |', ' first content ms |')
          for row in rows]
    ])


def transfer_times(path):
    groups = {}
    for label, frame in read(path).items():
        if label.endswith('-first'):
            continue
        ext, name = label.split('/')
        app = re.fullmatch(r'(.+?)-(?:small|large|very-large)-[0-9]+', name)[1]
        groups.setdefault((ext.upper(), app), []).append(frame['capture_end_ms'] - frame['captured_ms'])
    rows = ['| Format | Program | Median pixel read (ms) | Range (ms) |',
            '|---|---|---:|---:|']
    for (ext, app), times in sorted(groups.items()):
        assert len(times) == 30
        rows.append(f'| {ext} | {app} | {median(times):.2f} | {min(times):.2f} to {max(times):.2f} |')
    return '\n'.join(rows)


def first_runs(folder):
    lines = ['| Input | Program | Operation | ms | PSS MiB |', '|---|---|---|---:|---:|']
    for path in sorted(folder.glob('office-*.json')):
        ext = path.stem.split('-')[1].replace('allpages', 'pdf').upper()
        for sample in read(path)['first']:
            key, = [k for k in sample if k.endswith(' ms')]
            pss = sample.get('PSS bytes')
            memory = f'{pss / 2**20:.2f}' if pss else '-'
            operation = 'first content' if key == 'open ms' else key[:-3]
            lines.append(f"| {sample['size']} {ext} | {sample['app']} | {operation} | "
                         f"{sample[key]:.2f} | {memory} |")
    return '\n'.join(lines)


def comparison(folder):
    data = read(folder / 'paired.json')
    workbook = read(folder / 'office-xlsx.json')
    assert data['sha256'] == workbook['hashes']['very-large']
    samples = data['samples']
    assert len(samples) == 20
    lines = ['| Historical method | Median ms | Range ms | Median process CPU ms | Median detector elapsed ms |',
             '|---|---:|---:|---:|---:|']
    for method in ('original', 'previous'):
        group = [s for s in samples if s['method'] == method]
        assert sorted(s['trial'] for s in group) == list(range(10))
        times = [s['ms'] for s in group]
        cpu = median(s['cpu_ms'] for s in group)
        analysis = median(s['analysis_ms'] for s in group)
        lines.append(f'| {method} | {median(times):.2f} | {min(times):.2f} to {max(times):.2f} '
                     f'| {cpu:.2f} | {analysis:.2f} |')
    differences = []
    for trial in range(10):
        pair = {s['method']: s['ms'] for s in samples if s['trial'] == trial}
        differences.append(pair['previous'] - pair['original'])
    lines.extend(['', f"Median paired difference (previous minus original) was {median(differences):+.2f} ms "
                  f"on {workbook['cpu'].split(':')[-1].strip()}."])
    return '\n'.join(lines)


if __name__ == '__main__':
    root = Path('results')
    report = root / 'report.md'
    text = report.read_text(encoding='utf8')
    before = text.split('\n', 1)[0]
    after = text.split('## Arabic rendering')[1]
    run = read(root / 'raw/packages.json')['evidence_url']
    batch = read(root / 'raw/office-allpages.json')['evidence_url']
    source = (f'The [manual run]({run}) supplied all 510 warm observations, '
              '[client records](frames/clients.json) and package counts.')
    if run != batch:
        source = (f'The [manual run]({run}) supplied 480 warm observations, '
                  '[client records](frames/clients.json) and package counts. '
                  f'The [independent batch job]({batch}) supplied the remaining 30 '
                  'observations with the same CLI code and release pins.')
    parts = [before.rstrip(), public_summary(root / 'raw'), '## Technical measurements', performance(read(root / 'performance.json')),
             source,
             'Each warm median uses ten launches. See [raw samples](raw/) for the order, '
             'input hashes, CPU, image and versions. The largest inputs have 6,000 paragraphs, '
             '99,000 rows, 500 slides, 60 diagram pages or 2,000 PDF pages.',
             'The GUI time records when each program showed the first content in the main document area. Frames were sampled on 50 ms deadlines. Treat differences within one tick cautiously. LibreOffice uses view mode while ONLYOFFICE '
             'and draw.io initialize editing controls. Zoom and window sizes vary. PSS is a '
             'process-tree snapshot one second later. CLI timings include PNG encoding and exit. '
             'Package counts exclude system dependencies. LibreOffice unpacking stops at the '
             'bundled DEBs, so do not rank installed sizes.',
             '### Pixel transfer excluded from GUI timing',
             'We timestamped each frozen client immediately before requesting its pixels. '
             'These durations cover only the image read that followed, across the 30 warm '
             'captures per program and format. Earlier samples can still affect the running '
             'application while the display server is held.',
             transfer_times(root / 'frames/clients.json'),
             '## First observations', 'One observation per program and operation before warmup. '
             'Setup, including LibreOffice welcome dismissal, may affect this observation. '
             'Shared caches persist and the PDF CLI runs before the viewers. '
             'These observations do not measure controlled cold startup.',
             first_runs(root / 'raw'), '## Jadawel on 99,000 rows',
             'The 374.4 ms and 498.5 ms medians came from different runners '
             '(AMD EPYC 9V45 and Intel Xeon Platinum 8573C). Both used Jadawel v0.1.8 '
             'and identical worksheet XML. The [paired diagnostic](raw/paired.json) '
             'replayed both historical polling methods in shuffled pairs on one VM. '
             'Process CPU and detector elapsed time overlap. These launches are excluded '
             'from the warm benchmark. The two historical runs cannot isolate a cause.',
             comparison(root / 'raw'),
             'A separate [pilot](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51028935445/job/157547686364) '
             'on an EPYC 9V45 recorded 330 and 340 ms of process CPU. Its detector timestamps '
             'included final analysis for both methods. The evidence points to substantial '
             'runner variation. It does not locate a regression in a particular import stage.',
             '## Arabic rendering' + after]
    report.write_text('\n\n'.join(parts), encoding='utf8')
