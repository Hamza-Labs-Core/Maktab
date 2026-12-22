from sanitize import sanitize
import sys

from docx import Document
from docx.shared import Inches
from openpyxl import Workbook
from openpyxl.styles import PatternFill
from PIL import Image, ImageDraw
from pptx import Presentation
from pptx.util import Inches as SlideInches

from timing import colors, hashes, measure, window, commands
from common import package, binary, out, sha, sp, versions

ext = sys.argv[1]
app = dict(docx='Nosos', xlsx='Jadawel', pptx='Shara2e7', drawio='Rosoom')[ext]
commands[app] = [binary(app)]
commands['LibreOffice'] = ['libreoffice', '--view', '--norestore', '--nofirststartwizard']
if ext != 'drawio':
    versions['LibreOffice'] = '26.8.3'
marker = Image.new('RGB', (360, 64))
for i, color in enumerate(colors):
    ImageDraw.Draw(marker).rectangle((120*i, 0, 120*i+119, 63), color)
marker.save('marker.png')


def fixture(size, count):
    path = out / f'{size}.{ext}'
    if ext == 'docx':
        doc = Document()
        doc.add_picture('marker.png', width=Inches(5))
        for n in range(count):
            doc.add_paragraph(f'Office audit, paragraph {n} with value {n * 17}.')
        doc.save(path)
    if ext == 'xlsx':
        book = Workbook()
        sheet = book.active
        sheet.row_dimensions[1].height = 45
        for i, color in enumerate(colors):
            sheet.cell(1, i+2).fill = PatternFill('solid', fgColor='FF'+color[1:])
        for n in range(count):
            sheet.append([n, n+1, n+2, n+3, n+4])
        book.save(path)
    if ext == 'pptx':
        deck = Presentation()
        for n in range(count):
            slide = deck.slides.add_slide(deck.slide_layouts[5])
            slide.shapes.title.text = f'Office audit slide {n+1}'
            slide.shapes.add_picture('marker.png', SlideInches(2), SlideInches(3), SlideInches(5))
        deck.save(path)
    if ext == 'drawio':
        nodes = []
        for i in range(count):
            x, y = 25 + 140 * (i % 4), 25 + 90 * ((i % 20) // 4)
            fill = colors[i] if i < 3 else '#dddddd'
            nodes.append(f'<mxCell id="{i+2}" vertex="1" parent="1" value="{i}" style="fillColor={fill}">'
                         f'<mxGeometry x="{x}" y="{y}" width="120" height="65" as="geometry"/></mxCell>')
        pages = []
        for i in range(0, count, 20):
            pages.append(f'<diagram name="Audit {i}"><mxGraphModel pageWidth="700" pageHeight="500">'
                         '<root><mxCell id="0"/><mxCell id="1" parent="0"/>' +
                         ''.join(nodes[i:i+20]) + '</root></mxGraphModel></diagram>')
        path.write_text('<mxfile>' + ''.join(pages) + '</mxfile>')
    if ext != 'drawio':
        sanitize(path)
    hashes[size] = sha(path)
    return path


workloads = {'docx': (20, 2000, 6000), 'xlsx': (100, 10000, 99000),
             'pptx': (1, 100, 500), 'drawio': (20, 400, 1200)}
files = {k: fixture(k, n) for k, n in zip(('small', 'large', 'very-large'), workloads[ext])}
peer = 'LibreOffice'
if ext == 'drawio':
    peer = 'drawio-desktop'
    _, deb = package(peer)
    sp.run(['sudo', 'apt-get', 'install', '-y', '--no-install-recommends', deb], check=True)
    commands[peer] = ['/opt/drawio/drawio', '--disable-gpu']
apps = [app, peer]
if ext != 'drawio':
    folder, _ = package('DesktopEditors')
    exe = next(p for p in folder.rglob('DesktopEditors') if p.is_file())
    commands['DesktopEditors'] = ['env', f'LD_LIBRARY_PATH={exe.parent}', exe]
    apps.append('DesktopEditors')
measure(window, apps, files)

if ext == 'xlsx':
    from diagnostic import paired
    paired(files['very-large'])
