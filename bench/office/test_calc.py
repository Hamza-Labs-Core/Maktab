"""The reference values of formulas and layouts, and the checks that use them."""
import datetime
import io
import json
import math
import re
import statistics
import unittest
import zipfile
from pathlib import Path

from calc import check_formulas, check_layout, presentation, read_cells, workbook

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

    def test_a_rounding_step_is_no_move(self):
        moved = edited(presentation(LAYOUT), 'ppt/slides/slide1.xml', lambda text: text.replace('x="838200"', 'x="838201"', 1))
        self.assertEqual(check_layout(moved, LAYOUT), [])


if __name__ == '__main__':
    unittest.main()
