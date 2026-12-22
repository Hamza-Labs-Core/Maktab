import os
import time
from PIL import ImageGrab
from common import binary, metadata, out, package, save, sp, versions
import fixtures

versions['LibreOffice'] = sp.check_output(['libreoffice', '--version'], text=True).strip()
save('environment.json', metadata())
files = dict(docx='Nosos', odt='Nosos', pptx='Shara2e7', xlsx='Jadawel', pdf='Wathaeq', drawio='Rosoom')
bins = {}


def picture(name, cmd, delay=4):
    proc = sp.Popen(cmd)
    time.sleep(delay)
    if proc.poll() not in (0, None):
        raise RuntimeError(f'{name} exited {proc.returncode}')
    if name == 'LibreOffice-pdf':
        sp.run(['xdotool', 'key', 'Escape'])
        time.sleep(1)
    sp.run(['xdotool', 'getactivewindow', 'getwindowname'])
    ImageGrab.grab().save(out / (name + '.png'))
    if name in ('Nosos-docx', 'Wathaeq-pdf', 'DesktopEditors-docx', 'DesktopEditors-pdf'):
        sp.run(['xdotool', 'mousemove', '800', '680', 'click', '--repeat', '5', '5'])
        time.sleep(1)
        ImageGrab.grab().save(out / (name + '-lower.png'))
        if name.startswith('DesktopEditors') or name == 'Nosos-docx':
            sp.run(['xdotool', 'click', '--repeat', '12', '5'])
            time.sleep(1)
            ImageGrab.grab().save(out / (name + '-end.png'))
    sp.run(['xdotool', 'key', 'alt+F4'])
    time.sleep(1)
    print(name, proc.poll(), flush=True)


for ext, app in files.items():
    src = out / ('audit.' + ext)
    if app not in bins:
        bins[app] = binary(app)
    picture(app + '-' + ext, [bins[app], src])
    if ext == 'drawio':
        continue
    folder = out / ('LibreOffice-' + ext)
    folder.mkdir()
    if ext == 'pdf':
        sp.run([bins[app], 'export-text', '-o', out / 'Wathaeq-copy.txt', src], check=True)
        picture('LibreOffice-pdf', ['libreoffice', '--draw', src], 6)
        continue
    sp.run(['libreoffice', '--headless', '--convert-to', 'pdf', '--outdir', folder, src], check=True)
    pdf = folder / 'audit.pdf'
    sp.run(['pdftoppm', '-r', '120', '-png', pdf, folder / 'page'], check=True)
    sp.run(['pdftotext', pdf, folder / 'copy.txt'], check=True)

draw, deb = package('drawio-desktop')
sp.run(['sudo', 'apt-get', 'install', '-y', '--no-install-recommends', deb], check=True)
exe = '/opt/drawio/drawio'
print(exe)
picture('drawio-desktop-drawio', [exe, '--disable-gpu', out / 'audit.drawio'], 8)
oo, _ = package('DesktopEditors')
exe = next(p for p in oo.rglob('DesktopEditors') if p.is_file())
print(exe, flush=True)
for plugin in oo.rglob('libqxcb.so'):
    sp.run(['ldd', plugin])
os.environ['LD_LIBRARY_PATH'] = str(exe.parent)
os.chdir(exe.parent)
for ext in files:
    if ext != 'drawio':
        picture('DesktopEditors-' + ext, [exe, out / ('audit.' + ext)], 10)
