"""The reference values of formulas and layouts, and the checks that use them."""
import datetime
import io
import json
import math
import re
import statistics
import subprocess
import sys
import tempfile
import unittest
import zipfile
from pathlib import Path
from xml.etree import ElementTree as ET

from calc import A, P, check_formulas, check_layout, places, presentation, read_cells, tight, workbook
from roundtrip import Unreadable

FORMULAS = json.loads(Path('oracles/formulas.json').read_text(encoding='utf8'))
LAYOUT = json.loads(Path('oracles/layout.json').read_text(encoding='utf8'))


def edited(data, name, change):
    out = io.BytesIO()
    with zipfile.ZipFile(io.BytesIO(data)) as old, zipfile.ZipFile(out, 'w') as new:
        for part in old.namelist():
            text = old.read(part)
            if part == name:
                changed = change(text.decode('utf8'))
                assert changed != text.decode('utf8'), 'the test changed nothing'
                text = changed.encode('utf8')
            new.writestr(part, text)
    return out.getvalue()


class Reference(unittest.TestCase):
    def test_values_follow_from_first_principles(self):
        """Nothing here comes from an office program: each value is worked out again."""
        a1, a2, a3, a4 = (FORMULAS['cells'][f'A{i}'] for i in range(1, 5))
        b1, b2 = FORMULAS['cells']['B1'], FORMULAS['cells']['B2']
        day = datetime.date(1899, 12, 30) + datetime.timedelta(FORMULAS['cells']['C2'])
        expected = {
            'E1': a1+a2+a3+a4, 'E2': a1+a2*4, 'E3': (-2)**2, 'E4': (2**3)**2, 'E5': (a1+a2+a3+a4)/4,
            'E6': -6, 'E7': -7-3*math.floor(-7/3), 'E8': math.floor(a3), 'E9': 'yes', 'E10': {'error': '#DIV/0!'},
            'E11': -1, 'E12': len(b1), 'E13': f'{b1} {b2}', 'E14': 4, 'E15': b2, 'E16': 100/1.1 + 200/1.1**2,
            'E17': -1000*0.05/(1-1.05**-10), 'E18': day.year, 'E19': (datetime.date(2024, 2, 29)-day).days,
            'E20': statistics.stdev([a1, a2, a3]), 'E21': True, 'E22': b2[1:4],
        }
        self.assertEqual([f['cell'] for f in FORMULAS['formulas']], list(expected))
        for formula in FORMULAS['formulas']:
            value, own = formula['value'], expected[formula['cell']]
            if isinstance(own, float):
                self.assertAlmostEqual(value, own, places=9, msg=formula['formula'])
            else:
                self.assertEqual((value, type(value) is bool), (own, type(own) is bool), formula['formula'])

    def test_a_shape_in_a_group_is_where_it_shows(self):
        for slide in LAYOUT['slides']:
            for shape in slide['shapes']:
                group = shape.get('in')
                if group:
                    for axis in (0, 1):
                        scale = group['size'][axis]/group['child_size'][axis]
                        inner = (shape['at'][axis]-group['at'][axis])/scale + group['child_at'][axis]
                        self.assertEqual(inner, round(inner))
                self.assertTrue(all(0 <= at and at+size <= edge for at, size, edge
                                    in zip(shape['at'], shape['size'], LAYOUT['size'])), shape['name'])


class Formulas(unittest.TestCase):
    def test_the_input_file_gives_no_answers_away(self):
        cells = read_cells(workbook(FORMULAS))
        for formula in FORMULAS['formulas']:
            self.assertEqual(cells[formula['cell']], (formula['formula'], None))
        self.assertEqual(cells['B1'], (None, 'ألف'))
        self.assertIs(cells['C1'][1], True)
        problems = check_formulas(workbook(FORMULAS), FORMULAS)
        self.assertEqual(len(problems), len(FORMULAS['formulas']), 'not calculated is not right')

    def test_right_values_pass(self):
        self.assertEqual(check_formulas(workbook(FORMULAS, solved=True), FORMULAS), [])

    def test_a_wrong_value_type_or_formula_is_named(self):
        good, sheet = workbook(FORMULAS, solved=True), 'xl/worksheets/sheet1.xml'
        for cell, old, new in (('E1', '24.5', '24.500001'), ('E10', '#DIV/0!', '#N/A'), ('E21', 't="b"', 't="n"'),
                               ('E4', '2^3^2', '2^(3^2)'), ('E9', '<v>yes</v>', '<v></v>')):
            def change(text):
                return re.sub(rf'<c r="{cell}".*?</c>', lambda m: m[0].replace(old, new), text)
            problems = check_formulas(edited(good, sheet, change), FORMULAS)
            self.assertEqual([p.split()[0] for p in problems], [cell], cell)

    def test_only_the_cell_and_what_is_wrong_are_told(self):
        good, sheet = workbook(FORMULAS, solved=True), 'xl/worksheets/sheet1.xml'
        whole = lambda new: lambda text: re.sub(r'<c r="E13".*?</c>', new, text)
        formula = '<f>B1&amp;" "&amp;B2</f>'
        for new, told in ((f'<c r="E13" t="str">{formula}<v>SECRET</v></c>', 'E13 has another value'),
                          (f'<c r="E13">{formula}<v>424242</v></c>', 'E13 has a value of another type'),
                          (f'<c r="E13" t="e">{formula}<v>#SECRET</v></c>', 'E13 is an error'),
                          (f'<c r="E13">{formula}</c>', 'E13 has no value'),
                          ('<c r="E13" t="str"><f>"SECRET"</f><v>x</v></c>', 'E13 has another formula'),
                          ('<c r="E13" t="str"><v>SECRET</v></c>', 'E13 has no formula')):
            self.assertEqual(check_formulas(edited(good, sheet, whole(new)), FORMULAS), [told])

    def test_a_file_that_makes_no_sense_is_refused_without_a_word_of_it(self):
        for new in ('<c r="E13"><v>SECRET</v></c>', '<c r="E13" t="s"><v>SECRET</v></c>', '<c r="E13" t="s"><v>7</v></c>'):
            data = edited(workbook(FORMULAS), 'xl/worksheets/sheet1.xml', lambda text: re.sub(r'<c r="E13".*?</c>', new, text))
            with self.assertRaises(Unreadable):
                read_cells(data)
            with tempfile.TemporaryDirectory() as folder:
                path = Path(folder, 'saved.xlsx')
                path.write_bytes(data)
                done = subprocess.run([sys.executable, 'calc.py', 'formulas', path], capture_output=True, text=True, encoding='utf8')
            self.assertEqual(done.returncode, 2)
            self.assertRegex(done.stderr, r'^calc: [a-z ]+\n$')
            self.assertNotIn('SECRET', done.stdout + done.stderr)

    def test_spaces_count_where_they_mean_something(self):
        for one, two in (('SUM( A1 , B1 ) + 1', 'SUM(A1,B1)+1'), ('A1 & " a  b " & B1', 'A1&" a  b "&B1'),
                         ('IF(A1 = "say "" x "" y", 1, 2)', 'IF(A1="say "" x "" y",1,2)'), ("'My  Sheet'! A1", "'My  Sheet'!A1"),
                         ('SUM(A1:B2  B1:C3)', 'SUM(A1:B2 B1:C3)')):
            self.assertEqual(tight(one), tight(two))
        for one, two in (('A1&" "', 'A1&""'), ('"a b"', '"ab"'), ('"a"" b"', '"a""b"'), ("'My Sheet'!A1", "'MySheet'!A1"),
                         ('A1:B2 B1:C3', 'A1:B2B1:C3')):
            self.assertNotEqual(tight(one), tight(two))
        lost = edited(workbook(FORMULAS, solved=True), 'xl/worksheets/sheet1.xml', lambda text: text.replace('&amp;" "&amp;', '&amp;""&amp;'))
        self.assertEqual(check_formulas(lost, FORMULAS), ['E13 has another formula'])

    def test_shared_strings_and_a_leading_equals_sign_are_read(self):
        def change(text):
            return re.sub(r'<c r="E13".*?</c>', '<c r="E13" t="s"><f>=B1&amp;" "&amp;B2</f><v>0</v></c>', text)
        data = edited(workbook(FORMULAS, solved=True), 'xl/worksheets/sheet1.xml', change)
        with zipfile.ZipFile(io.BytesIO(data)) as old:
            parts = {name: old.read(name) for name in old.namelist()}
        parts['xl/sharedStrings.xml'] = ('<sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">'
                                         '<si><r><t>ألف </t></r><r><t>maktab</t></r></si></sst>').encode()
        out = io.BytesIO()
        with zipfile.ZipFile(out, 'w') as new:
            for name, text in parts.items():
                new.writestr(name, text)
        self.assertEqual(check_formulas(out.getvalue(), FORMULAS), [])


class Layout(unittest.TestCase):
    def test_the_same_places_pass(self):
        self.assertEqual(check_layout(presentation(LAYOUT), LAYOUT), [])

    def test_what_moved_is_named(self):
        good = presentation(LAYOUT)
        for part, old, new, word in (
                ('ppt/slides/slide1.xml', 'x="838200"', 'x="838300"', 'Title'),
                ('ppt/slides/slide1.xml', 'rot="2700000"', 'rot="0"', 'Turned'),
                ('ppt/slides/slide1.xml', 'cx="4000000"', 'cx="2000000"', 'Inner'),
                ('ppt/slides/slide1.xml', 'name="Title"', 'name="Other"', 'Title'),
                ('ppt/slides/slide2.xml', 'rtl="1"', 'rtl="0"', 'direction'),
                ('ppt/presentation.xml', 'cx="12192000"', 'cx="9144000"', 'size')):
            problems = check_layout(edited(good, part, lambda text: text.replace(old, new, 1)), LAYOUT)
            self.assertEqual(len(problems), 1, (word, problems))
            self.assertIn(word, problems[0])

    def test_no_place_of_the_file_is_told(self):
        moved = edited(presentation(LAYOUT), 'ppt/slides/slide1.xml',
                       lambda text: text.replace('x="838200"', 'x="424242"', 1).replace('rot="2700000"', 'rot="424242"'))
        self.assertEqual(check_layout(moved, LAYOUT), ['slide 1: Title moved', 'slide 1: Turned is turned'])

    def test_a_size_that_is_no_number_is_refused_without_a_word_of_it(self):
        for old, new in (('cx="12192000"', 'cx="SECRET"'), ('cy="6858000"', 'cy="SECRET"')):
            data = edited(presentation(LAYOUT), 'ppt/presentation.xml', lambda text: text.replace(old, new, 1))
            with self.assertRaises(Unreadable) as caught:
                check_layout(data, LAYOUT)
            self.assertNotIn('SECRET', str(caught.exception))

    def test_a_whole_turn_is_none(self):
        for turn in ('24300000', '-18900000', '2700001', '2699999'):
            same = edited(presentation(LAYOUT), 'ppt/slides/slide1.xml', lambda text: text.replace('rot="2700000"', f'rot="{turn}"'))
            self.assertEqual(check_layout(same, LAYOUT), [], turn)

    def test_every_way_to_point_to_a_slide(self):
        links = 'ppt/_rels/presentation.xml.rels'
        for target in ('/ppt/slides/slide1.xml', './slides/slide1.xml', '../ppt/slides/slide1.xml', 'slides/../slides/slide1.xml',
                       'slides/slide%31.xml'):
            same = edited(presentation(LAYOUT), links, lambda text: text.replace('"slides/slide1.xml"', f'"{target}"'))
            self.assertEqual(check_layout(same, LAYOUT), [], target)

    def test_a_rounding_step_is_no_move(self):
        moved = edited(presentation(LAYOUT), 'ppt/slides/slide1.xml', lambda text: text.replace('x="838200"', 'x="838201"', 1))
        self.assertEqual(check_layout(moved, LAYOUT), [])


class Groups(unittest.TestCase):
    """Worked out by hand. The group stands at 100, 200 with a size of 400 by 200, so its middle is at
    300, 300. Its child has half the size on the slide, 100 by 50, and its middle at 150, 225."""
    CHILD = '<a:off x="0" y="0"/><a:ext cx="200" cy="100"/>'

    def place(self, group, child='', inside='<a:chOff x="0" y="0"/><a:chExt cx="800" cy="400"/>', wrap='{}'):
        text = (f'<p:grpSp><p:grpSpPr><a:xfrm {group}><a:off x="100" y="200"/><a:ext cx="400" cy="200"/>{inside}</a:xfrm></p:grpSpPr>'
                f'<p:sp><p:nvSpPr><p:cNvPr id="2" name="x"/></p:nvSpPr><p:spPr><a:xfrm {child}>{self.CHILD}</a:xfrm></p:spPr></p:sp></p:grpSp>')
        tree = ET.fromstring(f'<p:sld xmlns:p="{P}" xmlns:a="{A}"><p:cSld><p:spTree>{wrap.format(text)}</p:spTree></p:cSld></p:sld>')
        at, size, turn, mirrored = places(tree)['x']
        return [round(v, 6) for v in at], [round(v, 6) for v in size], turn, mirrored

    def test_a_group_that_is_turned_or_mirrored_takes_its_children_along(self):
        half, right = 10800000, 5400000
        for group, child, expected in (
                ('', '', ([100, 200], [100, 50], 0, False)),
                (f'rot="{right}"', '', ([325, 125], [100, 50], right, False)),
                (f'rot="{right}"', f'rot="{right}"', ([325, 125], [100, 50], half, False)),
                ('flipH="1"', '', ([400, 200], [100, 50], 0, True)),
                ('flipH="1"', 'rot="1800000"', ([400, 200], [100, 50], 21600000-1800000, True)),
                ('flipH="1"', 'flipH="true"', ([400, 200], [100, 50], 0, False)),
                ('flipV="1"', '', ([100, 350], [100, 50], half, True)),
                ('flipH="1" flipV="1"', '', ([400, 350], [100, 50], half, False)),
                (f'rot="{right}" flipH="1"', '', ([325, 425], [100, 50], right, True))):
            self.assertEqual(self.place(group, child), expected, (group, child))

    def test_a_scale_follows_the_sides_of_the_shape(self):
        # Half as wide and just as high. A child on its side keeps its length and gets half as thick.
        inside = '<a:chOff x="0" y="0"/><a:chExt cx="800" cy="200"/>'
        self.assertEqual(self.place('', 'rot="5400000"', inside), ([50, 225], [200, 50], 5400000, False))

    def test_a_group_in_a_group(self):
        # The outer one is turned by half around 500, 500, and is twice as large as what is in it.
        outer = ('<p:grpSp><p:grpSpPr><a:xfrm rot="10800000"><a:off x="0" y="0"/><a:ext cx="1000" cy="1000"/><a:chOff x="0" y="0"/>'
                 '<a:chExt cx="500" cy="500"/></a:xfrm></p:grpSpPr>{}</p:grpSp>')
        self.assertEqual(self.place('rot="5400000"', wrap=outer), ([150, 650], [200, 100], 16200000, False))


if __name__ == '__main__':
    unittest.main()
