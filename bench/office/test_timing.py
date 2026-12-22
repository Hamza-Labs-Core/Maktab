"""Run with the locked environment. No desktop process is launched."""
import os
import unittest

os.environ.setdefault('GITHUB_REPOSITORY', 'local')
os.environ.setdefault('GITHUB_RUN_ID', '0')
from unittest.mock import patch, Mock
from pathlib import Path

from PIL import Image, ImageDraw

from capture import Client, Display, selected
from timing import bounds, mask, colors, commands, shown, window, deadline


def document():
    frame = Image.new('RGB', (1600, 1200), 'white')
    for i, color in enumerate(colors):
        x = 600 + i*120
        frame.paste(color, (x, 400, x+120, 464))
    return frame


class TimingTests(unittest.TestCase):
    def test_rails(self):
        for app in ('Wathaeq', 'Shara2e7', 'DesktopEditors'):
            with Image.open(f'testdata/{app}.png') as frame:
                self.assertFalse(shown(frame, app, 'pdf' if app == 'Wathaeq' else 'pptx'))

    def test_grid(self):
        with Image.open('testdata/Jadawel.png') as frame:
            self.assertTrue(shown(frame, 'Jadawel', 'xlsx'))

    def test_layout_change(self):
        for ext in ('pptx', 'xlsx'):
            with Image.open(f'testdata/settled-{ext}.png') as frame:
                self.assertTrue(shown(frame, 'LibreOffice', ext))

    def test_warning(self):
        with Image.open('results/stress/Nosos-very-large.png') as frame:
            self.assertFalse(shown(frame, 'Nosos', 'docx'))

    def test_geometry(self):
        im = Image.new('RGB', (1600, 1200), 'white')
        for i, color in enumerate(colors):
            x = 550+i*150
            y = 400+i*100
            im.paste(color, (x, y, x+80, y+80))
        self.assertFalse(shown(im, 'Nosos', 'docx'))
        im = document()
        self.assertFalse(shown(im, 'Nosos', 'docx'))
        im.paste('black', (600, 500, 820, 504))
        self.assertFalse(shown(im, 'Nosos', 'docx'))
        with Image.open('results/frames/docx/Nosos-small-0.png') as frame:
            self.assertTrue(shown(frame, 'Nosos', 'docx'))
            toolbar = Image.new('RGB', frame.size, 'white')
            toolbar.paste(frame.crop((500, 430, 1100, 800)), (500, 225))
            self.assertFalse(shown(toolbar, 'Nosos', 'docx'))

    def test_ownership(self):
        doc = Client(3, 42, (10, 10, 800, 600))
        warning = Client(4, 42, (40, 40, 200, 100))
        self.assertIsNone(selected([doc], 3, {77}, []))
        self.assertIsNone(selected([doc, warning], 3, {42}, []))
        self.assertIsNone(selected([doc], 3, {42}, [(99, warning.rect)]))
        self.assertEqual(selected([doc], 3, {41, 42}, []), doc)
        with Image.open('results/frames/docx/DesktopEditors-small-0.png') as frame:
            self.assertFalse(shown(frame, 'Nosos', 'docx'))

    def test_glyphs_required(self):
        # Start from actual frames, preserving the marker, background and rules.
        for app, ext in bounds:
            with self.subTest(app=app, ext=ext):
                path = Path('results/frames') / ext / f'{app}-very-large-0.png'
                with Image.open(path) as source:
                    frame = source.convert('RGB')
                self.assertTrue(shown(frame, app, ext))
                area = bounds[app, ext]
                page = frame.crop(area)
                l, t, r, b = mask(page, (208, 33, 122)).getbbox()
                if ext == 'drawio':
                    # Erase just the labels in the second row, retaining node borders.
                    for n in range(4):
                        x = l + 60 + 140*n
                        page.paste('#dddddd', (x-22, t+102, x+22, t+142))
                else:
                    box = (0, 0, page.width, t) if ext == 'pptx' else (
                        0, b, page.width, page.height)
                    dark = page.crop(box).convert('L').point([255 if v < 170 else 0 for v in range(256)])
                    page.paste('white', box, dark)
                frame.paste(page, area)
                self.assertFalse(shown(frame, app, ext))

    def test_empty_grid(self):
        for app in ('Jadawel', 'LibreOffice', 'DesktopEditors'):
            with self.subTest(app=app):
                with Image.open(f'results/frames/xlsx/{app}-very-large-0.png') as source:
                    frame = source.convert('RGB')
                area = bounds[app, 'xlsx']
                page = frame.crop(area)
                l, _, r, b = mask(page, (208, 33, 122)).getbbox()
                page.paste('white', (0, b, page.width, page.height))
                grid = ImageDraw.Draw(page)
                for x in range(l, page.width, r-l):
                    grid.line((x, b, x, page.height), fill='black')
                for y in range(b, page.height, 20):
                    grid.line((0, y, page.width, y), fill='black')
                frame.paste(page, area)
                self.assertFalse(shown(frame, app, 'xlsx'))

    def test_cli_glyphs_required(self):
        for app in ('MuPDF', 'Poppler', 'Wathaeq'):
            with self.subTest(app=app):
                with Image.open(f'results/frames/pdf/{app}-very-large-page-0.png') as source:
                    frame = source.convert('RGB')
                self.assertTrue(shown(frame))
                frame.paste('white', (0, 135, frame.width, frame.height))
                self.assertFalse(shown(frame))

    @patch('capture.psutil.Process')
    @patch('capture.time.perf_counter')
    def test_pixel_read_excluded(self, clock, process):
        events = []
        def stamp():
            events.append('stamp')
            return len(events)

        display = Display.__new__(Display)
        display.errors = ()
        display.root = Mock(id=1)
        display.root.query_tree.return_value.children = []
        display.X = Mock()
        display.d = Mock()
        display.d.grab_server.side_effect = lambda: events.append('grab')
        display.d.ungrab_server.side_effect = lambda: events.append('release')
        win = display.d.create_resource_object.return_value
        win.query_tree.return_value.parent = display.root
        display.prop = Mock(return_value=[3])
        display.pid = Mock(return_value=42)
        display.visible = Mock(return_value=(0, 0, 1, 1))
        process.return_value.pid = 42
        process.return_value.children.return_value = []
        clock.side_effect = stamp
        win.get_image.side_effect = lambda *args: events.append('pixels') or Mock(data=bytes(4))
        start, _, _, end = display.capture(Mock(pid=42))
        self.assertEqual(events, ['grab', 'stamp', 'pixels', 'stamp', 'release'])
        self.assertEqual((start, end), (2, 4))

    @patch('timing.time.sleep')
    @patch('timing.display')
    @patch('timing.welcome', return_value=False)
    @patch('timing.time.perf_counter', side_effect=[7, 7, 7, 31])
    def test_late_onboarding(self, clock, welcome, display, delay):
        from timing import first_frame
        proc = Mock()
        proc.poll.return_value = None
        display.return_value.capture.return_value = (7, 1, Mock(), 7.01)
        with patch('timing.shown') as detect, self.assertRaises(RuntimeError):
            first_frame(proc, 'LibreOffice', 'pptx', 0, True)
        detect.assert_not_called()

    def test_deadlines(self):
        self.assertAlmostEqual(deadline(1, 1.001), 1.05)
        self.assertAlmostEqual(deadline(1, 1.039), 1.05)
        self.assertAlmostEqual(deadline(1, 1.127), 1.15)

    @patch.dict(commands, Nosos=['mock'])
    @patch('timing.sp.run')
    @patch('timing.sp.Popen')
    @patch('timing.display')
    @patch('timing.first_frame')
    @patch('timing.psutil.Process')
    @patch('timing.time.sleep')
    @patch('PIL.Image.Image.save')
    def test_invalid_launch(self, save, delay, process, first, display, launch, close):
        blank = Image.new('RGB', (1600, 1200))
        valid = Image.open('results/frames/docx/Nosos-small-0.png')
        self.addCleanup(valid.close)
        first.return_value = (0, 42, valid, .01)
        process.return_value.children.return_value = []
        # A lost or obscured client returns no capture. A replacement XID
        # cannot substitute for the client that supplied the first content.
        for early, exit_code, capture in [
                (1, 1, (1, 42, valid)), (None, -11, (1, 42, valid)),
                (None, 0, (1, 42, blank)), (None, 0, None), (None, 0, (1, 77, valid))]:
            launch.return_value = Mock(pid=42, poll=Mock(return_value=early),
                                       wait=Mock(return_value=exit_code))
            display.return_value.capture.return_value = capture
            with self.assertRaises(RuntimeError):
                window('Nosos', Path('small.docx'), 0)


if __name__ == '__main__':
    unittest.main()
