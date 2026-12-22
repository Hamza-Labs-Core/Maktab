"""Offline PR checks for scripts, assets and the published snapshot."""
import ast
import hashlib
import json
import re
import statistics
from pathlib import Path

from zipfile import ZipFile
from xml.etree import ElementTree as ET

from copy_order import compare
from report import transfer_times, public_summary, comparison, first_runs, performance


def read(path):
    return json.loads(path.read_text(encoding='utf8'))


for script in Path('.').glob('*.py'):
    ast.parse(script.read_text(encoding='utf8'))
for name, pin in read(Path('releases.json')).items():
    assert re.fullmatch('[a-f0-9]{64}', pin['sha256'])
    assert pin['url'].startswith('https://github.com/')
    assert f"/{name}/releases/download/{pin['version']}/" in pin['url']

keys = set('area feature app version edition value note evidence_url checked_on'.split())
for name in ('performance', 'arabic-rendering'):
    rows = read(Path(f'results/{name}.json'))
    assert rows
    for row in rows:
        assert set(row) == keys, row
        assert row['value'] in ('yes', 'no', 'partly', 'not verified')
        assert all(row.values())
        assert row['evidence_url'].startswith('https://github.com/Hamza-Labs-Core/Maktab/')
        if name == 'arabic-rendering' and row['value'] != 'not verified':
            assert (Path('results') / row['note'].split(' — ')[0]).is_file(), row

for folder in (Path('results/office-arabic'), Path('results/arabic-26.8.3')):
    for name, digest in read(folder / 'fixtures.json').items():
        assert hashlib.sha256((folder / name).read_bytes()).hexdigest() == digest
    expected = read(folder / 'expected.json')['lines']
    for name, results in read(folder / 'copy-order.json').items():
        assert compare(expected, (folder / name).read_text(encoding='utf8')) == results
for name, digest in read(Path('results/stress/fixtures.json')).items():
    assert hashlib.sha256((Path('results/stress') / name).read_bytes()).hexdigest() == digest
assert compare(['ألف (ABC) باء'], '\u202bألف (ABC) باء\u202c')[0]['in_order']
assert not compare(['ألف (ABC) باء'], 'باء (ABC) ألف')[0]['in_order']


# A published median must resolve to the same job, application and ten rounds.
clients = read(Path('results/frames/clients.json'))
groups = {}
for raw in Path('results/raw').glob('office-*.json'):
    data = read(raw)
    ext = raw.stem.split('-')[1]
    if ext == 'allpages':
        ext = 'pdf'
    for sample in data['samples'] + data['first']:
        if 'open ms' not in sample:
            continue
        stem = f"{ext}/{sample['app']}-{sample['size']}-{sample.get('trial', 'first')}"
        client = clients.pop(stem)
        assert client['captured_ms'] == sample['open ms']
        assert client['captured_ms'] < client['capture_end_ms'] < client['settled_ms']
        assert client['settled_ms'] < client['settled_end_ms']
        assert client['settled_ms'] >= sample['open ms'] + 999
        assert min(client[k] for k in ('owner', 'launcher', 'xid')) > 0
    for sample in data['samples']:
        for key in sample.keys() - {'app', 'size', 'trial'}:
            feature = f"{sample['size']} {ext.upper()} {key}"
            group = (data['evidence_url'], sample['app'], feature)
            groups.setdefault(group, []).append((sample['trial'], sample[key]))
for row in read(Path('results/performance.json')):
    if not row['note'].startswith('median '):
        continue
    trials = groups.pop((row['evidence_url'], row['app'], row['feature']))
    assert sorted(t for t, _ in trials) == list(range(10))
    values = [v for _, v in trials]
    assert row['note'] == (f'median {statistics.median(values):.3f}, range '
                           f'{min(values):.3f}–{max(values):.3f}, n={len(values)}')
assert not groups and not clients

report = Path('results/report.md').read_text(encoding='utf8')
summary = report.split('\n\n', 1)[1].split('\n\n## Technical measurements')[0]
assert public_summary(Path('results/raw')) == summary
assert 'opened' not in report.lower()
gui, cli = summary.split('### PDF to PNG')
assert not re.search(r'\d+\.\d+ (ms|MiB)', summary)
assert all(int(n.replace(',', '')) % 50 == 0 for n in re.findall(r'([\d,]+) ms', gui))
assert not re.search(r'\| 50 ms,', gui)

table = report.split('## Technical measurements\n', 1)[1].strip().split('\n\n', 1)[0]

assert table == performance(read(Path('results/performance.json')))
assert transfer_times(Path('results/frames/clients.json')) in report
assert comparison(Path('results/raw')) in report
assert first_runs(Path('results/raw')) == report.split('## First observations')[1].split('\n\n')[2]

for file in Path('results').rglob('*'):
    if file.suffix in ('.pptx', '.docx', '.xlsx'):
        with ZipFile(file) as archive:
            assert not len(ET.fromstring(archive.read('docProps/core.xml')))

frames = read(Path('results/frames/sha256.json'))
assert len(frames) == 51
for name, digest in frames.items():
    assert hashlib.sha256((Path('results') / name).read_bytes()).hexdigest() == digest
