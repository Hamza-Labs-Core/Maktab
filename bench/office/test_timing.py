"""Run with the locked environment. No desktop process is launched."""
import os
import unittest

os.environ.setdefault('GITHUB_REPOSITORY', 'local')
os.environ.setdefault('GITHUB_RUN_ID', '0')
from unittest.mock import patch, Mock
from pathlib import Path

from PIL import Image

from timing import colors, commands, shown, window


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
        self.assertTrue(shown(im, 'Nosos', 'docx'))

    @patch.dict(commands, Nosos=['mock'])
    @patch('timing.sp.run')
    @patch('timing.sp.Popen')
    @patch('timing.ImageGrab.grab')
    @patch('timing.psutil.Process')
    @patch('timing.time.sleep')
    @patch('PIL.Image.Image.save')
    def test_invalid_launch(self, save, delay, process, grab, launch, close):
        blank = Image.new('RGB', (1600, 1200))
        valid = document()
        valid.paste('black', (600, 500, 820, 504))
        process.return_value.children.return_value = []
        for early, exit_code, settled in [(1, 1, valid), (None, -11, valid), (None, 0, blank)]:
            launch.return_value = Mock(pid=42, poll=Mock(return_value=early),
                                       wait=Mock(return_value=exit_code))
            grab.side_effect = [blank, valid, settled]
            with self.assertRaises(RuntimeError):
                window('Nosos', Path('small.docx'), 0)


if __name__ == '__main__':
    unittest.main()
