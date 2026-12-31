"""Hold capabilities.json, which says what each app can do on the web, on phones and on the desktop,
to the sources that decide it.

    capabilities.py     prints what does not agree, and fails if anything does

The web and the phones build the same engine crates, so a file means the same on both. The desktop
apps are released on their own: here it only counts that each one is released for every system and
that the hub can start it. Whether the web is behind a desktop release is told by engines.py.
Commits and versions are not in the manifest, so nothing has to be moved along with them.
"""
import json
import re
import sys
import tomllib
from pathlib import Path
from typing import NamedTuple

ROOT = Path(__file__).resolve().parents[2]
MANIFEST = Path(__file__).with_name("capabilities.json")
PLATFORMS = ("web", "mobile", "desktop")
SYSTEMS = {"windows", "macos", "linux"}
SOURCES = {
    "web": "crates/maktab-wasm/Cargo.toml",
    "mobile": "crates/maktab-mobile-core/Cargo.toml",
    "formats": "crates/maktab-protocol/src/web.rs",
    "mobile_exports": "crates/maktab-mobile-core/src/session.rs",
    "live_exports": "crates/maktab-web/js/live-files.mjs",
    "desktop": "crates/maktab-desktop-hub/src/launcher.rs",
    "downloads": "website/downloads.json",
}
OWNER = "https://github.com/Hamza-Labs-Core/"


def read() -> dict[str, str]:
    return {name: (ROOT / path).read_text(encoding="utf-8") for name, path in SOURCES.items()}


def between(text: str, start: str, end: str) -> str:
    """The part of a source that says one thing. Without it there is nothing to compare with."""
    if start not in text or end not in text.split(start, 1)[1]:
        raise LookupError(start)
    return text.split(start, 1)[1].split(end, 1)[0]


def engines(text: str) -> dict[str, dict[str, tuple[str, bool]]]:
    """For every app its crates, each with its commit and whether it is built with extra features."""
    found: dict[str, dict[str, tuple[str, bool]]] = {}
    for crate, spec in tomllib.loads(text)["dependencies"].items():
        if isinstance(spec, dict) and spec.get("git", "").startswith(OWNER) and "rev" in spec:
            app = spec["git"].removeprefix(OWNER).removesuffix(".git")
            plain = spec.get("default-features") is False and not spec.get("features")
            found.setdefault(app, {})[crate] = (spec["rev"], plain)
    return found


class Formats(NamedTuple):
    endings: dict[str, str]
    engine: dict[str, str]
    default: dict[str, str]


def formats(text: str) -> Formats:
    """The file ending of each `LocalFormat`, the engine that opens it, and the format in which each
    engine makes a new document."""
    default = dict(re.findall(r"Self::(\w+) => LocalFormat::(\w+)",
                              between(text, "pub const fn default_format(self) -> LocalFormat", "\n    }\n")))
    # WebEngine, in the same file, has a list of its own.
    text = text[text.index("impl LocalFormat {"):]
    listed = re.findall(r"Self::(\w+)", between(text, "pub const ALL: [Self;", "];"))
    endings = dict(re.findall(r'Self::(\w+) => "(\w+)"', between(text, "pub const fn extension(self)", "\n    }\n")))
    engine: dict[str, str] = {}
    for names, app in re.findall(r"((?:Self::\w+[\s|]*)+)=> WebEngine::(\w+)",
                                    between(text, "pub const fn engine(self) -> WebEngine", "\n    }\n")):
        engine.update(dict.fromkeys(re.findall(r"Self::(\w+)", names), app))
    if not set(listed) == endings.keys() == engine.keys() or not set(default.values()) <= endings.keys():
        raise LookupError("LocalFormat::ALL")
    return Formats(endings, engine, default)


def problems(manifest: dict, texts: dict[str, str]) -> list[str]:
    found: list[str] = []

    def differ(what: str, said, is_so):
        said, is_so = set(said), set(is_so)
        for name in sorted(said - is_so):
            found.append(f"{what}: {name} is in the manifest and not in the source")
        for name in sorted(is_so - said):
            found.append(f"{what}: {name} is in the source and not in the manifest")

    def step(source: str, check):
        try:
            check()
        except (LookupError, ValueError, TypeError, AttributeError) as e:
            found.append(f"{SOURCES[source]} cannot be read any more: {type(e).__name__}")

    apps = manifest["apps"]
    for name, app in apps.items():
        if set(app["platforms"]) != set(PLATFORMS):
            found.append(f"{name} is not on every platform")
    built: dict[str, dict] = {}

    def crates(platform: str):
        built[platform] = engines(texts[platform])
        differ(f"{platform} engines", apps, built[platform])
        for name, app in apps.items():
            own = built[platform].get(name, {})
            differ(f"{platform} crates of {name}", app["crates"], own)
            for crate, (_, plain) in own.items():
                if not plain:
                    found.append(f"{platform} builds {crate} with features that the other platforms do not have")
            if len({commit for commit, _ in own.values()}) > 1:
                found.append(f"{platform} builds {name} from more than one commit")

    for platform in ("web", "mobile"):
        step(platform, lambda platform=platform: crates(platform))
    if len(built) == 2:
        for name in apps:
            web, mobile = ({commit for commit, _ in built[p].get(name, {}).values()} for p in ("web", "mobile"))
            if len(web) == len(mobile) == 1 and web != mobile:
                found.append(f"{name} has another engine on the web than on phones")

    known: list[Formats] = []

    def of(name: str, names) -> list[str]:
        """The endings of those formats that this engine opens."""
        return [known[0].endings[n] for n in names if known[0].engine[n] == name]

    def kinds():
        known.append(formats(texts["formats"]))
        differ("engines", apps, known[0].engine.values())
        differ("engines with a format for new documents", apps, known[0].default)
        for name, app in apps.items():
            differ(f"formats of {name}", app["formats"], of(name, known[0].endings))
            if name in known[0].default and known[0].endings[known[0].default[name]] != app["native"]:
                found.append(f"{name} makes new documents as {known[0].endings[known[0].default[name]]} and not {app['native']}")
            if app["native"] not in app["formats"]:
                found.append(f"{name} cannot open its own format {app['native']}")

    step("formats", kinds)

    def mobile_exports():
        names = re.findall(r"\bF::(\w+),", between(texts["mobile_exports"], "fn export_choices(", ".into_iter()"))
        if not names:
            raise LookupError("export_choices")
        # Without the formats, the problem with them is already told.
        for name, app in apps.items() if known else ():
            differ(f"mobile exports of {name}", app["mobile_exports"], of(name, names))

    step("mobile_exports", mobile_exports)

    def live_exports():
        text = texts["live_exports"]
        lists = {app: re.findall(r'"(\w+)"', items)
                 for app, items in re.findall(r"(\w+):\[([^\]]*)\]", between(text, "export const formats={", "};"))}
        native = dict(re.findall(r'(\w+):"(\w+)"', between(text, "export const nativeFormats={", "};")))
        for what, engines_of in (("live exports", lists), ("live originals", native)):
            differ(f"engines with {what}", [name.lower() for name in apps], engines_of)
        for name, app in apps.items():
            differ(f"live exports of {name}", app["live_exports"], lists[name.lower()])
            if native[name.lower()] != app["shared_original"]:
                found.append(f"live original of {name}: {native[name.lower()]} and not {app['shared_original']}")

    step("live_exports", live_exports)
    step("desktop", lambda: differ("desktop hub", apps, re.findall(
        r"AppType::(\w+),", between(texts["desktop"], "pub const APPS: [AppType;", "];"))))

    def downloads():
        released = json.loads(texts["downloads"])["apps"]
        for name in apps:
            for system in sorted(SYSTEMS - released.get(name, {}).get("files", {}).keys()):
                found.append(f"{name} has no desktop release for {system}")

    step("downloads", downloads)
    return found


def main() -> int:
    found = problems(json.loads(MANIFEST.read_text(encoding="utf-8")), read())
    for problem in found:
        print(problem)
    return 1 if found else 0


if __name__ == "__main__":
    sys.exit(main())
