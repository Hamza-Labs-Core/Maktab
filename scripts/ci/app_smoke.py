"""Linux CI. Build first, then measure each executable in its own process."""
import argparse
import json
import os
from pathlib import Path
import re
import shlex
import subprocess
import sys
import tempfile
import time

from app_metrics import GateFailure, MIB, MOBILE_LIMIT, heading, measurement

# Host regression budgets for small fixtures. The Slint window has an additional
# software framebuffer and font caches. The phone limit is the product contract.
HUB_LIMIT = 256
AGENT_LIMIT = 180


def executable(messages, name, kind):
    products = [item["executable"] for item in messages
                if item.get("reason") == "compiler-artifact" and item.get("executable")
                and item["target"]["name"] == name and kind in item["target"]["kind"]]
    if len(products) != 1:
        raise GateFailure("missing or ambiguous executable for " + name)
    return Path(products[0])


def build(profile, *args):
    flags = {"debug": ["--profile", "dev"], "release": ["--release"],
             "mobile-release": ["--profile", "mobile-release"]}
    result = subprocess.run(["cargo", *args, *flags[profile], "--message-format=json-render-diagnostics"],
                            stdout=subprocess.PIPE, check=True)
    return [json.loads(line) for line in result.stdout.splitlines()]


def poll_app(child):
    # Popen.poll() would reap the process and discard its peak RSS.
    pid, status, usage = os.wait4(child.pid, os.WNOHANG)
    if pid:
        child.returncode = os.waitstatus_to_exitcode(status)
        return usage


def launch(args, data=b"", *, timeout=90, wm=None):
    # Use files so a full pipe cannot deadlock a busy app. wait4 returns the high
    # water mark of this PID, independent of Cargo, Xvfb and earlier children.
    with tempfile.TemporaryFile() as source, tempfile.TemporaryFile() as out, tempfile.TemporaryFile() as err:
        source.write(data)
        source.seek(0)
        child = subprocess.Popen(args, stdin=source, stdout=out, stderr=err)
        try:
            if wm is not None:
                close_hub(child, wm)
            deadline = time.monotonic() + timeout
            while True:
                usage = poll_app(child)
                if child.returncode:
                    raise GateFailure(f"app exit code {child.returncode} (negative means signal)")
                if wm is not None:
                    check_openbox(wm)
                if usage is not None:
                    break
                if time.monotonic() >= deadline:
                    raise GateFailure("app timed out")
                time.sleep(0.05)
        finally:
            if child.returncode is None:
                child.kill()
                child.wait()
        err.seek(0)
        if re.search(rb"panicked at|fatal runtime error|a document could not be processed", err.read()):
            raise GateFailure("panic in app process")
        out.seek(0)
        return out.read(), usage.ru_maxrss * 1024


def test_result(output):
    if not re.search(rb"test result: ok\. [1-9]\d* passed; 0 failed;", output):
        raise GateFailure("no completed smoke tests")


def fixtures():
    paragraph = {"engine": "nosos", "paragraphs": [{"text": "تقرير"}]}
    grid = {"engine": "jadawel", "sheets": [{"name": "Data", "cells": [
        [0, 0, {"type": "text", "value": "Item"}], [0, 1, {"type": "text", "value": "Count"}],
        [1, 0, {"type": "text", "value": "A"}], [1, 1, {"type": "number", "value": 3}]]}]}
    deck = {"engine": "shara2e7", "slides": [{"layout": "title_only", "title": "Plan"}]}
    drawing = {"engine": "rosoom", "pages": [{"name": "Page", "width": 640, "height": 480,
               "nodes": [{"kind": "rectangle", "x": 40, "y": 40, "width": 160, "height": 60, "label": "Start"}]}]}
    pdf = {"engine": "wathaeq", "pages": [{"width_pt": 595, "height_pt": 842,
           "annotations": [{"kind": "note", "bbox": [50, 50, 70, 70], "contents": "Review"}]}]}
    return {ext: seed for seed, extensions in [
        (paragraph, "docx odt md txt"), (grid, "xlsx ods csv tsv"), (deck, "pptx odp"),
        (drawing, "drawio odg fodg svg"), (pdf, "pdf xfdf")] for ext in extensions.split()}


def check_mcp(output, count):
    replies = [json.loads(line) for line in output.splitlines()]
    if len(replies) != count + 1:
        raise GateFailure("missing or extra MCP replies")
    hello = replies[0]
    if hello.get("id") != 0 or hello.get("result", {}).get("serverInfo", {}).get("name") != "maktab-agent":
        raise GateFailure("MCP initialization failed")
    for index, reply in enumerate(replies[1:], 1):
        result = reply.get("result", {})
        if reply.get("id") != index or result.get("isError") is not False:
            raise GateFailure(f"MCP call {index} failed")
        content = json.loads(result["content"][0]["text"])
        if not (content.get("data") or content.get("document_id")):
            raise GateFailure("empty MCP reply")


def agent_smoke(binary, mode):
    calls = []
    with tempfile.TemporaryDirectory() as folder:
        grant = ["--root", folder, "--mode", "edit", "--allow-create"]
        for ext, seed in fixtures().items():
            try:
                output, peak = launch([binary, "create", *grant, "--format", ext, "--title", "Sample", "--seed", "-"],
                                      json.dumps(seed).encode())
                document = json.loads(output)["document_id"]
                if not document or not (Path(folder) / ("Sample." + ext)).stat().st_size:
                    raise GateFailure("no persisted document")
                measurement(mode, "Agent CLI " + ext, peak, AGENT_LIMIT, MIB)
            except GateFailure as error:
                raise GateFailure(f"CLI {ext} failed ({error})") from None
            # A different workspace never inherits the CLI's plain-text grant.
            name, arguments = "read_outline", {"document_id": document}
            if ext == "txt":
                name = "create_document"
                arguments = {"title": "Note", "format": ext, "seed": seed}
            calls.append(json.dumps({"jsonrpc": "2.0", "id": len(calls) + 1, "method": "tools/call",
                                     "params": {"name": name, "arguments": arguments}}))
        hello = json.dumps({"jsonrpc": "2.0", "id": 0, "method": "initialize",
                            "params": {"protocolVersion": "2025-03-26", "capabilities": {},
                                       "clientInfo": {"name": "ci", "version": "1"}}})
        ready = json.dumps({"jsonrpc": "2.0", "method": "notifications/initialized"})
        data = "\n".join([hello, ready, *calls, ""]).encode()
        output, peak = launch([binary, "mcp", *grant], data)
        check_mcp(output, len(calls))
        measurement(mode, "Agent MCP", peak, AGENT_LIMIT, MIB)


def check_openbox(wm):
    code = wm.poll()
    if code is not None:
        raise GateFailure(f"Openbox exited (code {code}, negative means signal)")


def check_hub(child, wm):
    if poll_app(child) is not None:
        raise GateFailure(f"desktop Hub exited before close (code {child.returncode}, negative means signal)")
    check_openbox(wm)


def wmctrl(action, *args, timeout=5):
    try:
        result = subprocess.run(["wmctrl", *args], capture_output=True, timeout=timeout)
    except subprocess.TimeoutExpired:
        raise GateFailure(f"wmctrl {action} timed out") from None
    except OSError:
        raise GateFailure(f"could not run wmctrl for {action}") from None
    if result.returncode:
        raise GateFailure(f"wmctrl {action} failed (code {result.returncode})")
    return result.stdout


def close_hub(child, wm):
    # Require a mapped window owned by the launched Hub. Ask the window manager
    # for a normal close so teardown crashes and a stuck event loop fail the gate.
    owner = str(child.pid).encode()
    deadline = time.monotonic() + 30
    while True:
        check_hub(child, wm)
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise GateFailure("desktop Hub still running but no window mapped for its PID")
        try:
            listing = wmctrl("window enumeration", "-lp", timeout=min(5, remaining))
        finally:
            # Prefer the process status if the Hub or WM died during enumeration.
            check_hub(child, wm)
        for row in listing.splitlines():
            fields = row.split(None, 3)
            if len(fields) < 3 or not re.fullmatch(rb"0x[0-9a-fA-F]+", fields[0]) or not fields[2].isdigit():
                raise GateFailure("invalid wmctrl window enumeration")
            if fields[2] == owner:
                time.sleep(1)
                check_hub(child, wm)
                try:
                    wmctrl("window close", "-ic", fields[0].decode("ascii"))
                except GateFailure:
                    check_hub(child, wm)
                    raise
                return
        time.sleep(max(0, min(0.2, deadline - time.monotonic())))


def desktop_smoke(binary, mode):
    with tempfile.TemporaryDirectory() as folder:
        ready = Path(folder) / "display-ready"
        command = ["openbox", "--sm-disable", "--startup", shlex.join(["touch", str(ready)])]
        with subprocess.Popen(command, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL) as wm:
            try:
                for _ in range(100):
                    check_openbox(wm)
                    if ready.is_file():
                        break
                    time.sleep(0.1)
                else:
                    check_openbox(wm)
                    raise GateFailure("Openbox startup timed out")
                _, peak = launch([binary], wm=wm, timeout=30)
                measurement(mode, "Desktop Hub", peak, HUB_LIMIT, MIB)
            finally:
                wm.terminate()
                try:
                    wm.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    wm.kill()


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("profile", choices=["debug", "release", "mobile-release"])
    parser.add_argument("--core-only", action="store_true")
    options = parser.parse_args()
    profile = options.profile
    mode = {"debug": "Debug", "release": "Release", "mobile-release": "Mobile Release"}[profile]
    os.environ["MAKTAB_SMOKE_PROFILE"] = profile
    heading("Linux app memory", "Peak RSS", "Process")
    jobs = [("maktab-mobile-core", "app_smoke", [], "Mobile core", MOBILE_LIMIT)]
    if not options.core_only:
        jobs.append(("maktab-desktop", "ipc", ["--features", "cloud"], "Desktop IPC", HUB_LIMIT))
    for package, test, flags, label, limit in jobs:
        built = build(profile, "test", "--no-run", "-p", package, "--test", test, *flags)
        output, peak = launch([executable(built, test, "test"), "--test-threads=1"], timeout=240)
        test_result(output)
        measurement(mode, label, peak, limit, MIB)
    if not options.core_only:
        apps = build(profile, "build", "-p", "maktab-agent", "-p", "maktab-desktop-hub")
        agent_smoke(executable(apps, "maktab-agent", "bin"), mode)
        desktop_smoke(executable(apps, "maktab-desktop-hub", "bin"), mode)


if __name__ == "__main__":
    try:
        main()
    except GateFailure as error:
        sys.exit(str(error))
    except (OSError, subprocess.SubprocessError, ValueError, KeyError, IndexError):
        sys.exit("Could not launch the app or validate its response")
