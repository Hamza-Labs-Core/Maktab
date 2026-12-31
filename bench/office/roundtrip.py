"""What an office file lost on its way through a program.

    python3 roundtrip.py before.pptx after.pptx --touched ppt/slides/slide1.xml --warned animation

compares two packages (OOXML, VSDX or OpenDocument). A part that the edit did not touch has to be
the same, and a touched one has to keep what a program tends to drop. `--warned` names what the
program told the person: the check fails on a loss that nobody was told of, and on a warning about
nothing. The output names parts and kinds, never content.
"""
import argparse
import io
import json
import posixpath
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
                    # Never more than the directory promised.
                    with archive.open(entry) as part:
                        self.parts[name] = part.read(entry.file_size + 1)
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


def pivots(tree: ET.Element):
    return [plain(node) for node in tree.iter() if local(node.tag) == 'pivotCaches']


def shapes(tree: ET.Element) -> dict[str, dict]:
    return {node.get('ID', ''): {
        'master': (node.get('Master'), node.get('MasterShape')),
        'port': sorted((repr(plain(row)) for section in node.findall(VISIO + 'Section')
                        if section.get('N') == 'Connection' for row in section)),
    } for node in tree.iter(VISIO + 'Shape')}


def connections(tree: ET.Element) -> Counter:
    return Counter(tuple(sorted(node.attrib.items())) for node in tree.iter(VISIO + 'Connect'))


def inside(part: str, before: ET.Element, after: ET.Element, removed: set[tuple[str, str]]):
    """What a part that was edited still has to have."""
    if animations(before) != animations(after):
        yield 'animation'
    if pivots(before) != pivots(after):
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


def broken_links(package: Package):
    for name, tree in package.trees.items():
        if not name.endswith('.rels'):
            continue
        base = posixpath.dirname(source_of(name))
        for link in tree:
            target = unquote(link.get('Target', '').split('#')[0])
            if link.get('TargetMode') == 'External' or not target:
                continue
            path = target[1:] if target.startswith('/') else posixpath.normpath(posixpath.join(base, target))
            if path not in package.parts:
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
            found += [Loss(kind, name) for kind in inside(name, old.trees[name], new.trees[name], set(removed))]
    # What was wrong before is no loss.
    for rule in (broken_links, untyped, misbuilt):
        known = set(rule(old))
        found += [loss for loss in rule(new) if loss not in known]
    return sorted(set(found))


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
        found = losses(args.before.read_bytes(), args.after.read_bytes(), args.touched)
    except ValueError as e:
        print(f'roundtrip: {e}', file=sys.stderr)
        return 2
    verdict = judge(found, args.warned)
    print(json.dumps({'losses': [loss._asdict() for loss in found], **verdict}, ensure_ascii=False))
    return 1 if verdict['silent'] or verdict['false'] else 0


if __name__ == '__main__':
    sys.exit(main())
