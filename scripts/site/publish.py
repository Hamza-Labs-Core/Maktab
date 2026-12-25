"""Prepare the sites for the "Publish website" workflow, with the newest releases.

    python scripts/site/publish.py            build, and name the sites that changed
    python scripts/site/publish.py --all      name every site
    python scripts/site/publish.py --hold Nosos,Rosoom   take no new version of these

The repository holds reviewed values. The live sites can be ahead of it, so each site
also carries state.json: a digest of its files, the releases it offers, the commits of
its guides, and when each page last said something new, which is the date in the sitemap.
A build starts from the newest of those, so it never goes back to an older version, also
when GitHub does not answer. The exception is a release that was withdrawn on GitHub: the app goes back, and state.json remembers the withdrawn version so
that the older values of the repository do not bring it back. It also remembers a file that
was gone from a release, because only the second run that sees it goes back. A new release is used only
when it is complete and its guide is right. Otherwise the app keeps its version and its
guide, and the run fails after the rest is published. When a live site does not say what
it offers, nothing is published.
"""
import datetime
import hashlib
import json
import os
from pathlib import Path
import re
import sys
from typing import NamedTuple
import uuid

import apps
import downloads
from downloads import APPS, ERRORS, Problem, SETUP, version
import guides
import seo

FORMAT = 1  # Raise it when the shape changes. A live state in another format is ignored.
FOLDERS = {
    "website": "https://maktab.hamzalabs.dev/",
    **{f"sites/{slug}": f"https://{slug}.hamzalabs.dev/" for slug in apps.STANDALONE_SLUGS},
    # The rest of bareed.hamzalabs.dev is published from Bareed's repository.
    "sites/bareed": "https://bareed.hamzalabs.dev/guide/assets/",
}

REPOS = (*APPS, SETUP)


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
        for repo, sighting in state.get("lost", {}).items():
            right = right and repo in REPOS and version(sighting.split(" ")[0])
        # A site that was published before the sitemaps has no dates yet.
        for mark, date in state.get("pages", {}).values():
            right = right and re.fullmatch(r"[0-9a-f]{64}", mark) and datetime.date.fromisoformat(date)
        for repo, tags in state["withdrawn"].items():
            right = right and repo in REPOS and all(version(tag) for tag in tags)
    except (KeyError, TypeError, ValueError, AttributeError) as e:
        raise Problem(f"{url} cannot be read: {e}") from e
    if not right:
        raise Problem(f"{url} is not what this script writes")
    return state


def newest_known(states: list[dict]) -> tuple[dict, dict, dict[str, set[str]]]:
    """The newest releases and guides that the repository or any live site has, and the
    versions that were withdrawn. Those do not count while there is another one. For the
    same version the live site counts, because its values were checked last."""
    gone = {repo: {tag for state in states for tag in state["withdrawn"].get(repo, [])} for repo in REPOS}
    data, records = downloads.read(), guides.record()

    def best(repo: str, mine: dict, others: list[dict], tag: str, order) -> dict:
        known = [*others, mine]
        return max([e for e in known if e[tag] not in gone[repo]] or known, key=order)

    by_tag = lambda e: version(e["tag"])
    for app in APPS:
        slug = app.lower()
        data["apps"][app] = best(app, data["apps"][app], [s["downloads"]["apps"][app] for s in states], "tag", by_tag)
        found = [s["guides"][slug] for s in states if slug in s["guides"]]
        if slug in records:
            records[slug] = best(app, records[slug], found, "ref", guide_version)
        elif found:
            records[slug] = best(app, found[0], found[1:], "ref", guide_version)
    data["setup"] = best(SETUP, data["setup"], [s["downloads"]["setup"] for s in states], "tag", by_tag)
    return data, records, gone


def take_guides(data: dict, records: dict, base: dict, back: dict[str, str], hold: set[str]) -> list[str]:
    """Bring the guide copies to the released versions. An app whose new guide is missing or
    broken keeps its version from base too, unless that one was withdrawn. The live guide
    must stay available, so an error with it stops the run."""
    problems = []
    copies = guides.record()
    for app in APPS:
        slug, tag = app.lower(), data["apps"][app]["tag"]
        known = records.get(slug)
        if known and copies.get(slug) != known:
            guides.install(app, known["tree"])
            copies[slug] = known
        if known and known["ref"] == tag:
            continue
        try:
            if app in hold:
                raise Problem("the pages fail their checks with it")
            found = guides.find(app, tag)
            if not found:
                raise Problem("the release has no guide")
            commit, tree = found
            if not known or known["tree"] != tree:
                guides.install(app, tree)
            copies[slug] = {"ref": tag, "commit": commit, "tree": tree}
        except (Problem, guides.GuideError, SystemExit, ValueError, KeyError, TypeError, *ERRORS) as e:
            if app not in back:
                data["apps"][app] = base["apps"][app]
            problems.append(f"{app} stays at {data['apps'][app]['tag']} and its guide: the guide of {tag} cannot be used: {e}")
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


class Result(NamedTuple):
    sites: list[str]  # To publish
    problems: list[str]  # What a person must look at
    fresh: list[str]  # Apps with a guide that is not live yet


def prepare(everything: bool = False, hold: set[str] = frozenset()) -> Result:
    """Build every site."""
    live = {site: live_state(site) for site in FOLDERS}
    states = [s for s in live.values() if s]
    base, records, gone = newest_known(states)
    # Only what every site has, so that a publish that stopped halfway does not count.
    sights = [set(s.get("lost", {}).items()) for s in states]
    data, problems, back, lost = downloads.resolve(base, dict(set.intersection(*sights)) if sights else {})
    problems += take_guides(data, records, base, back, hold)
    downloads.write(data)
    for repo, tag in back.items():
        gone[repo].add(tag)
    offered = {**data["apps"], SETUP: data["setup"]}
    withdrawn = {repo: sorted(tags - {offered[repo]["tag"]}, key=version) for repo, tags in gone.items()}
    withdrawn = {repo: tags for repo, tags in withdrawn.items() if tags}
    apps.build()
    changed = []
    for site, state in live.items():
        dated = date_pages(site, state)
        now = {"format": FORMAT, "digest": digest(site), "downloads": data, "guides": guides.record(), "withdrawn": withdrawn, "lost": lost, "pages": dated}
        if everything or not state or any(state.get(k, {}) != now[k] for k in ("digest", "withdrawn", "lost")):
            changed.append(site)
        state_file(site).write_text(json.dumps(now, indent=1) + "\n", encoding="utf-8", newline="\n")
    return Result(changed, problems, [app for app in APPS if guides.record().get(app.lower()) != records.get(app.lower())])


def main() -> None:
    hold = set()
    if "--hold" in sys.argv:
        hold = set(sys.argv[sys.argv.index("--hold") + 1].split(","))
        if not hold <= set(APPS):
            raise SystemExit(f"--hold takes names of apps: {', '.join(APPS)}")
    try:
        sites, problems, fresh = prepare("--all" in sys.argv, hold)
    except (Problem, guides.GuideError, *ERRORS) as e:
        raise SystemExit(f"::error::Nothing is published: {e}")
    for problem in problems:
        print("::warning::" + problem)
    print("To publish:", ", ".join(sites) or "nothing, the live sites are up to date")
    if output := os.environ.get("GITHUB_OUTPUT"):
        end = uuid.uuid4().hex
        troubled = [repo for repo in REPOS if any(p.split()[0] == repo for p in problems)]
        with open(output, "a", encoding="utf-8") as f:
            f.write(f"sites={json.dumps(sites)}\nfresh={' '.join(fresh)}\ntroubled={' '.join(troubled)}\n")
            f.write(f"problems<<{end}\n" + "\n".join(problems) + f"\n{end}\n")


if __name__ == "__main__":
    main()
