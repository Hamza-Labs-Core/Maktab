"""Compare extracted text with fixture lines in Unicode logical order."""
import json
from pathlib import Path
import sys
import unicodedata


def normalize(text):
    text = ''.join(c for c in text if unicodedata.category(c) != 'Cf')
    return ' '.join(unicodedata.normalize('NFC', text).split())


def compare(expected, actual):
    remaining = normalize(actual)
    matches = []
    for line in expected:
        before, found, after = remaining.partition(normalize(line))
        matches.append({'line': line, 'in_order': bool(found)})
        if found:
            remaining = after
    return matches


def review(root):
    expected = json.loads((root / 'expected.json').read_text(encoding='utf8'))['lines']
    results = {file.relative_to(root).as_posix(): compare(expected, file.read_text(encoding='utf8'))
               for file in sorted(root.rglob('*copy.txt'))}
    if len(results) != 5:
        raise ValueError('Expected four Writer/Calc/Impress exports and Wathaeq text')
    (root / 'copy-order.json').write_text(
        json.dumps(results, ensure_ascii=False, indent=2) + '\n', encoding='utf8')


if __name__ == '__main__':
    review(Path(sys.argv[1]))
