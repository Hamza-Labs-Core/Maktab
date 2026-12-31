"""The round-trip checks, each held to a file that lost exactly one thing."""
import io
import json
import subprocess
import sys
import tempfile
import unittest
import warnings
import zipfile
from pathlib import Path

from roundtrip import Unreadable, judge, losses

CT = 'http://schemas.openxmlformats.org/package/2006/content-types'
REL = 'http://schemas.openxmlformats.org/package/2006/relationships'
OD = 'http://schemas.openxmlformats.org/officeDocument/2006/relationships'
P = 'http://schemas.openxmlformats.org/presentationml/2006/main'
A = 'http://schemas.openxmlformats.org/drawingml/2006/main'
S = 'http://schemas.openxmlformats.org/spreadsheetml/2006/main'
V = 'http://schemas.microsoft.com/office/visio/2012/main'
M = 'urn:oasis:names:tc:opendocument:xmlns:manifest:1.0'


def pack(parts, stored=()):
    out = io.BytesIO()
    with zipfile.ZipFile(out, 'w', zipfile.ZIP_DEFLATED) as archive:
        for name, data in parts.items():
            kind = zipfile.ZIP_STORED if name in stored else zipfile.ZIP_DEFLATED
            archive.writestr(name, data, compress_type=kind)
    return out.getvalue()


def rels(*links):
    return f'<Relationships xmlns="{REL}">' + ''.join(
        f'<Relationship Id="{i}" Type="{OD}/{kind}" Target="{target}"/>' for i, kind, target in links) + '</Relationships>'


def types(*names):
    return (f'<Types xmlns="{CT}"><Default Extension="rels" ContentType="application/rels+xml"/>'
            '<Default Extension="xml" ContentType="application/xml"/><Default Extension="png" ContentType="image/png"/>'
            + ''.join(f'<Override PartName="/{n}" ContentType="application/x+xml"/>' for n in names) + '</Types>')


SLIDE = 'ppt/slides/slide1.xml'
TIMING = ('<p:timing><p:tnLst><p:par><p:cTn id="1" dur="indefinite" nodeType="tmRoot"><p:childTnLst><p:anim>'
          '<p:cBhvr><p:cTn id="2" dur="500"/><p:tgtEl><p:spTgt spid="7"/></p:tgtEl></p:cBhvr></p:anim>'
          '</p:childTnLst></p:cTn></p:par></p:tnLst></p:timing>')


def deck(text='Title', timing=TIMING):
    return {
        '[Content_Types].xml': types('ppt/presentation.xml', SLIDE),
        '_rels/.rels': rels(('rId1', 'officeDocument', 'ppt/presentation.xml')),
        'ppt/presentation.xml': f'<p:presentation xmlns:p="{P}"/>',
        'ppt/_rels/presentation.xml.rels': rels(('rId1', 'slide', 'slides/slide1.xml')),
        SLIDE: f'<p:sld xmlns:p="{P}" xmlns:a="{A}"><p:sp id="7"><a:t>{text}</a:t></p:sp>{timing}</p:sld>',
        'ppt/slides/_rels/slide1.xml.rels': rels(('rId2', 'image', '../media/image1.png')),
        'ppt/media/image1.png': b'\x89PNG picture',
    }


PAGE = 'visio/pages/page1.xml'
PORTS = '<Section N="Connection"><Row IX="0"><Cell N="X" V="0.5"/><Cell N="Y" V="1"/></Row></Section>'


def drawing(text='Pump', ports=PORTS, master=" Master='2'"):
    return {
        '[Content_Types].xml': types('visio/document.xml', PAGE),
        '_rels/.rels': rels(('rId1', 'document', 'visio/document.xml')),
        'visio/document.xml': f'<VisioDocument xmlns="{V}"/>',
        'visio/_rels/document.xml.rels': rels(('rId1', 'masters', 'masters/masters.xml'), ('rId2', 'pages', 'pages/pages.xml')),
        'visio/masters/masters.xml': f'<Masters xmlns="{V}"><Master ID="2" NameU="Pump"/></Masters>',
        'visio/masters/_rels/masters.xml.rels': rels(('rId1', 'master', 'master1.xml')),
        'visio/masters/master1.xml': f'<MasterContents xmlns="{V}"><Shapes><Shape ID="5">{PORTS}</Shape></Shapes></MasterContents>',
        'visio/pages/pages.xml': f'<Pages xmlns="{V}"/>',
        'visio/pages/_rels/pages.xml.rels': rels(('rId1', 'page', 'page1.xml')),
        PAGE: f'<PageContents xmlns="{V}"><Shapes><Shape ID="1"{master}><Text>{text}</Text>{ports}</Shape></Shapes>'
              '<Connects><Connect FromSheet="3" FromCell="BeginX" ToSheet="1" ToCell="Connections.X1"/></Connects></PageContents>',
    }


BOOK, SHEET = 'xl/workbook.xml', 'xl/worksheets/sheet1.xml'


def book(value='1', caches='<pivotCaches><pivotCache cacheId="3" r:id="rId2"/></pivotCaches>'):
    pivot = 'xl/pivotTables/pivotTable1.xml'
    cache = 'xl/pivotCache/pivotCacheDefinition1.xml'
    return {
        '[Content_Types].xml': types(BOOK, SHEET, pivot, cache),
        '_rels/.rels': rels(('rId1', 'officeDocument', BOOK)),
        BOOK: f'<workbook xmlns="{S}" xmlns:r="{OD}"><sheets/>{caches}</workbook>',
        'xl/_rels/workbook.xml.rels': rels(('rId1', 'worksheet', 'worksheets/sheet1.xml'),
                                          ('rId2', 'pivotCacheDefinition', 'pivotCache/pivotCacheDefinition1.xml')),
        SHEET: f'<worksheet xmlns="{S}"><sheetData><row r="1"><c r="A1"><v>{value}</v></c></row></sheetData></worksheet>',
        'xl/worksheets/_rels/sheet1.xml.rels': rels(('rId1', 'pivotTable', '../pivotTables/pivotTable1.xml')),
        pivot: f'<pivotTableDefinition xmlns="{S}" name="P" cacheId="3"/>',
        cache: f'<pivotCacheDefinition xmlns="{S}"/>',
        'xl/pivotCache/pivotCacheRecords1.xml': f'<pivotCacheRecords xmlns="{S}" count="0"/>',
    }


def writer(text='نص', styles='<office:styles xmlns:office="o"/>', listed=('content.xml', 'styles.xml', 'Pictures/a.png')):
    return {
        'mimetype': 'application/vnd.oasis.opendocument.text',
        'content.xml': f'<office:document-content xmlns:office="o">{text}</office:document-content>',
        'styles.xml': styles,
        'Pictures/a.png': b'\x89PNG picture',
        'META-INF/manifest.xml': f'<m:manifest xmlns:m="{M}"><m:file-entry m:full-path="/" m:media-type="x"/>'
                                 + ''.join(f'<m:file-entry m:full-path="{n}" m:media-type="x"/>' for n in listed) + '</m:manifest>',
    }


def kinds(before, after, touched=(), stored=()):
    return sorted({loss.kind for loss in losses(pack(before, stored), pack(after, stored), touched)})


class UntouchedParts(unittest.TestCase):
    def test_the_same_file_loses_nothing(self):
        for parts in (deck(), drawing(), book()):
            self.assertEqual(kinds(parts, parts), [])
        self.assertEqual(kinds(writer(), writer(), stored=['mimetype']), [])

    def test_another_way_to_write_the_same_xml_is_no_loss(self):
        parts = book()
        again = dict(reversed(parts.items()))
        again[BOOK] = (f'<?xml version="1.0" encoding="UTF-8"?>\n<x:workbook xmlns:x="{S}" xmlns:q="{OD}"><x:sheets></x:sheets>'
                       '<x:pivotCaches><x:pivotCache q:id="rId2" cacheId="3"/></x:pivotCaches></x:workbook>')
        self.assertEqual(kinds(parts, again), [])

    def test_a_changed_or_lost_part_is_named(self):
        for change in (b'other pixels', None):
            after = deck('New title')
            if change:
                after['ppt/media/image1.png'] = change
            else:
                del after['ppt/media/image1.png']
            found = losses(pack(deck()), pack(after), [SLIDE])
            self.assertIn(('part', 'ppt/media/image1.png'), [(x.kind, x.where) for x in found])

    def test_spaces_in_text_are_content(self):
        self.assertEqual(kinds(deck('a  b'), deck('a b')), ['part'])
        self.assertEqual(kinds(deck('a  b'), deck('a b'), [SLIDE]), [])

    def test_an_edit_may_only_touch_what_it_names(self):
        self.assertEqual(kinds(deck(), deck('New'), [SLIDE]), [])
        self.assertEqual(kinds(deck(), deck('New')), ['part'])
        with self.assertRaises(ValueError):
            losses(pack(deck()), pack(deck()), ['ppt/slides/slide9.xml'])


class WhatAnEditMustKeep(unittest.TestCase):
    def test_animations_on_an_edited_slide(self):
        self.assertEqual(kinds(deck(), deck('New', timing=''), [SLIDE]), ['animation'])
        self.assertEqual(kinds(deck(), deck('New', timing=TIMING.replace('500', '5')), [SLIDE]), ['animation'])
        self.assertEqual(kinds(deck(timing=''), deck('New', timing=''), [SLIDE]), [])

    def test_masters_and_ports_of_an_edited_page(self):
        self.assertEqual(kinds(drawing(), drawing('Valve'), [PAGE]), [])
        self.assertEqual(kinds(drawing(), drawing('Valve', ports=''), [PAGE]), ['port'])
        self.assertEqual(kinds(drawing(), drawing('Valve', ports=PORTS.replace('0.5', '0.25')), [PAGE]), ['port'])
        self.assertEqual(kinds(drawing(), drawing('Valve', master=''), [PAGE]), ['master'])
        gone = drawing()
        gone['visio/masters/master1.xml'] = f'<MasterContents xmlns="{V}"/>'
        self.assertEqual(kinds(drawing(), gone, [PAGE]), ['master'])

    def test_a_connector_stays_on_its_port(self):
        after = drawing('Valve')
        after[PAGE] = after[PAGE].replace('Connections.X1', 'PinX')
        self.assertEqual(kinds(drawing(), after, [PAGE]), ['port'])

    def test_a_shape_that_was_deleted_on_purpose_is_named(self):
        after = drawing()
        after[PAGE] = f'<PageContents xmlns="{V}"><Shapes/></PageContents>'
        self.assertEqual(kinds(drawing(), after, [PAGE]), ['master', 'port'])
        self.assertEqual([x for x in losses(pack(drawing()), pack(after), [PAGE], removed=[(PAGE, '1')])], [])

    def test_pivot_tables(self):
        self.assertEqual(kinds(book(), book('2'), [SHEET]), [])
        for lost in ('xl/pivotTables/pivotTable1.xml', 'xl/pivotCache/pivotCacheRecords1.xml'):
            after = book('2')
            del after[lost]
            self.assertIn('pivot', kinds(book(), after, [SHEET]), lost)
        self.assertEqual(kinds(book(), book(caches=''), [BOOK]), ['pivot'])

    def test_links_and_types(self):
        after = deck()
        after['ppt/slides/_rels/slide1.xml.rels'] = rels(('rId2', 'image', '../media/image9.png'))
        self.assertIn('link', kinds(deck(), after, ['ppt/slides/_rels/slide1.xml.rels']))
        after = deck()
        after['[Content_Types].xml'] = after['[Content_Types].xml'].replace('<Default Extension="png" ContentType="image/png"/>', '')
        self.assertIn('type', kinds(deck(), after, ['[Content_Types].xml']))


class OpenDocument(unittest.TestCase):
    def test_untouched_parts(self):
        self.assertEqual(kinds(writer(), writer('أخرى'), ['content.xml'], ['mimetype']), [])
        self.assertEqual(kinds(writer(), writer('أخرى', styles='<x/>'), ['content.xml'], ['mimetype']), ['part'])

    def test_the_package_itself(self):
        self.assertEqual(kinds(writer(), writer(listed=('content.xml', 'styles.xml')), ['META-INF/manifest.xml'], ['mimetype']), ['type'])
        packed = losses(pack(writer(), ['mimetype']), pack(writer()))
        self.assertEqual([x.kind for x in packed], ['package'], 'the mimetype has to be stored')
        moved = dict(reversed(writer().items()))
        self.assertEqual([x.kind for x in losses(pack(writer(), ['mimetype']), pack(moved, ['mimetype']))], ['package'])


class Warnings(unittest.TestCase):
    def test_a_warning_is_as_true_as_the_file(self):
        found = losses(pack(deck()), pack(deck('New', timing='')), [SLIDE])
        self.assertEqual(judge(found, ['animation']), {'silent': [], 'false': []})
        self.assertEqual(judge(found, []), {'silent': ['animation'], 'false': []})
        self.assertEqual(judge(found, ['animation', 'pivot']), {'silent': [], 'false': ['pivot']})
        self.assertEqual(judge([], ['animation']), {'silent': [], 'false': ['animation']})
        with self.assertRaises(ValueError):
            judge([], ['animations'])


class UnsafeFiles(unittest.TestCase):
    def test_what_is_no_package_is_refused(self):
        with warnings.catch_warnings():
            warnings.simplefilter('ignore')
            out = io.BytesIO()
            with zipfile.ZipFile(out, 'w') as archive:
                archive.writestr('a.xml', '<a/>')
                archive.writestr('a.xml', '<b/>')
        for data in (b'not a zip', out.getvalue(), pack({'../a.xml': '<a/>'}), pack({'/a.xml': '<a/>'}),
                     pack({'a.xml': '<a>'}), pack({'a.xml': '<!DOCTYPE a [<!ENTITY b "c">]><a>&b;</a>'})):
            with self.assertRaises(Unreadable):
                losses(data, data)

    def test_the_size_is_bounded(self):
        big = pack({'a.bin': bytes(2000)})
        with self.assertRaises(Unreadable):
            losses(big, big, limit=1000)


class CommandLine(unittest.TestCase):
    def run_on(self, after, *more):
        with tempfile.TemporaryDirectory() as folder:
            one, two = Path(folder, 'before.pptx'), Path(folder, 'after.pptx')
            one.write_bytes(pack(deck('SECRET')))
            two.write_bytes(pack(after))
            return subprocess.run([sys.executable, 'roundtrip.py', one, two, '--touched', SLIDE, *more],
                                  capture_output=True, text=True, encoding='utf8')

    def test_only_a_silent_loss_or_a_false_warning_fails(self):
        lost = deck('SECRET 2', timing='')
        for after, more, code in ((deck('SECRET 2'), [], 0), (lost, [], 1), (lost, ['--warned', 'animation'], 0),
                                  (deck('SECRET 2'), ['--warned', 'animation'], 1)):
            done = self.run_on(after, *more)
            self.assertEqual(done.returncode, code, done.stderr)
            self.assertNotIn('SECRET', done.stdout + done.stderr)
            json.loads(done.stdout)


if __name__ == '__main__':
    unittest.main()
