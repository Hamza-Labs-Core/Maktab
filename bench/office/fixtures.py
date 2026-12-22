from sanitize import sanitize
from docx import Document
from docx.enum.section import WD_SECTION
from docx.enum.text import WD_BREAK
from docx.oxml import OxmlElement
from docx.oxml.ns import qn
from docx.shared import Pt, Inches
from odf.opendocument import OpenDocumentText
from odf.style import Style, ParagraphProperties, TextProperties
from odf.text import P
from openpyxl import Workbook
from openpyxl.styles import Font, Alignment
from pptx import Presentation
from pptx.util import Inches as SlideInches, Pt as SlidePt
from pptx.oxml.xmlchemy import OxmlElement as Drawing

from common import out, save, sha, sp

font = 'Noto Naskh Arabic'
lines = [
    'بيت جميل لا لأ لإ لآ',
    'مُحَمَّدٌ يَقْرَأُ كِتَابًا',
    'ملف Office 42 (ABC) جاهز؟',
    'التاريخ ١٥ رمضان ١٤٤٧ هـ',
    'عربي عريض',
    'عربي مائل',
]
save('expected.json', dict(lines=lines, cases={
    'joining': 'بيت joins across both boundaries. Each lam-alef pair connects and retains its hamza or madda.',
    'marks': 'Shadda and vowels attach to the intended consonants without hiding the dots.',
    'bidi': 'From right: ملف then Office 42 (ABC) internally LTR then جاهز with ؟ at far left.',
    'digits': 'From right: التاريخ then ١٥ then رمضان then ١٤٤٧ then هـ. Digits stay in logical order.',
    'bold': 'Fifth line has heavier strokes and remains connected.',
    'italic': 'Sixth line slants and remains connected.',
    'justify': 'Nonfinal line reaches both margins with intact joins. Record elongation separately.',
    'wrap': 'Narrow cell wraps the long word without clipping, loss, or reversal.',
    'table': 'First logical column أول at right, ثان at left.',
    'list': 'Bullet to right of عنصر.',
    'columns': 'Column بداية on right then نهاية on left.'
}))


def add(parent, tag, **attrs):
    node = OxmlElement('w:' + tag)
    for k, v in attrs.items():
        node.set(qn('w:' + k), v)
    parent.append(node)
    return node


def paragraph(p, text, i=0):
    prop = p._p.get_or_add_pPr()
    add(prop, 'bidi')
    add(prop, 'jc', val='both' if i == 6 else 'right')
    run = p.add_run(text)
    run.font.name = font
    run.font.size = Pt(17)
    r = run._r.get_or_add_rPr()
    r.rFonts.set(qn('w:cs'), font)
    add(r, 'szCs', val='34')
    if i in (4, 5):
        add(r, 'bCs' if i == 4 else 'iCs')
        add(r, 'b' if i == 4 else 'i')


doc = Document()
for i, line in enumerate(lines):
    paragraph(doc.add_paragraph(), line, i)
paragraph(doc.add_paragraph(), 'الكتابة العربية جميلة وفيها حروف متصلة وكلمات طويلة وقصيرة تظهر في السطر التالي', 6)
paragraph(doc.add_paragraph(style='List Bullet'), 'عنصر')
table = doc.add_table(rows=2, cols=2)
table.style = 'Table Grid'
add(table._tbl.tblPr, 'bidiVisual')
table.autofit = False
for i, value in enumerate(['أول', 'ثان', 'أفستستكتبوننيها', '']):
    cell = table.cell(i // 2, i % 2)
    cell.width = Inches(1 if i % 2 == 0 else 5)
    table.columns[i % 2].width = cell.width
    paragraph(cell.paragraphs[0], value)
section = doc.add_section(WD_SECTION.CONTINUOUS)
section._sectPr.find(qn('w:cols')).set(qn('w:num'), '2')
add(section._sectPr, 'bidi')
p = doc.add_paragraph()
paragraph(p, 'بداية')
p.add_run().add_break(WD_BREAK.COLUMN)
paragraph(doc.add_paragraph(), 'نهاية')
doc.save(out / 'audit.docx')

book = Workbook()
sheet = book.active
sheet.sheet_view.rightToLeft = True
sheet.column_dimensions['A'].width = 48
slides = Presentation()
slide = slides.slides.add_slide(slides.slide_layouts[6])
odt = OpenDocumentText()
cells = []
for i, line in enumerate(lines):
    c = sheet.cell(i + 1, 1, line)
    c.font = Font(name=font, size=17, bold=i == 4, italic=i == 5)
    c.alignment = Alignment(horizontal='right', readingOrder=2)
    sheet.row_dimensions[i + 1].height = 43

    box = slide.shapes.add_textbox(SlideInches(1), SlideInches(.3 + i), SlideInches(8), SlideInches(.9))
    p = box.text_frame.paragraphs[0]
    p._p.get_or_add_pPr().set('rtl', '1')
    p._p.get_or_add_pPr().set('algn', 'r')
    r = p.add_run()
    r.text = line
    r.font.name = font
    r.font.size = SlidePt(27)
    r.font.bold, r.font.italic = i == 4, i == 5
    cs = Drawing('a:cs')
    cs.set('typeface', font)
    r._r.get_or_add_rPr().append(cs)

    style = Style(name=f'line{i}', family='paragraph')
    style.addElement(ParagraphProperties(writingmode='rl-tb', textalign='start'))
    style.addElement(TextProperties(fontfamily=font, fontfamilycomplex=font, fontsize='17pt',
                                    fontsizecomplex='17pt', fontweightcomplex='bold' if i == 4 else 'normal',
                                    fontstylecomplex='italic' if i == 5 else 'normal'))
    odt.styles.addElement(style)
    odt.text.addElement(P(stylename=style, text=line))
    flags = [0, 0, 0, 0, 1, 2][i]
    cells.append(f'<mxCell id="{i+2}" value="{line}" vertex="1" parent="1" '
                 f'style="text;align=right;textDirection=rtl;fontFamily={font};fontSize=29;fontStyle={flags}">'
                 f'<mxGeometry x="30" y="{25+i*75}" width="620" height="70" as="geometry"/></mxCell>')
book.save(out / 'audit.xlsx')
slides.save(out / 'audit.pptx')
odt.save(str(out / 'audit.odt'))
(out / 'audit.drawio').write_text('<mxfile><diagram name="Audit"><mxGraphModel pageWidth="700" pageHeight="500">'
                                  '<root><mxCell id="0"/><mxCell id="1" parent="0"/>' +
                                  ''.join(cells) + '</root></mxGraphModel></diagram></mxfile>')
for suffix in ('docx', 'xlsx', 'pptx', 'odt'):
    sanitize(out / f'audit.{suffix}')
sp.run(['libreoffice', '--headless', '--convert-to', 'pdf', '--outdir', out, out / 'audit.docx'], check=True)
assert (out / 'audit.pdf').exists()
save('fixtures.json', {f.name: sha(f) for f in out.glob('audit.*')})
