"""Render per-app manifests in a fresh, verified payload staging directory."""
import argparse
import os
from pathlib import Path
import plistlib
import re
import xml.etree.ElementTree as ET
from xml.sax.saxutils import escape

ROOT = Path(__file__).parent
APPS = {
    "jadawel": ("Jadawel", "جداول", "xlsx", "org.openxmlformats.spreadsheetml.sheet", "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"),
    "wathaeq": ("Wathaeq", "وثائق", "pdf", "com.adobe.pdf", "application/pdf"),
    "nosos": ("Nosos", "نصوص", "docx", "org.openxmlformats.wordprocessingml.document", "application/vnd.openxmlformats-officedocument.wordprocessingml.document"),
    "shara2e7": ("Shara2e7", "شرائح", "pptx", "org.openxmlformats.presentationml.presentation", "application/vnd.openxmlformats-officedocument.presentationml.presentation"),
    "rosoom": ("Rosoom", "رسوم", "svg", "public.svg-image", "image/svg+xml"),
    "maktab-desktop-hub": ("Maktab Hub", "مكتب", "", "", ""),
}


def configure(app, dest, version, handler, platform):
    name, arabic, ext, uti, mime = APPS[app]
    if handler and not ext:
        raise ValueError("Hub cannot own document activation")
    if not re.fullmatch(r"\d+\.\d+\.\d+\.\d+", version) or max(map(int, version.split("."))) > 65535:
        raise ValueError("Invalid package version")
    values = dict(APP=app, NAME=name, AR=arabic, VERSION=version, EXTENSIONS="")
    dest.mkdir(parents=True, exist_ok=True)

    def write(template, filename):
        data = (ROOT / platform / template).read_text(encoding="utf8")
        for key, value in values.items():
            data = data.replace(f"@{key}@", value)
        if re.search(r"@[A-Z_]+@", data):
            raise ValueError("Incomplete package identity")
        (dest / filename).write_text(data, encoding="utf8")
        return data

    if platform == "windows":
        values["PUBLISHER"] = escape(os.environ["MSIX_PUBLISHER"], {'"': "&quot;"})
        if ext:
            protocol = '<uap:Extension Category="windows.protocol"><uap:Protocol Name="maktab"/></uap:Extension>' if handler else ""
            values["EXTENSIONS"] = f"""<Extensions><uap:Extension Category="windows.fileTypeAssociation">
<uap:FileTypeAssociation Name="{app}"><uap:SupportedFileTypes><uap:FileType>.{ext}</uap:FileType></uap:SupportedFileTypes></uap:FileTypeAssociation>
</uap:Extension>{protocol}</Extensions>"""
        ET.fromstring(write("AppxManifest.xml", "AppxManifest.xml"))
    elif platform == "macos":
        values["VERSION"], values["BUILD"] = version.rsplit(".", 1)
        for key in ("TEAM", "PUBLIC_KEY", "FEED"):
            values[key] = escape(os.environ["MAKTAB_" + key])
        if ext:
            values["EXTENSIONS"] = f"""<key>CFBundleDocumentTypes</key><array><dict>
<key>CFBundleTypeRole</key><string>Editor</string><key>LSHandlerRank</key><string>Alternate</string>
<key>LSItemContentTypes</key><array><string>{uti}</string></array></dict></array>"""
        if handler:
            values["EXTENSIONS"] += "<key>CFBundleURLTypes</key><array><dict><key>CFBundleURLSchemes</key><array><string>maktab</string></array></dict></array>"
        plistlib.loads(write("Info.plist", "Info.plist").encode())
        plistlib.loads(write("Maktab.entitlements", "Maktab.entitlements").encode())
    else:
        values["ARGS"] = " --open-one %f" if ext else ""
        values["MIME"] = f"MimeType={mime};" if ext else ""
        if handler:
            write("maktab.desktop", f"dev.hamzalabs.{app}.desktop")
            values.update(ARGS=" --open-ref %u", MIME="MimeType=x-scheme-handler/maktab;")
            write("maktab.desktop", f"dev.hamzalabs.{app}.protocol.desktop")
        else:
            write("maktab.desktop", f"dev.hamzalabs.{app}.desktop")
        manifest = write("maktab.yml", "maktab.yml")
        if handler:
            entry = f"dev.hamzalabs.{app}.protocol.desktop"
            manifest = manifest.replace("    sources:", f"      - install -Dm644 {entry} /app/share/applications/{entry}\n    sources:")
            (dest / "maktab.yml").write_text(manifest + f"      - type: file\n        path: {entry}\n", encoding="utf8")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("app", choices=APPS)
    parser.add_argument("dest", type=Path)
    parser.add_argument("version")
    parser.add_argument("platform", choices=["windows", "macos", "linux"])
    parser.add_argument("--handler", action="store_true")
    args = parser.parse_args()
    configure(args.app, args.dest, args.version, args.handler, args.platform)
