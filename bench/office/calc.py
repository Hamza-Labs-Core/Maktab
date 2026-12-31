"""Reference values for formulas and for where things stand on a slide.

    python3 calc.py write out/                 the two input files, without any answer in them
    python3 calc.py formulas saved.xlsx        what a program calculated, against oracles/formulas.json
    python3 calc.py layout saved.pptx          where it left the shapes, against oracles/layout.json

Open an input in a program, let it calculate and save, and check what it saved. The references are
worked out from the definitions in test_calc.py, not taken from another office program. The output
names cells, shapes of the reference and what is wrong with them, never what stands in the file.
"""
import argparse
import json
import math
import re
import sys
from pathlib import Path
from xml.etree import ElementTree as ET
from xml.sax.saxutils import escape, quoteattr
from zipfile import ZIP_DEFLATED, ZipFile, ZipInfo
import io

from roundtrip import Package, Unreadable, resolve

ORACLES = Path(__file__).parent / 'oracles'
S = 'http://schemas.openxmlformats.org/spreadsheetml/2006/main'
P = 'http://schemas.openxmlformats.org/presentationml/2006/main'
A = 'http://schemas.openxmlformats.org/drawingml/2006/main'
R = 'http://schemas.openxmlformats.org/officeDocument/2006/relationships'
LINKS = 'http://schemas.openxmlformats.org/package/2006/relationships'
CONTENT = 'application/vnd.openxmlformats-officedocument.'
SHEET, STRINGS, DECK = 'xl/worksheets/sheet1.xml', 'xl/sharedStrings.xml', 'ppt/presentation.xml'


def read(name: str) -> dict:
    return json.loads((ORACLES / name).read_text(encoding='utf8'))


# ---- Packages ----
def pack(parts: dict[str, str]) -> bytes:
    out = io.BytesIO()
    with ZipFile(out, 'w', ZIP_DEFLATED) as archive:
        for name, text in parts.items():
            # The same input has the same bytes on every run.
            entry = ZipInfo(name, (2000, 1, 1, 0, 0, 0))
            entry.compress_type = ZIP_DEFLATED
            archive.writestr(entry, '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>\n' + text)
    return out.getvalue()


def types(**parts: str) -> str:
    return ('<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">'
            '<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>'
            '<Default Extension="xml" ContentType="application/xml"/>'
            + ''.join(f'<Override PartName="/{name}" ContentType="{CONTENT}{kind}+xml"/>' for name, kind in parts.items())
            + '</Types>')


def rels(*links: tuple[str, str]) -> str:
    return f'<Relationships xmlns="{LINKS}">' + ''.join(
        f'<Relationship Id="rId{i}" Type="{R}/{kind}" Target="{target}"/>' for i, (kind, target) in enumerate(links, 1)
    ) + '</Relationships>'


# ---- Formulas ----
def cell(ref: str, value, formula: str | None = None) -> str:
    text = f'<f>{escape(formula)}</f>' if formula else ''
    if value is None:
        return f'<c r="{ref}">{text}</c>'
    if isinstance(value, bool):
        return f'<c r="{ref}" t="b">{text}<v>{int(value)}</v></c>'
    if isinstance(value, dict):
        return f'<c r="{ref}" t="e">{text}<v>{escape(value["error"])}</v></c>'
    if isinstance(value, str):
        if formula:
            return f'<c r="{ref}" t="str">{text}<v>{escape(value)}</v></c>'
        return f'<c r="{ref}" t="inlineStr"><is><t xml:space="preserve">{escape(value)}</t></is></c>'
    return f'<c r="{ref}">{text}<v>{value!r}</v></c>'


def workbook(oracle: dict, solved: bool = False) -> bytes:
    """The input for a program. `solved` puts the references in, as if it had calculated them."""
    cells = {ref: cell(ref, value) for ref, value in oracle['cells'].items()}
    for f in oracle['formulas']:
        cells[f['cell']] = cell(f['cell'], f['value'] if solved else None, f['formula'])
    rows: dict[int, list[str]] = {}
    for ref in cells:
        rows.setdefault(int(re.sub(r'\D', '', ref)), []).append(ref)
    data = ''.join(f'<row r="{n}">' + ''.join(cells[ref] for ref in sorted(rows[n], key=lambda r: (len(r), r))) + '</row>'
                   for n in sorted(rows))
    return pack({
        '[Content_Types].xml': types(**{'xl/workbook.xml': 'spreadsheetml.sheet.main', SHEET: 'spreadsheetml.worksheet'}),
        '_rels/.rels': rels(('officeDocument', 'xl/workbook.xml')),
        'xl/workbook.xml': f'<workbook xmlns="{S}" xmlns:r="{R}"><sheets><sheet name="Reference" sheetId="1" r:id="rId1"/></sheets>'
                           '<calcPr fullCalcOnLoad="1"/></workbook>',
        'xl/_rels/workbook.xml.rels': rels(('worksheet', 'worksheets/sheet1.xml')),
        SHEET: f'<worksheet xmlns="{S}"><sheetData>{data}</sheetData></worksheet>',
    })


def whole(text: str) -> int:
    # The error of int() would repeat what stands there.
    if not re.fullmatch(r'[+-]?\d{1,18}', text, re.ASCII):
        raise Unreadable('something is no whole number')
    return int(text)


def text_of(node: ET.Element | None) -> str:
    # Not the reading aids for Japanese, which stand in <rPh>.
    if node is None:
        return ''
    parts = [node.find(f'{{{S}}}t'), *(run.find(f'{{{S}}}t') for run in node.findall(f'{{{S}}}r'))]
    return ''.join(t.text or '' for t in parts if t is not None)


def read_cells(data: bytes) -> dict[str, tuple]:
    """The formula and the stored value of every cell of the first sheet."""
    package = Package(data)
    if SHEET not in package.trees:
        raise Unreadable('the workbook has no first sheet')
    strings = [text_of(si) for si in package.trees[STRINGS]] if STRINGS in package.trees else []
    out = {}
    for node in package.trees[SHEET].iter(f'{{{S}}}c'):
        formula, stored, kind = node.findtext(f'{{{S}}}f'), node.findtext(f'{{{S}}}v'), node.get('t', 'n')
        if kind == 'inlineStr':
            value = text_of(node.find(f'{{{S}}}is'))
        elif stored is None or stored == '' and kind != 'str':
            value = None
        elif kind == 's':
            if whole(stored) not in range(len(strings)):
                raise Unreadable('a cell refers to a text that is not there')
            value = strings[whole(stored)]
        elif kind == 'b':
            value = stored in ('1', 'true')
        elif kind == 'e':
            value = {'error': stored}
        else:
            try:
                value = stored if kind == 'str' else float(stored)
            except ValueError:
                raise Unreadable('a cell with a number has none') from None
        out[node.get('r')] = (formula.removeprefix('=') if formula else None, value)
    return out


def agree(value, expected, tolerance: float) -> bool:
    if type(expected) in (int, float) and type(value) in (int, float):
        return abs(value - expected) <= tolerance * max(1, abs(expected))
    return type(value) is type(expected) and value == expected


def tight(formula: str) -> str:
    """A formula without the spaces that mean nothing. Those in a text or in the name of a sheet stay,
    and one stays between two references, where it is the operator for what they share."""
    return re.sub(r'("(?:[^"]|"")*"|\'(?:[^\']|\'\')*\')|(?<=[\w)$"\'\]])(\s+)(?=[\w$"\'\[])|\s+',
                  lambda m: m[1] or (' ' if m[2] else ''), formula.strip())


def wrong(value, expected) -> str:
    """What is wrong with a value, without the value."""
    if value is None:
        return 'has no value'
    if isinstance(value, dict) and not isinstance(expected, dict):
        return 'is an error'
    number = (int, float)
    if type(value) is not type(expected) and not (type(value) in number and type(expected) in number):
        return 'has a value of another type'
    return 'has another value'


def check_formulas(data: bytes, oracle: dict) -> list[str]:
    cells, problems = read_cells(data), []
    for f in oracle['formulas']:
        formula, value = cells.get(f['cell'], (None, None))
        if formula is None:
            problems.append(f"{f['cell']} has no formula")
        elif tight(formula) != tight(f['formula']):
            problems.append(f"{f['cell']} has another formula")
        elif not agree(value, f['value'], oracle['tolerance']):
            problems.append(f"{f['cell']} {wrong(value, f['value'])}")
    return problems


# ---- Layout ----
def frame(tag: str, at, size, turn=0, child: str = '') -> str:
    return (f'<{tag} rot="{turn}"><a:off x="{at[0]}" y="{at[1]}"/><a:ext cx="{size[0]}" cy="{size[1]}"/>{child}</{tag}>')


def shape(i: int, item: dict, rtl: bool) -> str:
    group, at, size = item.get('in'), item['at'], item['size']
    if group:
        scale = [group['child_size'][k]/group['size'][k] for k in (0, 1)]
        at = [round((item['at'][k]-group['at'][k])*scale[k]+group['child_at'][k]) for k in (0, 1)]
        size = [round(item['size'][k]*scale[k]) for k in (0, 1)]
    body = (f'<p:sp><p:nvSpPr><p:cNvPr id="{i}" name={quoteattr(item["name"])}/><p:cNvSpPr/><p:nvPr/></p:nvSpPr>'
            f'<p:spPr>{frame("a:xfrm", at, size, item["turn"])}<a:prstGeom prst="rect"><a:avLst/></a:prstGeom></p:spPr>'
            f'<p:txBody><a:bodyPr/><a:p><a:pPr rtl="{int(rtl)}"/><a:r><a:t>{escape(item["name"])}</a:t></a:r></a:p></p:txBody></p:sp>')
    if not group:
        return body
    child = (f'<a:chOff x="{group["child_at"][0]}" y="{group["child_at"][1]}"/>'
             f'<a:chExt cx="{group["child_size"][0]}" cy="{group["child_size"][1]}"/>')
    return (f'<p:grpSp><p:nvGrpSpPr><p:cNvPr id="{i+100}" name="Group {i}"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr>'
            f'<p:grpSpPr>{frame("a:xfrm", group["at"], group["size"], 0, child)}</p:grpSpPr>{body}</p:grpSp>')


def presentation(oracle: dict) -> bytes:
    slides = {f'ppt/slides/slide{n}.xml': s for n, s in enumerate(oracle['slides'], 1)}
    parts = {
        '[Content_Types].xml': types(**{DECK: 'presentationml.presentation.main'},
                                     **{name: 'presentationml.slide' for name in slides}),
        '_rels/.rels': rels(('officeDocument', DECK)),
        DECK: f'<p:presentation xmlns:p="{P}" xmlns:r="{R}"><p:sldIdLst>'
              + ''.join(f'<p:sldId id="{255+n}" r:id="rId{n}"/>' for n in range(1, len(slides)+1))
              + f'</p:sldIdLst><p:sldSz cx="{oracle["size"][0]}" cy="{oracle["size"][1]}"/><p:notesSz cx="6858000" cy="9144000"/></p:presentation>',
        'ppt/_rels/presentation.xml.rels': rels(*(('slide', name.removeprefix('ppt/')) for name in slides)),
    }
    for name, slide in slides.items():
        parts[name] = (f'<p:sld xmlns:p="{P}" xmlns:a="{A}"><p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/>'
                       '</p:nvGrpSpPr><p:grpSpPr/>'
                       + ''.join(shape(i, item, slide['rtl']) for i, item in enumerate(slide['shapes'], 2))
                       + '</p:spTree></p:cSld></p:sld>')
    return pack(parts)


def pair(node: ET.Element, name: str, x: str, y: str) -> tuple[int, int]:
    found = node.find(f'{{{A}}}{name}')
    if found is None:
        raise Unreadable('a shape has no place')
    return whole(found.get(x, '0')), whole(found.get(y, '0'))


TURN = 360 * 60000


def turned(matrix, vector):
    (a, b), (c, d) = matrix
    return a*vector[0] + b*vector[1], c*vector[0] + d*vector[1]


def times(one, two):
    columns = [turned(one, column) for column in zip(*two)]
    return tuple(zip(*columns))


def spin(xfrm: ET.Element):
    """A shape is mirrored in its frame, and the frame is turned clockwise around its middle."""
    angle = math.radians(whole(xfrm.get('rot', '0')) % TURN / 60000)
    x, y = (-1 if xfrm.get(name) in ('1', 'true') else 1 for name in ('flipH', 'flipV'))
    cos, sin = math.cos(angle), math.sin(angle)
    return (cos*x, -sin*y), (sin*x, cos*y)


def places(tree: ET.Element) -> dict[str, tuple]:
    """Where each named shape shows on the slide, whatever groups it is in: at and size before it is
    turned, the turn, and whether it is mirrored. To mirror it top to bottom is to mirror it left to
    right and to turn it by half, and counts as that."""
    out = {}

    def walk(parent, move, offset):
        # A point p of the parent shows at move*p + offset.
        for node in parent:
            if node.tag == f'{{{P}}}grpSp':
                xfrm = node.find(f'{{{P}}}grpSpPr/{{{A}}}xfrm')
                if xfrm is None:
                    walk(node, move, offset)
                    continue
                at, size = pair(xfrm, 'off', 'x', 'y'), pair(xfrm, 'ext', 'cx', 'cy')
                child_at, child_size = pair(xfrm, 'chOff', 'x', 'y'), pair(xfrm, 'chExt', 'cx', 'cy')
                scale = [size[k]/child_size[k] if child_size[k] else 1 for k in (0, 1)]
                inner = times(move, times(spin(xfrm), ((scale[0], 0), (0, scale[1]))))
                # The middle of the group stays where it is, and the children stand around it.
                middle = turned(move, [at[k]+size[k]/2 for k in (0, 1)])
                own = turned(inner, [child_at[k]+size[k]/scale[k]/2 if scale[k] else child_at[k] for k in (0, 1)])
                walk(node, inner, [offset[k]+middle[k]-own[k] for k in (0, 1)])
            elif node.tag == f'{{{P}}}sp':
                xfrm, props = node.find(f'{{{P}}}spPr/{{{A}}}xfrm'), node.find(f'{{{P}}}nvSpPr/{{{P}}}cNvPr')
                if xfrm is None or props is None:
                    continue
                at, size = pair(xfrm, 'off', 'x', 'y'), pair(xfrm, 'ext', 'cx', 'cy')
                (a, b), (c, d) = matrix = times(move, spin(xfrm))
                middle = turned(move, [at[k]+size[k]/2 for k in (0, 1)])
                extent = size[0]*math.hypot(a, c), size[1]*math.hypot(b, d)
                mirrored = a*d - b*c < 0
                turn = round(math.degrees(math.atan2(-c, -a) if mirrored else math.atan2(c, a))*60000) % TURN
                out[props.get('name', '')] = ([offset[k]+middle[k]-extent[k]/2 for k in (0, 1)], list(extent), turn, mirrored)

    for start in tree.iter(f'{{{P}}}spTree'):
        walk(start, ((1, 0), (0, 1)), (0, 0))
    return out


def check_layout(data: bytes, oracle: dict) -> list[str]:
    package, problems, near = Package(data), [], oracle['tolerance']
    size = package.trees[DECK].find(f'{{{P}}}sldSz') if DECK in package.trees else None
    if size is None or [whole(size.get('cx', '0')), whole(size.get('cy', '0'))] != oracle['size']:
        problems.append('the slide has another size')
    # In the order of the presentation, whatever a program calls its parts.
    links = 'ppt/_rels/presentation.xml.rels'
    order = {link.get('Id'): resolve(links, link) for link in package.trees.get(links, ())}
    ids = [node.get(f'{{{R}}}id') for node in package.trees[DECK].iter(f'{{{P}}}sldId')] if DECK in package.trees else []
    slides = [package.trees.get(order.get(i, '')) for i in ids]
    for n, expected in enumerate(oracle['slides'], 1):
        tree = slides[n-1] if n <= len(slides) else None
        if tree is None:
            problems.append(f'slide {n} is gone')
            continue
        found = places(tree)
        for item in expected['shapes']:
            place = found.get(item['name'])
            if place is None:
                problems.append(f'slide {n}: {item["name"]} is gone')
                continue
            at, extent, turn, mirrored = place
            apart = (turn - item['turn']) % TURN
            changes = [word for word, changed in (
                ('moved', any(abs(a-b) > near for a, b in zip(at, item['at']))),
                ('has another size', any(abs(a-b) > near for a, b in zip(extent, item['size']))),
                ('is turned', min(apart, TURN-apart) > near),
                ('is mirrored', mirrored != item.get('mirrored', False))) if changed]
            if changes:
                problems.append(f'slide {n}: {item["name"]} {", ".join(changes)}')
        ways = {node.get('rtl', '0') in ('1', 'true') for node in tree.iter(f'{{{A}}}pPr')}
        if ways != {expected['rtl']}:
            problems.append(f'slide {n}: the text has another direction')
    return problems


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('what', choices=['write', 'formulas', 'layout'])
    parser.add_argument('path', type=Path)
    args = parser.parse_args()
    if args.what == 'write':
        args.path.mkdir(parents=True, exist_ok=True)
        (args.path / 'formulas.xlsx').write_bytes(workbook(read('formulas.json')))
        (args.path / 'layout.pptx').write_bytes(presentation(read('layout.json')))
        return 0
    check = check_formulas if args.what == 'formulas' else check_layout
    try:
        problems = check(args.path.read_bytes(), read(f'{args.what}.json'))
    except Unreadable as e:
        print(f'calc: {e}', file=sys.stderr)
        return 2
    for problem in problems:
        print(problem)
    return 1 if problems else 0


if __name__ == '__main__':
    sys.exit(main())
