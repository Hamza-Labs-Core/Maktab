"""What an office file lost on its way through a program.

    python3 roundtrip.py before.pptx after.pptx --touched ppt/slides/slide1.xml --warned animation

compares two packages (OOXML, VSDX or OpenDocument). A part that the edit did not touch has to be
the same, and a touched one has to keep what a program tends to drop. `--warned` names what the
program told the person: the check fails on a loss that nobody was told of, and on a warning about
nothing. The output names kinds and the parts that every such file has. A name that somebody may
have given is a number instead: its place among the sorted names of the package.
"""
import argparse
import copy
import io
import json
import posixpath
import re
import sys
import zipfile
from collections import Counter
from pathlib import Path
from typing import NamedTuple
from urllib.parse import unquote
from xml.etree import ElementTree as ET

KINDS = {
    'part': 'an untouched part is gone or different',
    'animation': 'the timing of a slide is gone or different',
    'master': 'a master is gone or different, or a shape left its master',
    'port': 'a connection point is gone or moved, or a connector left it',
    'pivot': 'a PivotTable, its cache or its records are gone or different',
    'link': 'a relationship points to a part that is not there',
    'type': 'a part has no content type, or is missing in the manifest',
    'package': 'the package breaks a rule of its format',
}
LIMIT = 512 * 1024 * 1024
PRESENTATION = '{http://schemas.openxmlformats.org/presentationml/2006/main}'
VISIO = '{http://schemas.microsoft.com/office/visio/2012/main}'
MANIFEST = '{urn:oasis:names:tc:opendocument:xmlns:manifest:1.0}'
PIVOT_PARTS = {
    'pivotTableDefinition': ('location', 'pivotFields', 'rowFields', 'colFields', 'pageFields', 'dataFields'),
    'pivotCacheDefinition': ('cacheSource', 'cacheFields'),
}
PIVOT_LINKS = ('pivotTable', 'pivotCacheDefinition', 'pivotCacheRecords')
TYPES, ODF_LIST, MIMETYPE = '[Content_Types].xml', 'META-INF/manifest.xml', 'mimetype'


class Unreadable(ValueError):
    """Not a package that these checks can say anything about."""


class Loss(NamedTuple):
    kind: str
    where: str


class Package:
    def __init__(self, data: bytes, limit: int = LIMIT):
        self.parts: dict[str, bytes] = {}
        self.trees: dict[str, ET.Element] = {}
        try:
            with zipfile.ZipFile(io.BytesIO(data)) as archive:
                entries = [e for e in archive.infolist() if not e.is_dir()]
                if sum(e.file_size for e in entries) > limit:
                    raise Unreadable('the package is too large')
                for entry in entries:
                    name = entry.filename
                    if name in self.parts or name.startswith('/') or '\\' in name or '..' in name.split('/'):
                        raise Unreadable('the package has a part twice, or one outside of it')
                    # Never more than the directory promised, plus the one byte that gives a lie away.
                    roomy = copy.copy(entry)
                    roomy.file_size += 1
                    with archive.open(roomy) as part:
                        data = part.read(roomy.file_size)
                    if len(data) != entry.file_size:
                        raise Unreadable('a part has another size than the package says')
                    self.parts[name] = data
        except (zipfile.BadZipFile, NotImplementedError, RuntimeError, EOFError, OSError) as e:
            raise Unreadable('not a readable package') from e
        self.first = entries[0] if entries else None
        for name in self.parts:
            if self.is_xml(name):
                self.trees[name] = self.parse(name)

    @staticmethod
    def is_xml(name: str) -> bool:
        return name.lower().endswith(('.xml', '.rels'))

    def parse(self, name: str) -> ET.Element:
        data = self.parts[name]
        # No office program writes one, and an entity can grow without end.
        if b'<!DOCTYPE' in data or '<!DOCTYPE'.encode('utf-16-le') in data or '<!DOCTYPE'.encode('utf-16-be') in data:
            raise Unreadable('a part has a document type')
        try:
            return ET.fromstring(data)
        except ET.ParseError as e:
            raise Unreadable('a part is not well-formed') from e

    def same(self, other: 'Package', name: str) -> bool:
        """Equal as XML: prefixes, the order of attributes and the declaration do not count."""
        if self.parts[name] == other.parts[name]:
            return True
        if name not in self.trees:
            return False
        if name.endswith('.rels'):
            return links(self.trees[name]) == links(other.trees[name])
        return plain(self.trees[name]) == plain(other.trees[name])


def plain(node: ET.Element | None):
    """An element as values. Space between elements is layout of the file, space beside text is text."""
    if node is None:
        return None
    children = list(node)
    texts = [node.text or '', *(child.tail or '' for child in children)]
    if children and not any(t.strip() for t in texts):
        texts = []
    return node.tag, sorted(node.attrib.items()), texts, [plain(child) for child in children]


def links(tree: ET.Element) -> list:
    """The order of relationships has no meaning."""
    return sorted(sorted(link.attrib.items()) for link in tree)


def local(tag: str) -> str:
    return tag.rsplit('}', 1)[-1]


def kind_of(part: str) -> str:
    """What the reader of a warning would call a lost part."""
    low = part.lower()
    if 'pivot' in low:
        return 'pivot'
    if low.startswith('visio/masters/'):
        return 'master'
    return 'part'


def animations(tree: ET.Element):
    return [plain(node) for node in tree.iter(PRESENTATION + 'timing')]


def rels_for(package: Package, part: str) -> dict[str, tuple[str, str]]:
    """What the ids in a part stand for: the kind of link and the part it leads to, if that is there."""
    folder, name = posixpath.split(part)
    rels = posixpath.join(folder, '_rels', name + '.rels')
    found = {link.get('Id', ''): (link.get('Type', '').rsplit('/', 1)[-1], resolve(rels, link))
             for link in package.trees.get(rels, ())}
    return {i: (kind, target) for i, (kind, target) in found.items() if target in package.parts}


def pivots(package: Package, part: str, tree: ET.Element):
    """What makes a PivotTable: its fields and where it stands, its cache with the records, or the
    list of caches. An id counts as the part it leads to, because a program may number them anew."""
    kind, linked = local(tree.tag), rels_for(package, part)

    def leads_to(node: ET.Element):
        # `r:id`, and not an `id` of the element itself.
        return next((linked.get(value) for name, value in node.attrib.items() if name.startswith('{') and local(name) == 'id'), None)

    wanted = PIVOT_PARTS.get(kind, ())
    return (tree.get('cacheId') if wanted else None,
            [plain(node) for name in wanted for node in tree if local(node.tag) == name],
            leads_to(tree) if kind == 'pivotCacheDefinition' else None,
            (tree.get('count'), [plain(node) for node in tree if local(node.tag) == 'r']) if kind == 'pivotCacheRecords' else None,
            [[(cache.get('cacheId'), leads_to(cache)) for cache in node] for node in tree.iter() if local(node.tag) == 'pivotCaches'])


def pivot_links(part: str, tree: ET.Element) -> Counter:
    """The PivotTables and caches that a sheet, a table or a workbook refers to. The ids may change."""
    if not part.endswith('.rels'):
        return Counter()
    return Counter((kind, resolve(part, link)) for link in tree
                   if (kind := link.get('Type', '').rsplit('/', 1)[-1]) in PIVOT_LINKS)


def shapes(tree: ET.Element) -> dict[str, dict]:
    return {node.get('ID', ''): {
        'master': (node.get('Master'), node.get('MasterShape')),
        'port': sorted((repr(plain(row)) for section in node.findall(VISIO + 'Section')
                        if section.get('N') == 'Connection' for row in section)),
    } for node in tree.iter(VISIO + 'Shape')}


def connections(tree: ET.Element) -> Counter:
    return Counter(tuple(sorted(node.attrib.items())) for node in tree.iter(VISIO + 'Connect'))


def unlinked(rels: str, old: Package, new: Package, touched: set[str]) -> bool:
    """Whether a PivotTable, a cache or its records can no longer be found from the part that these
    relationships belong to. If that part was edited too, `inside` compares it."""
    if rels in new.trees and old.same(new, rels):
        return False
    source = source_of(rels)
    if pivot_links(rels, old.trees[rels]) - (pivot_links(rels, new.trees[rels]) if rels in new.trees else Counter()):
        return True
    return source not in touched and source in old.trees and source in new.trees and (
        pivots(old, source, old.trees[source]) != pivots(new, source, new.trees[source]))


def inside(part: str, old_package: Package, new_package: Package, removed: set[tuple[str, str]]):
    """What a part that was edited still has to have."""
    before, after = old_package.trees[part], new_package.trees[part]
    if animations(before) != animations(after):
        yield 'animation'
    if pivots(old_package, part, before) != pivots(new_package, part, after):
        yield 'pivot'
    old, new = shapes(before), shapes(after)
    gone = {shape for name, shape in removed if name == part}
    for shape, had in old.items():
        if shape in gone:
            continue
        has = new.get(shape, {'master': (None, None), 'port': []})
        for kind in ('master', 'port'):
            if had[kind] != has[kind] and any(had[kind]):
                yield kind
    left = Counter({c: n for c, n in connections(before).items()
                    if not {dict(c).get('ToSheet'), dict(c).get('FromSheet')} & gone})
    if left - connections(after):
        yield 'port'


def source_of(rels: str) -> str:
    folder, name = posixpath.split(rels)
    return posixpath.join(posixpath.dirname(folder), name.removesuffix('.rels'))


def resolve(rels: str, link: ET.Element) -> str:
    """The part that a relationship points to. Empty if it is outside of the package."""
    target = unquote(link.get('Target', '').split('#')[0])
    if link.get('TargetMode') == 'External' or not target:
        return ''
    return posixpath.normpath(posixpath.join('/', posixpath.dirname(source_of(rels)), target)).lstrip('/')


def broken_links(package: Package):
    for name, tree in package.trees.items():
        if not name.endswith('.rels'):
            continue
        for link in tree:
            path = resolve(name, link)
            if path and path not in package.parts:
                yield Loss('link', name)


def untyped(package: Package):
    if TYPES in package.trees:
        defaults, own = set(), set()
        for entry in package.trees[TYPES]:
            defaults.add(entry.get('Extension', '').lower())
            own.add(entry.get('PartName', '').lower())
        for name in package.parts:
            if name != TYPES and '/' + name.lower() not in own and name.rsplit('.', 1)[-1].lower() not in defaults - {''}:
                yield Loss('type', name)
    if ODF_LIST in package.trees:
        listed = {entry.get(MANIFEST + 'full-path') for entry in package.trees[ODF_LIST]}
        for name in package.parts:
            if name != MIMETYPE and not name.startswith('META-INF/') and name not in listed:
                yield Loss('type', name)


def misbuilt(package: Package):
    # An OpenDocument file is recognized by its first bytes.
    if MIMETYPE in package.parts and (package.first.filename != MIMETYPE or package.first.compress_type != zipfile.ZIP_STORED):
        yield Loss('package', MIMETYPE)


def losses(before: bytes, after: bytes, touched=(), removed=(), limit: int = LIMIT) -> list[Loss]:
    """Everything that `after` lost. `touched` are the parts the edit may change, `removed` the
    shapes it deleted on purpose, as (part, shape id)."""
    old, new = Package(before, limit), Package(after, limit)
    touched = set(touched)
    if touched - old.parts.keys():
        raise ValueError('the edit names a part that the file never had')
    found = []
    for name in old.parts:
        if name not in new.parts:
            found.append(Loss(kind_of(name), name))
        elif name not in touched:
            if not old.same(new, name):
                found.append(Loss(kind_of(name), name))
        elif name in old.trees:
            found += [Loss(kind, name) for kind in inside(name, old, new, set(removed))]
        # Whether or not the edit may change it: a link that leads nowhere is a loss.
        if name.endswith('.rels') and unlinked(name, old, new, touched):
            found.append(Loss('pivot', name))
    # What was wrong before is no loss.
    for rule in (broken_links, untyped, misbuilt):
        known = set(rule(old))
        found += [loss for loss in rule(new) if loss not in known]
    return sorted(set(found))


# What programs call their folders and parts. Anything else in a name can come from a person.
FOLDERS = set('''_rels docProps customXml META-INF Pictures Thumbnails Configurations2 word xl ppt visio media embeddings theme
    worksheets chartsheets pivotTables pivotCache tables drawings charts comments slides slideLayouts slideMasters notesSlides
    notesMasters handoutMasters diagrams fonts masters pages'''.split())
STEMS = '''app core custom thumbnail content styles meta settings manifest document workbook presentation sheet pivotTable
    pivotCacheDefinition pivotCacheRecords table drawing vmlDrawing chart comments sharedStrings calcChain metadata theme slide
    slideLayout slideMaster notesSlide notesMaster handoutMaster presProps viewProps tableStyles image media video audio
    numbering fontTable webSettings footnotes endnotes header footer item itemProps masters master pages page windows
    connections oleObject'''.split()
PART = re.compile(rf'(?:(?:{"|".join(STEMS)})\d{{0,4}})?(?:\.(?:xml|rels|png|jpe?g|gif|svg|emf|wmf|bin|vml|mp3|mp4|wav|rdf))+', re.ASCII)


def shown(name: str, names) -> str:
    """A part name that can be printed."""
    *folders, last = name.split('/')
    known = [folder for folder in folders if folder in FOLDERS]
    if name in (TYPES, MIMETYPE) or known == folders and PART.fullmatch(last):
        return name
    return '/'.join([*known, f'#{sorted(names).index(name) + 1}'])


def judge(found, warned) -> dict[str, list[str]]:
    """Whether what the program said is what happened."""
    warned, lost = set(warned), {loss.kind for loss in found}
    if warned - KINDS.keys():
        raise ValueError('a warning of an unknown kind')
    return {'silent': sorted(lost - warned), 'false': sorted(warned - lost)}


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('before', type=Path)
    parser.add_argument('after', type=Path)
    parser.add_argument('--touched', action='append', default=[], metavar='PART')
    parser.add_argument('--warned', action='append', default=[], choices=KINDS)
    args = parser.parse_args()
    try:
        before, after = args.before.read_bytes(), args.after.read_bytes()
        found = losses(before, after, args.touched)
        old, new = Package(before).parts, Package(after).parts
    except ValueError as e:
        print(f'roundtrip: {e}', file=sys.stderr)
        return 2
    verdict = judge(found, args.warned)
    # The number of a name is its place in the first file, or in the second if only that one has it.
    print(json.dumps({'losses': [{'kind': kind, 'where': shown(name, old if name in old else new)} for kind, name in found], **verdict}))
    return 1 if verdict['silent'] or verdict['false'] else 0


if __name__ == '__main__':
    sys.exit(main())
