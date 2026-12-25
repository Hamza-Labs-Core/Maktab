"""Prepare the sites for the "Publish website" workflow, with the newest releases.

    python scripts/site/publish.py            build, and name the sites that changed
    python scripts/site/publish.py --all      name every site
    python scripts/site/publish.py --keep-guides   take no new guide

The repository holds reviewed values. The live sites can be ahead of it, so each site
also carries state.json: a digest of its files, the releases it offers, the commits of
its guides, and when each page last said something new, which is the date in the sitemap. A build starts from the newest of those, so it never goes back to an
older version, also when GitHub does not answer. A new release or guide is used only
when it is complete. Otherwise the app keeps what it has, and the run fails after the
rest is published. When a live site does not say what it offers, nothing is published.
"""
import datetime
import hashlib
import json
import os
from pathlib import Path
import re
import sys
import uuid

import apps
import downloads
from downloads import APPS, ERRORS, Problem, newer, version
import guides
import seo

FORMAT = 1  # Raise it when the shape changes. A live state in another format is ignored.
FOLDERS = {
    "website": "https://maktab.hamzalabs.dev/",
    **{f"sites/{slug}": f"https://{slug}.hamzalabs.dev/" for slug in apps.STANDALONE_SLUGS},
    # The rest of bareed.hamzalabs.dev is published from Bareed's repository.
    "sites/bareed": "https://bareed.hamzalabs.dev/guide/assets/",
}


def folder(site: str) -> Path:
    return apps.SITE if site == "website" else apps.SITES_DIR / site.removeprefix("sites/")


def state_file(site: str) -> Path:
    return folder(site) / (guides.asset_dir("bareed") if site == "sites/bareed" else "") / apps.STATE


def guide_version(entry: dict) -> tuple[int, ...]:
    """A guide that is not from a release is older than any release."""
    return version(entry["ref"]) if entry["ref"].startswith("v") else (0,)


def live_state(site: str) -> dict | None:
    """What a live site offers. None when it was published without a state."""
    url = FOLDERS[site] + apps.STATE
    try:
        _, body = downloads.get(url)
    except Problem as e:
        if getattr(e.__cause__, "code", None) == 404:
            return None
        raise
    try:
        state = json.loads(body)
        if state["format"] != FORMAT:
            return None
        right = downloads.valid(state["downloads"]) and re.fullmatch(r"[0-9a-f]{64}", state["digest"])
        for slug, entry in state["guides"].items():
            right = right and slug in {a.lower() for a in APPS} and guide_version(entry)
            right = right and all(re.fullmatch(r"[0-9a-f]{40}", entry[k]) for k in ("commit", "tree"))
        for mark, date in state.get("pages", {}).values():
            right = right and re.fullmatch(r"[0-9a-f]{64}", mark) and datetime.date.fromisoformat(date)
    except (KeyError, TypeError, ValueError, AttributeError) as e:
        raise Problem(f"{url} cannot be read: {e}") from e
    if not right:
        raise Problem(f"{url} is not what this script writes")
    return state


def newest_known(states: list[dict]) -> tuple[dict, dict]:
    """The newest releases and guides that the repository or any live site has. For the
    same version the live site counts, because its values were checked last."""
    data, records = downloads.read(), guides.record()
    for state in states:
        for app in APPS:
            data["apps"][app] = newer(state["downloads"]["apps"][app], data["apps"][app])
        data["setup"] = newer(state["downloads"]["setup"], data["setup"])
        for slug, entry in state["guides"].items():
            if slug not in records or guide_version(entry) > guide_version(records[slug]):
                records[slug] = entry
    return data, records


def take_guides(data: dict, records: dict, keep: bool = False) -> list[str]:
    """Bring the guide copies to the released versions. The live guide must stay
    available, so an error with it stops the run. An error with a new one does not."""
    problems = []
    copies = guides.record()
    for app in APPS:
        slug, tag = app.lower(), data["apps"][app]["tag"]
        known = records.get(slug)
        if known and copies.get(slug) != known:
            guides.install(app, known["tree"])
            copies[slug] = known
        if keep or (known and known["ref"] == tag):
            continue
        try:
            found = guides.find(app, tag)
            if not found:
                raise Problem("the release has no guide")
            commit, tree = found
            if not known or known["tree"] != tree:
                guides.install(app, tree)
            copies[slug] = {"ref": tag, "commit": commit, "tree": tree}
        except (Problem, guides.GuideError, SystemExit, ValueError, KeyError, TypeError, *ERRORS) as e:
            problems.append(f"{app}: the guide of {tag} is not used: {e}")
    guides.save_record(copies)
    return problems


def digest(site: str) -> str:
    """Changes when any file that is deployed changes, or the settings of the site."""
    root, total = folder(site), hashlib.sha256()
    for path in sorted(p for p in root.rglob("*") if p.is_file() and ".wrangler" not in p.parts):
        if path != state_file(site):
            name = path.relative_to(root).as_posix().encode()
            total.update(name + b"\0" + hashlib.sha256(path.read_bytes()).digest())
    return total.hexdigest()


def date_pages(site: str, state: dict | None) -> dict[str, list[str]]:
    """Write the sitemaps with the day each page last changed in what it says."""
    root = folder(site)
    files = {p.relative_to(root).as_posix(): p.read_text(encoding="utf-8") for p in root.rglob("*.html")}
    before = (state or {}).get("pages", {})
    today = datetime.datetime.now(datetime.timezone.utc).date().isoformat()
    dated = {}
    for path, text in seo.pages(files).items():
        mark = seo.fingerprint(text)
        dated[path] = before[path] if path in before and before[path][0] == mark else [mark, today]
    slug = "maktab" if site == "website" else site.removeprefix("sites/")
    for name, text in seo.site_files(slug, files, {path: date for path, (_, date) in dated.items()}).items():
        (root / name).write_text(text, encoding="utf-8", newline="\n")
    return dated


def prepare(everything: bool = False, keep_guides: bool = False) -> tuple[list[str], list[str]]:
    """Build every site. Returns the ones to publish, and what a person must look at."""
    live = {site: live_state(site) for site in FOLDERS}
    data, records = newest_known([s for s in live.values() if s])
    data, problems = downloads.resolve(data)
    downloads.write(data)
    problems += take_guides(data, records, keep_guides)
    apps.build()
    changed = []
    for site, state in live.items():
        dated = date_pages(site, state)
        now = {"format": FORMAT, "digest": digest(site), "downloads": data, "guides": guides.record(), "pages": dated}
        if everything or not state or state["digest"] != now["digest"]:
            changed.append(site)
        state_file(site).write_text(json.dumps(now, indent=1) + "\n", encoding="utf-8", newline="\n")
    return changed, problems


def main() -> None:
    keep = "--keep-guides" in sys.argv
    try:
        sites, problems = prepare("--all" in sys.argv, keep)
    except (Problem, guides.GuideError, *ERRORS) as e:
        raise SystemExit(f"::error::Nothing is published: {e}")
    if keep:
        problems.append("The checks failed with the new guides, so the sites keep the previous ones")
    for problem in problems:
        print("::warning::" + problem)
    print("To publish:", ", ".join(sites) or "nothing, the live sites are up to date")
    if output := os.environ.get("GITHUB_OUTPUT"):
        end = uuid.uuid4().hex
        with open(output, "a", encoding="utf-8") as f:
            f.write(f"sites={json.dumps(sites)}\nproblems<<{end}\n" + "\n".join(problems) + f"\n{end}\n")


if __name__ == "__main__":
    main()
