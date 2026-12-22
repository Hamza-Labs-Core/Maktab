"""Collect downloaded Actions artifacts. No applications are started."""
from collections import Counter
import hashlib
import json
from pathlib import Path
import statistics
import sys


def read(file):
    return json.loads(file.read_text(encoding='utf-8'))


def verify_samples(task, folder, data):
    editors = {
        'docx': ('Nosos', 'LibreOffice', 'DesktopEditors'),
        'xlsx': ('Jadawel', 'LibreOffice', 'DesktopEditors'),
        'pptx': ('Shara2e7', 'LibreOffice', 'DesktopEditors'),
        'drawio': ('Rosoom', 'drawio-desktop'),
        'pdf': ('Wathaeq', 'qpdfview'),
        'allpages': (),
    }
    expected = [(app, 'open ms') for app in editors[task]]
    if task in ('pdf', 'allpages'):
        operation = 'page 1 PNG ms' if task == 'pdf' else 'all pages PNG ms'
        expected.extend((app, operation) for app in ('Wathaeq', 'MuPDF', 'Poppler'))

    def operation(sample):
        key, = [k for k in sample if k.endswith(' ms')]
        if sample[key] <= 0 or (key == 'open ms' and sample['PSS bytes'] <= 0):
            raise ValueError((task, 'invalid measurement'))
        return sample['app'], key

    if Counter(map(operation, data['first'])) != Counter(expected):
        raise ValueError((task, 'missing first opening'))
    for size in data['hashes']:
        for trial in range(10):
            samples = [s for s in data['samples'] if s['size'] == size and s['trial'] == trial]
            if Counter(map(operation, samples)) != Counter(expected):
                raise ValueError((task, size, trial, 'incomplete round'))
    for sample in data['samples'] + data['first']:
        app, key = operation(sample)
        trial = sample.get('trial', 'first')
        name = f"{app}-{sample['size']}"
        if key == 'open ms':
            capture = read(folder / f'{name}-{trial}.json')
            if (capture['captured_ms'] != sample[key]
                    or not sample[key] < capture['capture_end_ms'] < capture['settled_ms']
                    or not capture['settled_ms'] < capture['settled_end_ms']
                    or capture['settled_ms'] < sample[key] + 999
                    or min(capture[k] for k in ('owner', 'launcher', 'xid')) <= 0):
                raise ValueError((task, name, trial, 'capture metadata mismatch'))
            frames = [f'{name}-{trial}.png', f'{name}-{trial}-settled.png']
        elif task == 'pdf':
            frames = [f'{name}-page-{trial}.png']
        else:
            frames = [f'{app}-batch-{trial}.png']
        for frame in frames:
            if not (folder / frame).stat().st_size:
                raise ValueError((task, frame, 'empty evidence'))


def collect(root):
    clients = {}
    rows = read(root / 'office-sizes/sizes.json')
    for row in rows:
        if row['app'] in ('MuPDF', 'Poppler'):
            row['edition'] = 'Linux x86_64 released CLI / free distribution'
    for task in ('docx', 'xlsx', 'pptx', 'drawio', 'pdf', 'allpages'):
        folder = root / ('office-' + task)
        data = read(folder / 'raw.json')
        ext = 'pdf' if task == 'allpages' else task
        for size, digest in data['hashes'].items():
            with (folder / f'{size}.{ext}').open('rb') as f:
                if hashlib.file_digest(f, 'sha256').hexdigest() != digest:
                    raise ValueError((task, size, 'input mismatch'))
        if set(data['hashes']) != ({'20-page'} if task == 'allpages' else {'small', 'large', 'very-large'}):
            raise ValueError((task, 'unexpected workload'))
        verify_samples(task, folder, data)
        for sample in data['samples'] + data['first']:
            if 'open ms' in sample:
                stem = f"{sample['app']}-{sample['size']}-{sample.get('trial', 'first')}"
                clients[f'{task}/{stem}'] = read(folder / (stem + '.json'))
        summaries = read(folder / 'timings.json')
        observed = {(s['size'], s['app'], key) for s in data['samples']
                    for key in s.keys() - {'app', 'size', 'trial'}}
        if len(summaries) != len(observed):
            raise ValueError((task, 'incomplete summaries'))
        for row in summaries:
            size, _, key = row['feature'].split(' ', 2)
            observed.remove((size, row['app'], key))
            if row['version'] != data['versions'][row['app']] or row['evidence_url'] != data['evidence_url']:
                raise ValueError((task, 'source mismatch'))
            if row['app'] in ('Poppler', 'MuPDF') or 'PNG' in key:
                row['edition'] = 'Linux x86_64 released CLI / free distribution'
            trials = [s for s in data['samples'] if s['app'] == row['app']
                      and s['size'] == size and key in s]
            if sorted(s['trial'] for s in trials) != list(range(10)):
                raise ValueError((task, size, key, 'missing or duplicate trial'))
            vals = [s[key] for s in trials]
            row['note'] = (f'median {statistics.median(vals):.3f}, range '
                           f'{min(vals):.3f}–{max(vals):.3f}, n=10')
            rows.append(row)
    source = read(root / 'office-sizes/packages.json')
    for app in ('Microsoft Office', 'Acrobat', 'WPS', 'Google'):
        rows.append(dict(area='performance', feature='Linux desktop benchmarks', app=app,
                         version='not measured', edition='not measured', value='not verified',
                         note='not measured. No equivalent installation in the Linux runner protocol.',
                         evidence_url=source['evidence_url'], checked_on=source['checked_on']))
    (root / 'clients.json').write_text(json.dumps(clients, indent=2, sort_keys=True) + '\n')
    target = root / 'performance.json'
    target.write_text(json.dumps(rows, ensure_ascii=False, indent=2) + '\n', encoding='utf-8')


if __name__ == '__main__':
    collect(Path(sys.argv[1]))
