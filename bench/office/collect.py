"""Collect downloaded Actions artifacts. No applications are started."""
import hashlib
import json
from pathlib import Path
import statistics
import sys


def read(file):
    return json.loads(file.read_text(encoding='utf-8'))


def collect(root):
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
        for sample in data['samples']:
            if 'open ms' in sample:
                stem = "{app}-{size}-{trial}".format(**sample)
                for suffix in ('.png', '-settled.png'):
                    if not (folder / (stem + suffix)).is_file():
                        raise ValueError((task, stem, 'missing frame'))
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
    target = root / 'performance.json'
    target.write_text(json.dumps(rows, ensure_ascii=False, indent=2) + '\n', encoding='utf-8')


if __name__ == '__main__':
    collect(Path(sys.argv[1]))
