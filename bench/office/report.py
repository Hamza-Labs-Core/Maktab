"""Update only the performance sections after reviewing the frames."""
from pathlib import Path
from statistics import median

from collect import read


def performance(rows):
    return '\n'.join([
        '| Measure | Program | Version | Median and full range or exact bytes | Evidence |',
        '|---|---|---|---|---|',
        *['| {feature} | {app} | {version} | {note} | [run]({evidence_url}) |'.format(**row)
          .replace(' open ms |', ' first content ms |')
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
    before = text.split('\n', 1)[0] + (
        '\n\nGitHub-hosted Ubuntu 24.04 x64. A measurement indicates an observation, '
        'not a win. Compare only programs in the same job and operation. '
        'See the [protocol](../README.md) and [sample stop frames](frames/).')
    after = text.split('## Arabic rendering')[1]
    parts = [before.rstrip(), '## Performance', performance(read(root / 'performance.json')),
             f"The [manual run]({read(root / 'raw/packages.json')['evidence_url']}) supplied "
             'all 510 warm observations, [client records](frames/clients.json) and package counts.',
             'Each warm median uses ten launches. See [raw samples](raw/) for the order, '
             'input hashes, CPU, image and versions. The largest inputs have 6,000 paragraphs, '
             '99,000 rows, 500 slides, 60 diagram pages or 2,000 PDF pages.',
             'The GUI time records when each program showed the first content in the main document area. Frames were sampled on 50 ms deadlines. Treat differences within one tick cautiously. LibreOffice uses view mode while ONLYOFFICE '
             'and draw.io initialize editing controls. Zoom and window sizes vary. PSS is a '
             'process-tree snapshot one second later. CLI timings include PNG encoding and exit. '
             'Package counts exclude system dependencies. LibreOffice unpacking stops at the '
             'bundled DEBs, so do not rank installed sizes.',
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
             'The paired test did not reproduce the 124 ms increase. Both methods recorded '
             '540 ms median Jadawel process CPU. A separate [pilot](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51028935445/job/157547686364) '
             'on an EPYC 9V45 recorded 330 and 340 ms of process CPU. Its detector timestamps '
             'included final analysis for both methods. The evidence points to substantial '
             'runner variation. It does not locate a regression in a particular import stage.',
             '## Arabic rendering' + after]
    report.write_text('\n\n'.join(parts), encoding='utf8')
