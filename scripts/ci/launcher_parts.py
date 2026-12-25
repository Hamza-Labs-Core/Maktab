#!/usr/bin/env python3
"""What the WebAssembly file of the web launcher consists of, as a table.

    python3 scripts/ci/launcher_parts.py <file with a name section>

Bytes "compressed" are the share of a part in the compressed code or data. Compression works on
all of it together, so a part that goes saves about that much, not exactly.
"""
import collections
import gzip
import re
import sys
from pathlib import Path


def number(data: bytes, at: int) -> tuple[int, int]:
    value = shift = 0
    while True:
        byte = data[at]
        at += 1
        value |= (byte & 127) << shift
        shift += 7
        if byte < 128:
            return value, at


def sections(data: bytes) -> dict[str, bytes]:
    names = {1: "types", 2: "imports", 3: "functions", 4: "tables", 5: "memory", 6: "globals", 7: "exports",
             8: "start", 9: "elements", 10: "code", 11: "data", 12: "data count"}
    found, at = {}, 8
    while at < len(data):
        kind, (size, start) = data[at], number(data, at + 1)
        body = data[start:start + size]
        if kind == 0:
            length, begin = number(body, 0)
            found["custom " + body[begin:begin + length].decode()] = body[begin + length:]
        else:
            found[names.get(kind, str(kind))] = body
        at = start + size
    return found


def names_of(body: bytes) -> dict[int, str]:
    found, at = {}, 0
    while at < len(body):
        kind, (size, start) = body[at], number(body, at + 1)
        if kind == 1:
            count, pos = number(body, start)
            for _ in range(count):
                index, pos = number(body, pos)
                length, pos = number(body, pos)
                found[index] = body[pos:pos + length].decode(errors="replace")
                pos += length
        at = start + size
    return found


def imported(body: bytes) -> int:
    count, at = number(body, 0)
    functions = 0
    for _ in range(count):
        for _ in range(2):
            length, at = number(body, at)
            at += length
        kind = body[at]
        at += 1
        if kind == 0:
            functions += 1
            _, at = number(body, at)
        elif kind == 3:
            at += 2
        else:
            at += kind == 1
            flags, at = number(body, at)
            for _ in range(1 + (flags & 1)):
                _, at = number(body, at)
    return functions


def main(path: str) -> None:
    parts = sections(Path(path).read_bytes())
    names = names_of(parts.get("custom name", b""))
    code = parts["code"]
    count, at = number(code, 0)
    first, groups, whole = imported(parts.get("imports", b"\0")), collections.Counter(), collections.Counter()
    largest = []
    for index in range(first, first + count):
        size, start = number(code, at)
        name = names.get(index, "?")
        crate = re.search(r"[A-Za-z_][A-Za-z0-9_]*(?=(\[[0-9a-f]+\])?::)", name)
        module = re.search(r"maktab_web(?:\[[0-9a-f]+\])?::(\w+)", name)
        whole[crate[0] if crate else "?"] += size
        groups[f"maktab_web::{module[1]}" if module else crate[0] if crate else "?"] += size
        largest.append((size, name))
        at = start + size
    print("| Section | Bytes | Compressed alone |\n|---|---:|---:|")
    for name, body in parts.items():
        if name != "custom name":
            print(f"| {name} | {len(body):,} | {len(gzip.compress(body, 9)):,} |")
    ratio = len(gzip.compress(code, 9)) / len(code)
    for title, counter in [("Code by what it is for (a crate, or the part of the shell that its types name)", groups),
                           ("Code by the crate it is written in", whole)]:
        print(f"\n| {title} | Bytes | Compressed, about |\n|---|---:|---:|")
        for name, size in counter.most_common(45):
            print(f"| {name} | {size:,} | {size * ratio:,.0f} |")
    print("\n| Largest functions | Bytes |\n|---|---:|")
    for size, name in sorted(largest, reverse=True)[:60]:
        print(f"| {name[:150].replace('|', '/')} | {size:,} |")


if __name__ == "__main__":
    main(*sys.argv[1:])
