#!/usr/bin/env python3
"""Fail unless every 64-bit native library can be loaded on a 16 KiB page device.

    check_elf_alignment.py libmaktab_mobile.so ...
    check_elf_alignment.py --expect libmaktab_mobile.so --expect libjnidispatch.so app.apk

An APK is checked as it will be installed: each library must be stored uncompressed, and the
expected ones must be there for every ABI that the package ships.
"""

import argparse
import pathlib
import subprocess
import sys
import tempfile
import zipfile

PAGE = 0x4000
# 32-bit Android always runs with 4 KiB pages, so these are reported and not enforced.
WIDE_ABIS = {"arm64-v8a", "x86_64"}


def loads(path):
    """The (offset, address, alignment) of each LOAD segment, and whether the file is 64-bit."""
    text = subprocess.check_output(["readelf", "-hlW", str(path)], text=True)
    wide = "ELF64" in text
    found = []
    for line in text.splitlines():
        parts = line.split()
        if parts and parts[0] == "LOAD":
            found.append((int(parts[1], 16), int(parts[2], 16), int(parts[-1], 16)))
    return wide, found


def check(path, name):
    wide, segments = loads(path)
    if not segments:
        return [f"{name}: no LOAD segments"]
    smallest = min(align for _, _, align in segments)
    print(f"{name}: {len(segments)} LOAD segments, alignment {smallest:#x}")
    if not wide:
        return []
    return [
        f"{name}: segment at {offset:#x} is aligned to {align:#x}"
        for offset, address, align in segments
        if align < PAGE or align % PAGE or (offset - address) % PAGE
    ]


def check_apk(apk, expected):
    problems = []
    with zipfile.ZipFile(apk) as package, tempfile.TemporaryDirectory() as folder:
        libraries = {}
        for entry in package.infolist():
            parts = entry.filename.split("/")
            if len(parts) == 3 and parts[0] == "lib" and parts[2].endswith(".so"):
                libraries.setdefault(parts[1], {})[parts[2]] = entry
        if not WIDE_ABIS <= libraries.keys():
            problems.append(f"{apk}: ABIs are {sorted(libraries)}")
        for abi, entries in sorted(libraries.items()):
            for name in expected:
                if name not in entries:
                    problems.append(f"lib/{abi}/{name} is missing")
            for name, entry in sorted(entries.items()):
                if entry.compress_type != zipfile.ZIP_STORED:
                    problems.append(f"{entry.filename} is compressed")
                copy = pathlib.Path(folder, abi)
                copy.mkdir(exist_ok=True)
                copy = copy / name
                copy.write_bytes(package.read(entry))
                problems += check(copy, entry.filename)
    return problems


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--expect", action="append", default=[])
    parser.add_argument("files", nargs="+")
    options = parser.parse_args()
    problems = []
    for name in options.files:
        if name.endswith(".apk"):
            problems += check_apk(name, options.expect)
        else:
            problems += check(name, name)
    for problem in problems:
        print(f"::error::{problem}")
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
