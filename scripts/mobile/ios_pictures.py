"""Give the pictures that `xcresulttool export attachments` wrote the names from the tests.

ios_pictures.py <folder>
"""

import json
import re
import sys
from pathlib import Path


def rename(folder: Path) -> list[str]:
    manifest = folder / "manifest.json"
    names = []
    for test in json.loads(manifest.read_text(encoding="utf-8")):
        for attachment in test["attachments"]:
            file = folder / attachment["exportedFileName"]
            # "home-en_0_3F2A….png"
            name = re.match(r"([a-z-]+)_\d+_", attachment["suggestedHumanReadableName"])
            if name and file.exists():
                target = folder / f"{name[1]}{file.suffix}"
                file.replace(target)
                names.append(target.name)
    return sorted(names)


if __name__ == "__main__":
    print("\n".join(rename(Path(sys.argv[1]))))
