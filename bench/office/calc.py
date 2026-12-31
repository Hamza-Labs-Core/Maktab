"""Reference values for formulas and for where things stand on a slide.

    python3 calc.py write out/                 the two input files, without any answer in them
    python3 calc.py formulas saved.xlsx        what a program calculated, against oracles/formulas.json
    python3 calc.py layout saved.pptx          where it left the shapes, against oracles/layout.json

Open an input in a program, let it calculate and save, and check what it saved. The references are
worked out from the definitions in test_calc.py, not taken from another office program.
"""
import argparse
import json
import re
import sys
from pathlib import Path
from xml.etree import ElementTree as ET
from xml.sax.saxutils import escape, quoteattr
from zipfile import ZIP_DEFLATED, ZipFile, ZipInfo
import io

from roundtrip import Package, Unreadable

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
            value = strings[int(stored)]
        elif kind == 'b':
            value = stored in ('1', 'true')
        elif kind == 'e':
            value = {'error': stored}
        else:
            value = stored if kind == 'str' else float(stored)
        out[node.get('r')] = (formula.removeprefix('=') if formula else None, value)
    return out


def agree(value, expected, tolerance: float) -> bool:
    if type(expected) in (int, float) and type(value) in (int, float):
        return abs(value - expected) <= tolerance * max(1, abs(expected))
    return type(value) is type(expected) and value == expected


def check_formulas(data: bytes, oracle: dict) -> list[str]:
    cells, problems = read_cells(data), []
    for f in oracle['formulas']:
        formula, value = cells.get(f['cell'], (None, None))
        if formula is None or formula.replace(' ', '') != f['formula'].replace(' ', ''):
            problems.append(f"{f['cell']} has another formula than {f['formula']}")
        elif not agree(value, f['value'], oracle['tolerance']):
            problems.append(f"{f['cell']} {f['formula']} is {f['value']!r} and not {value!r}")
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
    return int(found.get(x, 0)), int(found.get(y, 0))


def places(tree: ET.Element) -> dict[str, tuple]:
    """Where each named shape shows: at, size and turn on the slide, whatever group it is in."""
    out = {}

    def walk(parent, offset, scale):
        for node in parent:
            if node.tag == f'{{{P}}}grpSp':
                xfrm = node.find(f'{{{P}}}grpSpPr/{{{A}}}xfrm')
                if xfrm is None:
                    walk(node, offset, scale)
                    continue
                at, size = pair(xfrm, 'off', 'x', 'y'), pair(xfrm, 'ext', 'cx', 'cy')
                child_at, child_size = pair(xfrm, 'chOff', 'x', 'y'), pair(xfrm, 'chExt', 'cx', 'cy')
                inner = [scale[k]*size[k]/child_size[k] if child_size[k] else scale[k] for k in (0, 1)]
                walk(node, [offset[k]+at[k]*scale[k]-child_at[k]*inner[k] for k in (0, 1)], inner)
            elif node.tag == f'{{{P}}}sp':
                xfrm, props = node.find(f'{{{P}}}spPr/{{{A}}}xfrm'), node.find(f'{{{P}}}nvSpPr/{{{P}}}cNvPr')
                if xfrm is None or props is None:
                    continue
                at, size = pair(xfrm, 'off', 'x', 'y'), pair(xfrm, 'ext', 'cx', 'cy')
                out[props.get('name', '')] = ([offset[k]+at[k]*scale[k] for k in (0, 1)],
                                              [size[k]*scale[k] for k in (0, 1)], int(xfrm.get('rot', 0)))

    for start in tree.iter(f'{{{P}}}spTree'):
        walk(start, [0, 0], [1, 1])
    return out


def check_layout(data: bytes, oracle: dict) -> list[str]:
    package, problems, near = Package(data), [], oracle['tolerance']
    size = package.trees[DECK].find(f'{{{P}}}sldSz') if DECK in package.trees else None
    if size is None or [int(size.get('cx', 0)), int(size.get('cy', 0))] != oracle['size']:
        problems.append('the slide has another size')
    # In the order of the presentation, whatever a program calls its parts.
    order = {link.get('Id'): 'ppt/' + link.get('Target', '').removeprefix('/ppt/')
             for link in package.trees.get('ppt/_rels/presentation.xml.rels', ())}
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
            at, extent, turn = place
            if turn != item['turn'] or any(abs(a-b) > near for a, b in zip([*at, *extent], [*item['at'], *item['size']])):
                problems.append(f'slide {n}: {item["name"]} moved, from {item["at"]} {item["size"]} {item["turn"]} '
                                f'to {[round(v) for v in at]} {[round(v) for v in extent]} {turn}')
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
    problems = check(args.path.read_bytes(), read(f'{args.what}.json'))
    for problem in problems:
        print(problem)
    return 1 if problems else 0


if __name__ == '__main__':
    sys.exit(main())
