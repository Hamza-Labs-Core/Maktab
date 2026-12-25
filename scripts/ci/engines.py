"""Keep the engines of the web editors at the released versions of the apps.

    engines.py report   which engine version the web uses, and whether a newer one is released
    engines.py built    which engines the build in this folder contains, from Cargo.lock
    engines.py update   a pull request for every app with a newer release

The web uses the engines as git dependencies, pinned by commit in Cargo.toml. A release counts
under the same rule as on the website: only once every part of it is there (scripts/site/downloads.py).

`report` only warns. `update` never merges: the engine of a release can need changes in our
adapter, so a person looks at the checks. See .github/workflows/engines.yml.
"""
import base64
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tomllib

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts/site"))
from downloads import Problem, api, latest  # noqa: E402

APPS = ["Nosos", "Jadawel", "Shara2e7", "Wathaeq", "Rosoom"]
OWNER = "https://github.com/Hamza-Labs-Core/"
WORKFLOWS = ".github/workflows"
PIN = re.compile(r'(git = "' + re.escape(OWNER) + r'(\w+)"[^\n}]*?rev = ")([0-9a-f]{40})(")')
# GitHub starts no workflow for what GITHUB_TOKEN pushes, except those that are asked for by
# name. These are all that a pull request of a person starts.
CHECKS = ["ci.yml", "web.yml", "edge.yml", "codeql.yml"]
BOT = "41898282+github-actions[bot]@users.noreply.github.com"
SETTING = (
    "GitHub Actions may not open pull requests here. Switch on \"Allow GitHub Actions to create and approve "
    "pull requests\" under Settings > Actions > General, first of the organization and then of this repository"
)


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


def move(app: str, commit: str) -> None:
    """Every file that names the commit, such as a script that fetches fonts of the engine. The
    workflows stay: GitHub refuses a push of GITHUB_TOKEN that changes one, whatever its rights."""
    pinned = pins()[app]
    for name in run("git", "grep", "-lF", pinned, "--", ".", f":!{WORKFLOWS}").splitlines():
        path = ROOT / name
        path.write_bytes(path.read_bytes().replace(pinned.encode(), commit.encode()))


def left(app: str, commit: str, ref: str) -> list[str]:
    """The lines of the workflows at `ref` that fetch something of this app at another commit."""
    lines = run("git", "grep", "-nE", "-A1", f"repository: {OWNER[19:]}{app}$", ref, "--", WORKFLOWS, check=False)
    found = re.findall(r"^\S+?:(\S+?)-(\d+)-\s+ref: ([0-9a-f]{40})$", lines, re.M)
    return [f"{name} line {number}" for name, number, at in found if at != commit]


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
        way = api(app, f"compare/{pinned}...{commit}?per_page=1")
        if way["status"] == "diverged":
            raise Problem(f"{app} {tag} does not contain the commit that the web uses")
        return tag, commit, way["ahead_by"]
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
    return json.loads(run("gh", "pr", "list", "--head", branch, "--state", state, "--json", "number,headRefOid"))


def update(app: str) -> None:
    pinned = pins()[app]
    tag, commit, ahead = released(app, pinned)
    if not ahead:
        print(f"{app}: the web has {tag}")
        return
    branch, remote = f"automation/engine-{app.lower()}", f"origin/automation/engine-{app.lower()}"
    run("git", "fetch", "--prune", "origin", f"+refs/heads/{branch}*:refs/remotes/{remote}*")
    tip = run("git", "rev-parse", "--verify", "--quiet", remote, check=False)
    start, is_new = "origin/main", True
    if tip and all(pr["headRefOid"] != tip for pr in pull_requests(branch, "merged")):
        there = [run("git", "show", f"{remote}:{path.relative_to(ROOT).as_posix()}", check=False) for path in manifests()]
        is_new = pins(there)[app] != commit
        # What a person added to adapt us to the engine stays. The new pin goes on top.
        if set(run("git", "log", "--format=%ae", f"origin/main..{remote}").splitlines()) - {BOT}:
            start = remote
    title = f"Use the {app} {tag[1:]} engine on the web"
    if is_new:
        run("git", "checkout", "--quiet", "-B", branch, start)
        move(app, commit)
        run("git", "-c", "user.name=github-actions[bot]", "-c", f"user.email={BOT}", "commit", "--quiet", "--all", "-m", title)
        # The lease refuses to replace a commit that came in since the fetch.
        run("git", "push", f"--force-with-lease=refs/heads/{branch}:{tip}", "origin", f"HEAD:refs/heads/{branch}")
        tip = run("git", "rev-parse", "HEAD")
        run("git", "checkout", "--quiet", "--detach", "origin/main")
    # Asked every time, so a check that could not be started is started by the next run.
    for check in CHECKS:
        if run("gh", "run", "list", "--workflow", check, "--commit", tip, "--limit", "1", "--json", "databaseId") == "[]":
            run("gh", "workflow", "run", check, "--ref", branch)
    todo = left(app, commit, tip)
    by_hand = (
        f"**To do by hand first:** write `{commit}` in {' and '.join(todo)}. These lines fetch files of the engine "
        "and must name the same commit, or the checks fail. GitHub does not let a workflow change workflows, so this "
        "could not be done here.\n\n"
        if todo
        else ""
    )
    if todo:
        print(f"::warning title={app} {tag} needs a change by hand::Write {commit} in {' and '.join(todo)} on {branch}")
    body = by_hand + (
        f"{app} {tag} is released. This moves all crates of its engine from {pinned[:8]} to the commit of that release "
        f"({ahead} commits: {OWNER}{app}/compare/{pinned}...{commit}).\n\n"
        "Before you merge: read what changed in the engine's files, calculation, layout and limits, and compare the "
        "`web-captures` of the Web Shell run with those of main. If a check fails because the engine changed, add the fix "
        "to this branch. It stays when a newer release comes.\n\n"
        "The checks were started by name for this commit. Nothing is merged automatically."
    )
    if open_ones := pull_requests(branch, "open"):
        if is_new:
            run("gh", "pr", "edit", str(open_ones[0]["number"]), "--title", title, "--body", body)
        print(f"{app}: pull request {open_ones[0]['number']} has {tag}")
    elif not any(pr["headRefOid"] == tip for pr in pull_requests(branch, "closed")):
        try:
            print(run("gh", "pr", "create", "--base", "main", "--head", branch, "--title", title, "--body", body))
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
        case ["update"]:
            failed = False
            for app in APPS:
                try:
                    update(app)
                except Problem as e:
                    failed = True
                    print(f"::error title={app}::{e}")
            sys.exit(failed)
        case _:
            sys.exit(__doc__)


if __name__ == "__main__":
    main()
