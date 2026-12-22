from common import libreoffice, metadata, out, package, pins, row, save, sha, sp, versions

rows = []
raw = {}


def record(name, folder, files):
    raw[name] = {f.name: [sha(f), f.stat().st_size] for f in files}
    for label, n in [('download', sum(f.stat().st_size for f in files)),
                     ('unpacked', sum(f.stat().st_size for f in folder.rglob('*')
                                      if not f.is_symlink() and f.is_file()))]:
        rows.append(row('performance', label + ' bytes', name, 'yes',
                        f'{n} bytes, distribution payload only, excludes system dependencies'))
    save('sizes.json', rows)
    save('packages.json', dict(metadata(), packages=raw))


for name in pins:
    folder, file = package(name)
    record(name, folder, [file])

for name, packages in {

    'Poppler': 'poppler-utils', 'MuPDF': 'mupdf-tools'
}.items():
    root = out.parent / name
    root.mkdir()
    sp.run(['apt-get', 'download', *packages.split()], cwd=root, check=True)
    files = list(root.glob('*.deb'))
    versions[name] = sp.check_output(['dpkg-deb', '-f', files[0], 'Version'], text=True).strip()
    for file in files:
        sp.run(['dpkg-deb', '-x', file, root / 'tree'], check=True)
    record(name, root / 'tree', files)

libreoffice()
versions['LibreOffice'] = '26.8.3'
root = out.parent / 'LibreOffice'
record('LibreOffice', root, [next(out.parent.glob('LibreOffice_*.tar.gz'))])
