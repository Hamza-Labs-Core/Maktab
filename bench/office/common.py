import datetime
import hashlib
import json
import os
from pathlib import Path
import subprocess as sp

out = Path('out').resolve()
pins = json.loads(Path('releases.json').read_text())
versions = {k: v['version'] for k, v in pins.items()}
link = f"https://github.com/{os.environ['GITHUB_REPOSITORY']}/actions/runs/{os.environ['GITHUB_RUN_ID']}"
today = datetime.date.today().isoformat()


def sha(path):
    with path.open('rb') as f:
        return hashlib.file_digest(f, 'sha256').hexdigest()


def save(name, data):
    (out / name).write_text(json.dumps(data, ensure_ascii=False, indent=2) + '\n')


def package(name):
    pin = pins[name]
    file = Path(pin['url'].split('/')[-1]).resolve()
    sp.run(['curl', '-fsSL', '--retry', '3', '-o', file, pin['url']], check=True)
    if sha(file) != pin['sha256']:
        raise ValueError(file)
    folder = Path(name).resolve()
    folder.mkdir()
    cmd = ['dpkg-deb', '-x', file, folder] if file.suffix == '.deb' else [
        'tar', '-xzf', file, '-C', folder]
    sp.run(cmd, check=True)
    return folder, file


def binary(name):
    folder, _ = package(name)
    files = [p for p in folder.rglob('*') if p.is_file() and os.access(p, os.X_OK)]
    print(files[:10], flush=True)
    return next((p for p in files if p.name.lower() == name.lower()), max(files, key=lambda p: p.stat().st_size))


def row(area, feature, name, value, note):
    return dict(area=area, feature=feature, app=name, version=versions[name],
                edition='Linux x86_64 desktop / free distribution', value=value,
                note=note, evidence_url=link, checked_on=today)


def metadata():
    return dict(runner='GitHub-hosted ubuntu-24.04 x64', image=os.getenv('ImageVersion'),
                cpu=Path('/proc/cpuinfo').read_text().split('model name')[1].splitlines()[0],
                versions=versions, evidence_url=link, checked_on=today)
