"""Keep the engines of the web editors at the released versions of the apps.

    engines.py report   which engine version the web uses, and whether a newer one is released
    engines.py built    which engines the build in this folder contains, from Cargo.lock
    engines.py update   a pull request for every app with a newer release, moved once a day at most
    engines.py update Nosos   the same for one app, at once

The web uses the engines as git dependencies, pinned by commit in Cargo.toml. A release counts
under the same rule as on the website: only once every part of it is there (scripts/site/downloads.py).

`report` only warns. `update` never merges: the engine of a release can need changes in our
adapter, so a person looks at the checks. See .github/workflows/engines.yml.
"""
import base64
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import time
import tomllib

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts/site"))
from downloads import Problem, api, latest  # noqa: E402
from nosos_fonts import NOSOS, fetch  # noqa: E402

APPS = ["Nosos", "Jadawel", "Shara2e7", "Wathaeq", "Rosoom"]
OWNER = "https://github.com/Hamza-Labs-Core/"
PIN = re.compile(r'(git = "' + re.escape(OWNER) + r'(\w+)"[^\n}]*?rev = ")([0-9a-f]{40})(")')
KIT_NAME = "maktab-kit"
KIT = re.compile(r'(git = "' + re.escape(OWNER) + r'Maktab-Kit"[^\n}]*?)\b((?:tag|rev) = "[^"\n]+")')
# The test that says which tag and commit of Maktab Kit the web uses. Nothing to do before it does.
GUARD = "crates/maktab-wasm/tests/fonts.rs"
GUARD_TAG, GUARD_COMMIT = (re.compile(rf'(const KIT_{name}: &str = ")([^"\n]+)(")') for name in ("TAG", "COMMIT"))
CRATE = re.compile(r'^([\w-]+) = \{[^\n}]*git = "' + re.escape(OWNER) + r'(\w+)"', re.MULTILINE)
# The checksums of the fonts that the web takes from Nosos.
PACK = "workers/edge-gateway/scripts/build-pack.ts"
FACE = re.compile(r'(file: "([^"]+)"[^}]*?sha256: ")([0-9a-f]{64})(")')
# GitHub starts no workflow for what GITHUB_TOKEN pushes, except those that are asked for by
# name. These are all that a pull request of a person starts.
CHECKS = ["ci.yml", "web.yml", "edge.yml", "mobile.yml", "codeql.yml"]
BOT = "41898282+github-actions[bot]@users.noreply.github.com"
DAY = 24 * 60 * 60
# What stands between these in a pull request is ours. People can write around it.
MARKS = ("<!-- engines.py writes this part -->", "<!-- end of what engines.py writes -->")
STOP = "DO NOT MERGE, release withdrawn: "
UNFIT = "DO NOT MERGE, it would not build: "
WARNED = "**Do not merge.**"
# At the end of a warning: which one it is, and whether the updater made the pull request a draft.
KIND = {STOP: "<!-- engines.py: withdrawn -->", UNFIT: "<!-- engines.py: unfit -->"}
DRAFTED = "<!-- engines.py: made a draft -->"
WARNING = re.compile(r"\A> \[!CAUTION\]\r?\n> [^\n]*\n\r?\n")
# In our comment on a pull request that nobody needs any more, so that there is only one.
OUTDATED = "<!-- engines.py: outdated -->"
SETTING = (
    "GitHub Actions may not open pull requests here. Switch on \"Allow GitHub Actions to create and approve "
    "pull requests\" under Settings > Actions > General, first of the organization and then of this repository"
)


class Unfit(Problem):
    """The web would not build with this. Other problems, such as an answer that does not come, say
    nothing about that."""


def run(*command: str, check: bool = True) -> str:
    done = subprocess.run(command, cwd=ROOT, text=True, encoding="utf-8", capture_output=True)
    if check and done.returncode:
        raise Problem(f"{' '.join(command[:3])} failed: {done.stderr.strip()}")
    return done.stdout.strip() if not done.returncode else ""


def manifests() -> list[Path]:
    return [ROOT / name for name in run("git", "ls-files", "*Cargo.toml").splitlines()]


def pins(texts: list[str] | None = None) -> dict[str, str]:
    """The commit of every app. All crates of an app must have the same one."""
    found: dict[str, set[str]] = {}
    for text in texts if texts is not None else [p.read_text(encoding="utf-8") for p in manifests()]:
        for _, app, commit, _ in PIN.findall(text):
            found.setdefault(app, set()).add(commit)
    for app in APPS:
        if len(found.get(app, ())) != 1:
            raise Problem(f"{app} has {len(found.get(app, ()))} pinned commits instead of one")
    return {app: found[app].pop() for app in APPS}


def font_sums(commit: str) -> dict[str, str]:
    """The checksum of every font of Nosos at a commit."""
    with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as folder:
        try:
            fetch(NOSOS, commit, Path(folder, "nosos"))
        except (subprocess.CalledProcessError, SystemExit) as e:
            raise Problem(f"the fonts of Nosos {commit[:8]} did not come: {e}") from e
        fonts = Path(folder, "nosos/nosos-text/fonts")
        sums = {path.name: hashlib.sha256(path.read_bytes()).hexdigest() for path in fonts.glob("*.ttf")}
    if not sums:
        raise Problem(f"Nosos {commit[:8]} has no fonts in nosos-text/fonts")
    return sums


def read_manifest(app: str, path: str, commit: str) -> dict:
    return tomllib.loads(base64.b64decode(api(app, f"contents/{path}?ref={commit}")["content"]).decode())


def source(app: str, commit: str, kit: object) -> str:
    """How a manifest names Maktab Kit: `tag = "v0.9.42"`, or a commit as `rev`. For Cargo a tag
    and its commit are two sources, so it has to be written in the same way everywhere."""
    names = {key: kit[key] for key in ("tag", "rev", "branch") if key in kit} if isinstance(kit, dict) else {}
    if len(names) != 1 or "branch" in names or not re.fullmatch(r"[\w.-]+", str(*names.values())):
        raise Problem(f"{app} {commit[:8]} names no tag or commit of Maktab Kit")
    return "".join(f'{key} = "{value}"' for key, value in names.items())


def kit_of(commit: str) -> str:
    """How Nosos names the Maktab Kit that it uses, or nothing if it uses none."""
    try:
        manifest = read_manifest("Nosos", "Cargo.toml", commit)
        kit = manifest.get("workspace", {}).get("dependencies", {}).get(KIT_NAME) or manifest.get("dependencies", {}).get(KIT_NAME)
    except (AttributeError, KeyError, TypeError, ValueError) as e:
        raise Problem(f"unexpected answer about the Maktab Kit of Nosos {commit[:8]}: {e}") from e
    return source("Nosos", commit, kit) if kit else ""


def kits_in_web(app: str, commit: str, crates: set[str]) -> set[str]:
    """How an app names Maktab Kit in the crates that the web uses, and in those that they use.
    What only its desktop window uses does not come to the web."""
    try:
        tree = api(app, f"git/trees/{commit}?recursive=1")
        if tree.get("truncated"):
            raise Problem(f"{app} {commit[:8]} has too many files to look for Maktab Kit")
        paths = [file["path"] for file in tree["tree"] if file["path"].split("/")[-1] == "Cargo.toml"]
        found = {path: read_manifest(app, path, commit) for path in paths}
        shared = found.get("Cargo.toml", {}).get("workspace", {}).get("dependencies", {})
        packages = {manifest["package"]["name"]: manifest for manifest in found.values() if "package" in manifest}
        if gone := sorted(crates - set(packages)):
            raise Problem(f"{app} {commit[:8]} has no {', '.join(gone)}, which the web uses")
        kits, seen, todo = set(), set(), list(crates)
        while todo:
            name = todo.pop()
            if name in seen or name not in packages:
                continue
            seen.add(name)
            manifest = packages[name]
            for part in [manifest, *manifest.get("target", {}).values()]:
                for key, value in {**part.get("build-dependencies", {}), **part.get("dependencies", {})}.items():
                    if isinstance(value, dict) and value.get("workspace"):
                        value = shared[key]
                    name = value.get("package", key) if isinstance(value, dict) else key
                    if name == KIT_NAME:
                        kits.add(source(app, commit, value))
                    todo.append(name)
        return kits
    except (AttributeError, KeyError, TypeError, ValueError) as e:
        raise Problem(f"unexpected answer about the Maktab Kit of {app} {commit[:8]}: {e}") from e


def locked(app: str, commit: str, names: str) -> str:
    """The commit of Maktab Kit in the lock file of an app that names it like this."""
    try:
        wanted = f"git+{OWNER}Maktab-Kit?{names.replace(' = ', '=').replace(chr(34), '')}#"
        packages = read_manifest(app, "Cargo.lock", commit)["package"]
        found = {package["source"].removeprefix(wanted) for package in packages
                 if package["name"] == KIT_NAME and package.get("source", "").startswith(wanted)}
    except (AttributeError, KeyError, TypeError, ValueError) as e:
        raise Problem(f"unexpected answer about the lock file of {app} {commit[:8]}: {e}") from e
    if len(found) != 1 or not re.fullmatch("[0-9a-f]{40}", *found):
        raise Unfit(f"{app} {commit[:8]} does not lock Maktab Kit at {names}")
    return found.pop()


def check_kits(app: str, texts: list[str]) -> None:
    """Cargo allows only one Maktab Kit in a build, and a tag must still be the commit that the
    apps were built with. `texts` are the manifests after the move."""
    web = {names for text in texts for _, names in KIT.findall(text)}
    commits = pins(texts)

    def kits(of: str) -> set[str]:
        return kits_in_web(of, commits[of], {name for text in texts for name, owner in CRATE.findall(text) if owner == of})

    # Our own line is always as Nosos names it.
    mine = kits(app) | (web if app == "Nosos" else set())
    if not mine:
        # It changes nothing about Maktab Kit, so it does not wait for those that do.
        return
    users = {app: mine} | {other: names for other in APPS if other != app and (names := kits(other))}
    if web:
        users.setdefault("Nosos", web)
    if len(set().union(*users.values())) > 1:
        others = " and ".join(other for other, names in users.items() if names != mine) or app
        said = ", ".join(f"{user}: {' and '.join(sorted(names))}" for user, names in users.items())
        raise Unfit(
            f"{app} waits for {others}. Cargo allows only one Maktab Kit in the web, and they use different ones ({said}). "
            f"Once all have releases with the same one, move them together by hand in one pull request, with KIT_TAG and KIT_COMMIT in {GUARD}"
        )
    names = mine.pop()
    try:
        now = api("Maktab-Kit", f"commits/{names.split(chr(34))[1]}")["sha"]
    except (KeyError, TypeError) as e:
        raise Problem(f"unexpected answer about Maktab Kit at {names}: {e}") from e
    for user in users:
        if (then := locked(user, commits[user], names)) != now:
            raise Unfit(f"Maktab Kit at {names} is {str(now)[:8]} now, but {user} was built with {then[:8]}. Somebody moved the tag")


def unfit(app: str, tree: str) -> str:
    """Why the web would not build with a tree of git, or nothing."""
    names = [name for name in run("git", "ls-tree", "-r", "--name-only", tree).splitlines() if name.endswith("Cargo.toml")]
    texts = [run("git", "show", f"{tree}:{name}") for name in names]
    try:
        pins(texts)
    except Problem as e:
        return str(e)
    try:
        check_kits(app, texts)
    except Unfit as e:
        return str(e)
    return ""


def merged(branch: str) -> str:
    """The tree that a merge of the branch into main gives, or nothing if they are in conflict."""
    return run("git", "merge-tree", "--write-tree", "origin/main", branch, check=False)


def move(app: str, commit: str, sums: dict[str, str], kit: str) -> None:
    """Every file that names the commit, and what has to fit to it. No workflow names it: GitHub
    refuses a push of GITHUB_TOKEN that changes one, whatever its rights. The guides of the
    website name the commit of a guide, which scripts/site keeps itself.

    Nothing is written before all of it is known to fit."""
    pinned = pins()[app]
    names = run("git", "grep", "-lF", pinned, "--", ".", ":!scripts/site").splitlines()
    texts = {ROOT / name: (ROOT / name).read_bytes().replace(pinned.encode(), commit.encode()) for name in names}
    if app == "Nosos":
        pack = ROOT / PACK
        text = texts.get(pack) or (pack.read_bytes() if pack.exists() else b"")
        faces = [face[1] for face in FACE.findall(text.decode())]
        if not faces:
            raise Problem(f"{PACK} names no fonts, so their checksums cannot move")
        if len(faces) != text.count(b'.ttf"'):
            raise Problem(f"{PACK} names a font without a checksum that can move")
        if gone := [face for face in faces if face not in sums]:
            raise Problem(f"Nosos {commit[:8]} has no {', '.join(gone)}, which {PACK} asks for")
        texts[pack] = FACE.sub(lambda face: face[1] + sums[face[2]] + face[4], text.decode()).encode()
        for path in manifests():
            text = texts.get(path) or path.read_bytes()
            wanted = text.count(f'"{OWNER}Maktab-Kit"'.encode())
            if not wanted:
                continue
            if not kit:
                raise Problem(f"Nosos {commit[:8]} names no Maktab Kit, but {path.relative_to(ROOT).as_posix()} uses it")
            moved, count = KIT.subn(lambda line: line[1] + kit, text.decode())
            if count != wanted:
                raise Problem(f"{path.relative_to(ROOT).as_posix()} names Maktab Kit without a tag or commit, so it cannot move")
            texts[path] = moved.encode()
            guard = ROOT / GUARD
            if guard.exists():
                said = (texts.get(guard) or guard.read_bytes()).decode()
                if kit.startswith("tag"):
                    said = GUARD_TAG.sub(lambda line: line[1] + kit.split('"')[1] + line[3], said)
                texts[guard] = GUARD_COMMIT.sub(lambda line: line[1] + locked(app, commit, kit) + line[3], said).encode()
    check_kits(app, [(texts.get(path) or path.read_bytes()).decode() for path in manifests()])
    for path, text in texts.items():
        path.write_bytes(text)


def version_at(app: str, commit: str) -> str:
    """For people only. The apps keep it in different places."""
    for folder in ("", f"{app.lower()}-core/", "core/"):
        try:
            text = base64.b64decode(api(app, f"contents/{folder}Cargo.toml?ref={commit}")["content"]).decode()
            manifest = tomllib.loads(text)
            version = manifest.get("package", {}).get("version") or manifest["workspace"]["package"]["version"]
            if isinstance(version, str):
                return version
        except (Problem, KeyError, TypeError, ValueError):
            continue
    return "version not known"


def way(app: str, base: str, head: str) -> tuple[str, int]:
    """Whether `head` is "ahead" of `base`, "behind", "identical" or "diverged", and by how many commits."""
    try:
        answer = api(app, f"compare/{base}...{head}?per_page=1")
        return answer["status"], answer["ahead_by"]
    except (KeyError, TypeError) as e:
        raise Problem(f"unexpected answer about {app} {base[:8]}...{head[:8]}: {e}") from e


def released(app: str, pinned: str) -> tuple[str, str, int]:
    """Tag and commit of the released version, and how many commits it is ahead of ours. 0 when
    ours is the same or newer."""
    tag = latest(app)["tag"]
    try:
        commit = api(app, f"commits/{tag}")["sha"]
        if not re.fullmatch("[0-9a-f]{40}", commit):
            raise Problem(f"{app} {tag} has no commit")
        if commit == pinned:
            return tag, commit, 0
        state, distance = way(app, pinned, commit)
        if state == "diverged":
            raise Problem(f"{app} {tag} does not contain the commit that the web uses")
        return tag, commit, distance
    except (KeyError, TypeError) as e:
        raise Problem(f"unexpected answer about {app} {tag}: {e}") from e


def summary(lines: list[str]) -> None:
    text = "\n".join(lines) + "\n"
    print(text)
    if path := os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(path, "a", encoding="utf-8") as file:
            file.write(text)


def report() -> None:
    rows = ["### Engines of the web editors", "", "| App | The web uses | Released | |", "|---|---|---|---|"]
    try:
        used = pins()
    except Problem as e:
        print(f"::warning::{e}")
        return
    for app, commit in used.items():
        mine, tag, state = commit[:8], "?", "not known"
        try:
            mine = f"{version_at(app, commit)} ({commit[:8]})"
            tag, _, ahead = released(app, commit)
            state = f"**{ahead} commits behind**" if ahead else "up to date"
            if ahead:
                print(f"::warning title={app} on the web is behind::The web uses {mine}. {tag} is released, {ahead} commits newer.")
        except Problem as e:
            print(f"::warning title={app}::{e}")
        rows.append(f"| {app} | {mine} | {tag} | {state} |")
    summary(rows)


def built() -> None:
    rows = ["### Engines in this build", "", "| Crate | Version | Commit |", "|---|---|---|"]
    lock = tomllib.loads((ROOT / "Cargo.lock").read_text(encoding="utf-8"))
    for package in lock["package"]:
        source = re.fullmatch(re.escape("git+" + OWNER) + r"(\w+)\?.*#([0-9a-f]{40})", package.get("source", ""))
        # Some engines bring a sibling's text crate along at a commit of their own.
        if source and package["name"].startswith(source[1].lower()):
            rows.append(f"| {package['name']} | {package['version']} | {source[2][:8]} |")
    summary(rows)


def pull_requests(branch: str, state: str) -> list[dict]:
    fields = "number,headRefOid,title,body,isDraft,isCrossRepository"
    found = json.loads(run("gh", "pr", "list", "--base", "main", "--head", branch, "--state", state, "--json", fields))
    # A fork can have a branch of the same name. Its pull requests are not ours to touch.
    return [pr for pr in found if not pr["isCrossRepository"]]


def now() -> float:
    return time.time()


def same(a: str, b: str) -> bool:
    return a.replace("\r", "").strip() == b.replace("\r", "").strip()


def written(body: str) -> str:
    """Our part of the text of a pull request, or nothing."""
    start, end = body.find(MARKS[0]), body.find(MARKS[1])
    return body[start + len(MARKS[0]):end].strip() if 0 <= start < end else ""


def with_part(body: str, part: str) -> str:
    """`body` with this as our part. What people wrote before and after it stays."""
    part = f"{MARKS[0]}\n{part}\n{MARKS[1]}"
    start, end = body.find(MARKS[0]), body.find(MARKS[1])
    if 0 <= start < end:
        return body[:start] + part + body[end + len(MARKS[1]):]
    return f"{part}\n\n{body.strip()}".strip()


def ours(app: str, title: str) -> bool:
    """Whether a title is still one that we wrote. One that a person changed stays."""
    return bool(re.fullmatch(rf"({re.escape(STOP)}|{re.escape(UNFIT)})?Use the {app} \S+ engine on the web", title))


def outdated(app: str, pr: dict, people: bool, pinned: str) -> None:
    """The web has the engine of this pull request or a newer one. One that people worked on is
    theirs to close."""
    number, note = str(pr["number"]), f"The web already has the {app} engine of this pull request or a newer one ({pinned[:8]})."
    if not people:
        run("gh", "pr", "close", number, "--comment", note)
        print(f"{app}: closed pull request {number}, the web has its engine or a newer one")
        return
    comments = json.loads(run("gh", "pr", "view", number, "--json", "comments"))["comments"]
    if not any(OUTDATED in comment["body"] for comment in comments):
        run("gh", "pr", "comment", number, "--body",
            f"{note} It stays open because people have worked on it. Close it if nothing in it is needed.\n\n{OUTDATED}")
    print(f"{app}: pull request {number} is outdated. People have worked on it, so it stays open")


def warning(pr: dict) -> str:
    """The warning in our part of the text of a pull request, or nothing."""
    found = WARNING.search(written(pr["body"]))
    return found[0] if found else ""


def edit(app: str, pr: dict, title: str, part: str) -> None:
    """Give a pull request this title, unless a person changed it, and this as our part of its text."""
    title, body = title if ours(app, pr["title"]) else pr["title"], with_part(pr["body"], part)
    if not same(pr["title"], title) or not same(pr["body"], body):
        run("gh", "pr", "edit", str(pr["number"]), "--title", title, "--body", body)


def plain(pr: dict) -> str:
    return pr["title"].removeprefix(STOP).removeprefix(UNFIT)


def warn(app: str, pr: dict, start: str, why: str) -> None:
    """Nobody should merge the pull request as it is, and GitHub merges no draft."""
    said = warning(pr)
    drafted = DRAFTED if not pr["isDraft"] or DRAFTED in said else ""
    line = f"> [!CAUTION]\n> {WARNED} {' '.join(why.split())} {KIND[start]}{drafted}\n\n"
    edit(app, pr, start + plain(pr), line + written(pr["body"])[len(said):])
    if not pr["isDraft"]:
        run("gh", "pr", "ready", str(pr["number"]), "--undo")


def undraft(pr: dict) -> None:
    """Take back only what the updater did. What a person made a draft stays one."""
    if DRAFTED in warning(pr) and pr["isDraft"]:
        run("gh", "pr", "ready", str(pr["number"]))


def fits(app: str, pr: dict) -> None:
    """Take back the warning that it would not build."""
    said = warning(pr)
    if KIND[UNFIT] in said:
        undraft(pr)
        edit(app, pr, plain(pr), written(pr["body"])[len(said):])


def withdrawn(app: str, branch: str, tag: str) -> None:
    """The release that the branch moves to is gone. The branch stays as it is, for a person."""
    print(f"::warning title={app} release withdrawn::Do not merge {branch}. {app} released {tag} instead.")
    for pr in pull_requests(branch, "open"):
        warn(app, pr, STOP, (
            f"{app} has withdrawn the release that this moves to. The released version is {tag}. The next newer release "
            f"replaces this. To move to {tag} now, start the workflow \"Engines of the web editors\" by hand for {app}."
        ))


def update(app: str, at_once: bool = False) -> None:
    """`at_once` is for a person who asks for this app: it does not wait for the next day, and it
    takes the released version even if the branch has one that was withdrawn."""
    pinned = pins()[app]
    tag, commit, ahead = released(app, pinned)
    branch, remote = f"automation/engine-{app.lower()}", f"origin/automation/engine-{app.lower()}"
    run("git", "fetch", "--prune", "origin", f"+refs/heads/{branch}*:refs/remotes/{remote}*")
    tip = run("git", "rev-parse", "--verify", "--quiet", remote, check=False)
    there, people, moved, title = None, False, 0, f"Use the {app} {tag[1:]} engine on the web"
    if tip and all(pr["headRefOid"] != tip for pr in pull_requests(branch, "merged")):
        texts = [run("git", "show", f"{remote}:{path.relative_to(ROOT).as_posix()}", check=False) for path in manifests()]
        there = pins(texts)[app]
        # An amended commit keeps its author, and only its committer is the person.
        people = bool(set(run("git", "log", "--format=%ae%n%ce", f"origin/main..{remote}").splitlines()) - {BOT})
    if there and not ahead and (there == pinned or way(app, there, pinned)[0] == "ahead"):
        # The branch stays, with all that people did on it.
        for pr in pull_requests(branch, "open"):
            outdated(app, pr, people, pinned)
        print(f"{app}: the web has the released engine or a newer one")
        return
    if there and there != commit and not at_once and way(app, there, commit)[0] != "ahead":
        withdrawn(app, branch, tag)
        return
    if not ahead:
        print(f"{app}: the web has {tag}")
        return
    if there:
        last = run("git", "log", "-1", "--fixed-strings", f"--author={BOT}", "--format=%at %s", f"origin/main..{remote}")
        if known := re.fullmatch(rf"(\d+) (Use the {app} (\S+) engine on the web)", last):
            moved = int(known[1])
            if there != commit and not at_once and now() - moved < DAY:
                state, distance = way(app, pinned, there)
                if state == "ahead":
                    print(f"{app}: {tag} is released. The pull request moves once a day and stays at {known[3]} until then")
                    tag, commit, ahead, title = "v" + known[3], there, distance, known[2]
    # In conflict with main, it is made again. After a person worked on it, that is up to them.
    # A pull request that a person closed stays closed, unless a person asks for this app.
    closed = (there and not at_once and not pull_requests(branch, "open")
              and any(pr["headRefOid"] == tip for pr in pull_requests(branch, "closed")))
    result = merged(remote) if there and not closed else ""
    stuck = bool(there) and not closed and not result
    if stuck and people:
        print(f"::warning title={app}::{branch} is in conflict with main. People have worked on it, so it is not made again")
    # Main can change so that the two no longer build together, without a conflict and with all
    # checks of the branch still green.
    why = unfit(app, result) if result else ""
    # Whether the branch as it is now builds together with main. In a conflict nobody knows.
    proven = bool(result) and not why

    def say_if_it_fits() -> None:
        """On the pull request as it is, when it does not move. One whose release is withdrawn says that."""
        for pr in pull_requests(branch, "open"):
            if there != commit and KIND[STOP] in warning(pr):
                continue
            if why:
                warn(app, pr, UNFIT, why)
            elif proven:
                fits(app, pr)

    if there != commit or ((stuck or why) and not people):
        try:
            # Before the checkout, so that an answer that does not come leaves nothing half done.
            sums, kit = (font_sums(commit), kit_of(commit)) if app == "Nosos" else ({}, "")
            # What a person added to adapt us to the engine stays. The new pin goes on top.
            run("git", "checkout", "--quiet", "-B", branch, remote if there and people else "origin/main")
            move(app, commit, sums, kit)
            who = ("-c", "user.name=github-actions[bot]", "-c", f"user.email={BOT}")
            # Made again for the same release, it keeps the time of the move.
            when = moved if there == commit and moved else int(now())
            run("git", *who, "commit", "--quiet", "--all", f"--date={when} +0000", "-m", title)
            # What people did can be older than main.
            after = merged("HEAD") if people else ""
            if after and (still := unfit(app, after)):
                raise Unfit(still)
        except Problem:
            # The next app starts from main.
            run("git", "checkout", "--quiet", "--detach", "origin/main")
            say_if_it_fits()
            raise
        # The lease refuses to replace a commit that came in since the fetch.
        run("git", "push", f"--force-with-lease=refs/heads/{branch}:{tip}", "origin", f"HEAD:refs/heads/{branch}")
        tip = run("git", "rev-parse", "HEAD")
        run("git", "checkout", "--quiet", "--detach", "origin/main")
        # Made from main, it was checked by `move`.
        proven = bool(after) or not people
    elif why:
        say_if_it_fits()
        raise Unfit(why)
    # Asked every time, so a check that could not be started is started by the next run.
    for check in CHECKS:
        if run("gh", "run", "list", "--workflow", check, "--commit", tip, "--limit", "1", "--json", "databaseId") == "[]":
            run("gh", "workflow", "run", check, "--ref", branch)
    body = (
        f"{app} {tag} is released. This moves all crates of its engine from {pinned[:8]} to the commit of that release "
        f"({ahead} commits: {OWNER}{app}/compare/{pinned}...{commit}).\n\n"
        "Before you merge: read what changed in the engine's files, calculation, layout and limits, and compare the "
        "`web-captures` of the Web Shell run with those of main. If a check fails because the engine changed, add the fix "
        "to this branch. It stays when a newer release comes.\n\n"
        "A newer release moves this once a day at most. To move it now, start the workflow \"Engines of the web editors\" "
        f"by hand for {app}. The checks were started by name for this commit. Nothing is merged automatically."
    )
    if app == "Nosos":
        body += (
            f"\n\nThe checksums of the fonts in `{PACK}` are those of this Nosos release. So is the tag of Maktab Kit, where "
            f"the web uses it, together with KIT_TAG and KIT_COMMIT in `{GUARD}`. If you change that tag by hand, change "
            "all three. A font that is new in Nosos has to be added by hand."
        )
    if open_ones := pull_requests(branch, "open"):
        pr = open_ones[0]
        said = warning(pr)
        if KIND[UNFIT] in said and not proven:
            edit(app, pr, UNFIT + title, said + body)
        else:
            undraft(pr)
            edit(app, pr, title, body)
        print(f"{app}: pull request {pr['number']} has {tag}")
    elif at_once or not any(pr["headRefOid"] == tip for pr in pull_requests(branch, "closed")):
        try:
            print(run("gh", "pr", "create", "--base", "main", "--head", branch, "--title", title, "--body", with_part("", body)))
        except Problem as e:
            if "not permitted to create" not in str(e):
                raise
            page = f"https://github.com/Hamza-Labs-Core/Maktab/compare/main...{branch}?expand=1"
            print(f"::warning title={app} {tag} is ready::{SETTING}. Until then, open it by hand: {page}")


def main() -> None:
    match sys.argv[1:]:
        case ["report"]:
            report()
        case ["built"]:
            built()
        case ["update", *named] if len(named) < 2 and set(named) <= set(APPS):
            failed = False
            for app in named or APPS:
                try:
                    update(app, at_once=bool(named))
                except Problem as e:
                    failed = True
                    print(f"::error title={app}::{e}")
            sys.exit(failed)
        case _:
            sys.exit(__doc__)


if __name__ == "__main__":
    main()
