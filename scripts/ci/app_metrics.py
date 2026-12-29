"""Validate native process evidence and publish only allowlisted labels and numbers."""
import json
import os
from pathlib import Path
import re
import sys

MIB = 1024**2
MOBILE_LIMIT = 180
SAMPLES = ("docx", "xlsx", "pptx", "pdf", "drawio")
ANDROID_SAMPLES = ("Loom Yard", "Sales", "Tideline", "Agreement", "Contract approval")


class GateFailure(RuntimeError):
    pass


def memory(size, limit, low=0):
    if not low < size <= limit * MIB:
        raise GateFailure(f"memory outside ({low / MIB:g}, {limit}] MiB ({size} bytes)")


def summary(line):
    print(line)
    if output := os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(output, "a", encoding="utf-8") as stream:
            print(line, file=stream)


def heading(platform, metric, subject="Document"):
    summary(f"\n### {platform}\n")
    summary(f"| Build Mode | {subject} | {metric} (MiB) | Limit (MiB) |")
    summary("| --- | --- | ---: | ---: |")


def measurement(mode, label, size, limit=MOBILE_LIMIT, low=0):
    summary(f"| {mode} | {label} | {size / MIB:.2f} | {limit} |")
    memory(size, limit, low)


def android_pss(raw):
    section = raw.partition("App Summary")[2]
    totals = re.findall(r"^[ \t]*TOTAL(?: PSS)?:[ \t]*(\d+)(?=\s|$)", section, re.M)
    if len(totals) != 1:
        raise GateFailure("missing or ambiguous Android TOTAL PSS")
    return int(totals[0]) * 1024


def android_crashes(raw, captured):
    # Keep crash kinds for the artifact, never exception text, document data or stack frames.
    kinds = re.findall(r"FATAL EXCEPTION|Fatal signal|SIGSEGV|SIGABRT|ANR in dev\.hamzalabs\.maktab\b", raw)
    for kind in sorted(set(kinds)):
        print(kind, file=captured)
    if kinds:
        raise GateFailure("Android crash or ANR")


def reports(roots):
    found = {}
    for root in roots:
        for path in root.rglob("Maktab*"):
            if path.suffix in {".ips", ".crash"} and path.is_file():
                info = path.stat()
                found[str(path)] = [info.st_ino, info.st_mtime_ns, info.st_size]
    return found


def ios_measurements(folder):
    manifest = json.loads((folder / "manifest.json").read_text(encoding="utf-8"))
    found = {}
    for test in manifest:
        for attachment in test["attachments"]:
            name = attachment["suggestedHumanReadableName"]
            match = re.match(r"memory-([a-z]+)-(en|ar)-(\d+)(?:_|\.|$)", name)
            if not match:
                continue
            key = match[1], match[2]
            if key in found:
                raise GateFailure("duplicate simulator memory sample")
            found[key] = int(match[3])
    if set(found) != {(ext, lang) for ext in SAMPLES for lang in ("en", "ar")}:
        raise GateFailure("expected all five simulator documents in both languages")
    return found


def main(command, *args):
    if command == "android-crashes":
        android_crashes(sys.stdin.read(), sys.stdout)
    elif command == "android-pss":
        mode, label = args
        if label not in ANDROID_SAMPLES or mode not in ("Debug", "Release"):
            raise GateFailure("unexpected Android sample")
        if (mode, label) == ("Debug", ANDROID_SAMPLES[0]):
            heading("Android", "TOTAL PSS")
        measurement(mode, label, android_pss(sys.stdin.read()))
    elif command in ("ios-before", "ios-after"):
        snap, phone = args
        host = Path.home() / "Library"
        device = host / "Developer/CoreSimulator/Devices" / phone / "data/Library/Logs"
        current = reports([host / "Logs/DiagnosticReports", device / "CrashReporter",
                           device / "DiagnosticReports"])
        if command == "ios-before":
            Path(snap).write_text(json.dumps(current), encoding="utf-8")
        else:
            previous = json.loads(Path(snap).read_text(encoding="utf-8"))
            if any(previous.get(name) != stamp for name, stamp in current.items()):
                raise GateFailure("new simulator app or extension crash report")
    elif command == "ios-memory":
        mode, folder = args
        if mode not in ("Debug", "Release"):
            raise GateFailure("unexpected iOS build")
        heading("iOS Simulator", "Physical footprint")
        for (ext, lang), size in sorted(ios_measurements(Path(folder)).items()):
            measurement(mode, f"{ext} ({lang})", size)
    else:
        raise GateFailure("unknown measurement")


if __name__ == "__main__":
    try:
        main(*sys.argv[1:])
    except GateFailure as error:
        sys.exit(str(error))
