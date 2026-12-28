"""How the sites follow the releases, with made-up answers from GitHub and the live sites."""
import datetime
import hashlib
import json
from pathlib import Path
import re
import shutil
import sys
import tempfile
import unittest
from unittest import mock
import urllib.error

import apps
import downloads
from downloads import APPS, BASE, Problem, SETUP, SYSTEMS
import guides
import publish

sha = lambda data: hashlib.sha256(data).hexdigest()


class Web:
    """GitHub and the live sites. Tests change its parts before they ask."""

    def __init__(self, data: dict):
        self.releases, self.files, self.sizes, self.live, self.down = {}, {}, {}, {}, {}
        self.history = {}  # Every release that GitHub still has: repository -> tag -> release
        for repo, entry in [*data["apps"].items(), (SETUP, data["setup"])]:
            self.publish(repo, entry["tag"])

    def publish(self, repo: str, tag: str) -> dict:
        root = f"{BASE}{repo}/releases/download/{tag}/"
        names = downloads.filenames(repo, tag)
        sizes = {name: 1_000_000 + n + len(repo + tag) for n, name in enumerate(names.values())}
        sums = {name: sha(f"{repo} {tag} {name}".encode()) for name in sizes}
        texts = {}
        for os_key, file in downloads.sums_files(repo).items():
            texts[file] = texts.get(file, b"") + f"{sums[names[os_key]]} *{names[os_key]}\n".encode()
        if repo not in ("Bareed", SETUP):
            texts["release.json"] = json.dumps({"body": json.dumps({"version": tag[1:], "assets": {
                SYSTEMS[k][1].split(".")[0]: {"filename": n, "sha256": sums[n], "size": sizes[n]} for k, n in names.items()
            }})}).encode()
        for name, size in sizes.items():
            self.sizes[root + name] = size
        for name, body in texts.items():
            self.files[root + name] = body
            sizes[name], sums[name] = len(body), sha(body)
        self.releases[repo] = dict(tag_name=tag, draft=False, prerelease=False, assets=[
            dict(name=n, state="uploaded", size=sizes[n], digest="sha256:" + sums[n], browser_download_url=root + n) for n in sizes
        ])
        self.history.setdefault(repo, {})[tag] = self.releases[repo]
        return self.releases[repo]

    def back_to(self, repo: str, tag: str) -> None:
        """An older release is the latest one again."""
        self.releases[repo] = self.history[repo][tag]

    def asset(self, repo: str, part: str) -> dict:
        return next(a for a in self.releases[repo]["assets"] if part in a["name"])

    def get(self, url: str, method: str = "GET", token: str | None = None) -> tuple[dict, bytes]:
        def refuse(code):
            raise Problem(f"{url} does not answer: {code}") from urllib.error.HTTPError(url, code, "", None, None)
        for part, code in self.down.items():
            if part in url:
                refuse(code)
        if m := re.fullmatch(r"https://api\.github\.com/repos/Hamza-Labs-Core/([\w-]+)/releases/latest", url):
            return {}, json.dumps(self.releases[m[1]]).encode()
        if m := re.fullmatch(r"https://api\.github\.com/repos/Hamza-Labs-Core/([\w-]+)/releases/tags/(.+)", url):
            release = self.history[m[1]].get(m[2])
            return ({}, json.dumps(release).encode()) if release and not release["draft"] else refuse(404)
        if m := re.fullmatch(r"https://api\.github\.com/repos/Hamza-Labs-Core/([\w-]+)/releases\?per_page=100", url):
            return {}, json.dumps([r for r in self.history[m[1]].values() if not r["draft"]]).encode()
        if url in self.live:
            return {}, self.live[url]
        if url in self.files and method == "GET":
            return {}, self.files[url]
        if url in self.sizes and method == "HEAD":
            return {"content-length": str(self.sizes[url])}, b""
        refuse(404)


def bump(tag: str, by: int = 1) -> str:
    head, last = tag.rsplit(".", 1)
    return f"{head}.{int(last) + by}"


class Case(unittest.TestCase):
    def setUp(self):
        self.data = downloads.read()
        self.web = Web(self.data)
        self.tag = self.data["apps"]["Nosos"]["tag"]
        self.new = bump(self.tag)
        patch = mock.patch.object(downloads, "get", self.web.get)
        patch.start()
        self.addCleanup(patch.stop)


class Releases(Case):
    seen: dict = {}

    def stays(self, reason: str):
        data, problems, back, _ = downloads.resolve(self.data, self.seen)
        self.assertEqual(back, {})
        self.assertEqual(data["apps"]["Nosos"], self.data["apps"]["Nosos"])
        self.assertEqual(len(problems), 1, problems)
        self.assertRegex(problems[0], "^Nosos stays at .*" + reason)
        self.assertTrue(downloads.valid(data))
        return data

    def test_new_release_is_used(self):
        for repo in [*APPS, SETUP]:
            old = (self.data["apps"].get(repo) or self.data["setup"])["tag"]
            self.web.publish(repo, bump(old))
        data, problems, *_ = downloads.resolve(self.data)
        self.assertEqual(problems, [])
        self.assertTrue(downloads.valid(data))
        for repo, entry in [*data["apps"].items(), (SETUP, data["setup"])]:
            old = (self.data["apps"].get(repo) or self.data["setup"])["tag"]
            self.assertEqual(entry["tag"], bump(old))
            for name, file in zip(downloads.filenames(repo, entry["tag"]).values(), entry["files"].values()):
                self.assertEqual(file["sha256"], sha(f"{repo} {entry['tag']} {name}".encode()))
                self.assertEqual(file["bytes"], self.web.sizes[file["url"]])

    def test_one_bad_release_does_not_hold_back_the_others(self):
        self.web.publish("Nosos", self.new)["draft"] = True
        self.web.publish("Rosoom", bump(self.data["apps"]["Rosoom"]["tag"]))
        data = self.stays("draft")
        self.assertEqual(data["apps"]["Rosoom"]["tag"], bump(self.data["apps"]["Rosoom"]["tag"]))

    def test_prerelease(self):
        self.web.publish("Nosos", self.new)["prerelease"] = True
        self.stays("prerelease")

    def test_file_not_there_yet(self):
        for part in ("windows", "macos", "linux", "SHA256SUMS", "release.json"):
            with self.subTest(part):
                release = self.web.publish("Nosos", self.new)
                release["assets"].remove(self.web.asset("Nosos", part))
                self.stays("has no")

    def test_upload_not_finished(self):
        self.web.publish("Nosos", self.new)
        self.web.asset("Nosos", "linux")["state"] = "starter"
        self.stays("has no")

    def test_file_does_not_answer(self):
        self.web.publish("Nosos", self.new)
        self.web.down[f"NososSetup-{self.new[1:]}"] = 503
        self.stays("does not answer")

    def test_file_is_cut_short(self):
        self.web.publish("Nosos", self.new)
        self.web.sizes[self.web.asset("Nosos", "macos")["browser_download_url"]] -= 1
        self.stays("full size")

    def test_checksum_differs(self):
        self.web.publish("Nosos", self.new)
        self.web.asset("Nosos", "windows")["digest"] = "sha256:" + "0" * 64
        self.stays("checksum of NososSetup")

    def test_checksum_file_was_changed(self):
        self.web.publish("Nosos", self.new)
        self.web.files[self.web.asset("Nosos", "SHA256SUMS")["browser_download_url"]] += b"\n"
        self.stays("differs from its checksum")

    def test_release_json_differs(self):
        self.web.publish("Nosos", self.new)
        asset = self.web.asset("Nosos", "release.json")
        body = self.web.files[asset["browser_download_url"]].replace(b"1000", b"2000")
        self.web.files[asset["browser_download_url"]] = body
        asset["digest"] = "sha256:" + sha(body)
        self.stays("release.json does not agree")

    def test_address_elsewhere(self):
        self.web.publish("Nosos", self.new)
        self.web.asset("Nosos", "windows")["browser_download_url"] = "https://example.com/x.exe"
        self.stays("unexpected address")

    def test_older_release(self):
        self.web.publish("Nosos", bump(self.tag, -1))
        self.stays("older")

    def withdraw(self, how: str) -> str:
        """The version on offer is withdrawn, and the one before is the latest."""
        old = bump(self.tag, -1)
        self.web.publish("Nosos", old)
        if how == "deleted":
            gone = self.web.history["Nosos"].pop(self.tag)
            for asset in gone["assets"]:
                self.web.files.pop(asset["browser_download_url"], None)
                self.web.sizes.pop(asset["browser_download_url"], None)
        else:
            self.web.history["Nosos"][self.tag][how] = True
        return old

    def goes_back(self, tag: str) -> list[str]:
        data, problems, back, _ = downloads.resolve(self.data, self.seen)
        self.assertEqual(data["apps"]["Nosos"]["tag"], tag)
        self.assertEqual(back, {"Nosos": self.tag})
        self.assertTrue(downloads.valid(data))
        return problems

    def test_withdrawn_release_goes_back(self):
        for how in ("deleted", "draft", "prerelease"):
            with self.subTest(how):
                self.setUp()
                self.assertEqual(self.goes_back(self.withdraw(how)), [])

    def test_withdrawn_release_skips_a_broken_older_one(self):
        older = bump(self.tag, -2)
        self.web.publish("Nosos", older)
        broken = self.withdraw("deleted")
        self.web.asset("Nosos", "linux")["state"] = "starter"
        self.assertRegex(self.goes_back(older)[0], f"went back to {older}.*{broken} has no")

    def test_withdrawn_release_with_a_broken_new_one(self):
        old = self.withdraw("prerelease")
        self.web.publish("Nosos", self.new)["assets"].remove(self.web.asset("Nosos", "macos"))
        self.assertRegex(self.goes_back(old)[0], "went back")

    def lose(self, listed: bool) -> str:
        """The macOS file of the version on offer does not answer."""
        url = self.data["apps"]["Nosos"]["files"]["macos"]["url"]
        del self.web.sizes[url]
        name = url.rsplit("/", 1)[-1]
        if not listed:
            release = self.web.history["Nosos"][self.tag]
            release["assets"] = [a for a in release["assets"] if a["name"] != name]
        return f"{self.tag} {name}"

    def test_lost_file_goes_back_only_the_second_time(self):
        old = self.withdraw("prerelease")
        self.web.history["Nosos"][self.tag]["prerelease"] = False
        sighting = self.lose(listed=False)
        self.stays("The next run goes back")
        self.assertEqual(downloads.resolve(self.data).lost, {"Nosos": sighting})
        for other in (sighting.replace("macos", "linux"), sighting.replace(self.tag, old, 1)):
            self.seen = {"Nosos": other}  # Something else was gone then.
            self.stays("The next run goes back")
        self.seen = {"Nosos": sighting}
        self.assertEqual(self.goes_back(old), [])
        self.assertEqual(downloads.resolve(self.data, self.seen).lost, {})

    def test_dead_download_that_github_lists_changes_nothing(self):
        for older_is_latest in (False, True):
            with self.subTest(older_is_latest):
                self.setUp()
                if older_is_latest:
                    self.web.publish("Nosos", bump(self.tag, -1))
                self.seen = {"Nosos": self.lose(listed=True)}
                self.stays("GitHub lists it" if older_is_latest else "does not answer: 404")
                self.assertEqual(downloads.resolve(self.data, self.seen).lost, {})

    def test_file_that_is_being_replaced(self):
        self.web.publish("Nosos", bump(self.tag, -1))
        self.web.back_to("Nosos", self.tag)
        url = self.data["apps"]["Nosos"]["files"]["macos"]["url"]
        size, assets = self.web.sizes[url], list(self.web.releases["Nosos"]["assets"])
        self.lose(listed=False)
        self.stays("has no")
        self.seen = downloads.resolve(self.data).lost
        self.assertTrue(self.seen)
        # An error in between forgets nothing, and is not a second sighting.
        self.web.down["api.github.com/repos/Hamza-Labs-Core/Nosos"] = 503
        self.stays("503")
        self.assertEqual(downloads.resolve(self.data, self.seen).lost, self.seen)
        self.web.down.clear()
        # The new file is there.
        self.web.sizes[url], self.web.releases["Nosos"]["assets"] = size, assets
        data, problems, back, lost = downloads.resolve(self.data, self.seen)
        self.assertEqual((data["apps"]["Nosos"]["tag"], problems, back, lost), (self.tag, [], {}, {}))

    def test_an_error_is_not_a_withdrawal(self):
        for how in ("deleted", "prerelease"):
            for part in ("Nosos/releases/tags", "Nosos/releases?per_page", "api.github.com/repos/Hamza-Labs-Core/Nosos"):
                for code in (403, 429, 500, 503):
                    if how == "prerelease" and "?" in part:
                        continue  # The release itself has answered already. See the next test.
                    with self.subTest(how=how, part=part, code=code):
                        self.setUp()
                        self.withdraw(how)
                        self.web.down[part] = code
                        self.stays(f"does not answer: {code}")

    def test_withdrawn_without_the_list(self):
        self.withdraw("prerelease")
        self.web.down["Nosos/releases?per_page"] = 403
        self.stays("does not answer: 403")

    def test_a_repository_that_is_gone_is_not_a_withdrawal(self):
        self.withdraw("deleted")
        self.web.down["Nosos/releases"] = 404
        self.stays("does not answer: 404")

    def test_two_answers_are_not_a_withdrawal(self):
        self.web.publish("Nosos", bump(self.tag, -1))
        self.web.down["Nosos/releases/tags"] = 404
        self.stays("two answers")

    def test_nothing_older_to_offer(self):
        del self.web.history["Nosos"][self.tag]
        self.web.releases["Nosos"] = {"message": "no"}
        self.web.publish("Rosoom", bump(self.data["apps"]["Rosoom"]["tag"]))
        data = self.stays("no complete older release")
        self.assertEqual(data["apps"]["Rosoom"]["tag"], bump(self.data["apps"]["Rosoom"]["tag"]))

    def test_github_is_down(self):
        self.web.down["github.com"] = 503
        data, problems, *_ = downloads.resolve(self.data)
        self.assertEqual(data, self.data)
        self.assertEqual(len(problems), 7)

    def test_unexpected_answer(self):
        self.web.releases["Nosos"] = {"message": "no"}
        self.stays("unexpected answer")

    def test_versions_are_numbers(self):
        self.assertGreater(downloads.version("v0.1.100"), downloads.version("v0.1.99"))


class Sites(Case):
    """The whole build, in a copy of the site folders."""

    def setUp(self):
        super().setUp()
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        root = Path(temp.name)
        site, sites, copies = root / "website", root / "sites", root / "guides"
        site.mkdir()
        for name in ("downloads.json", "wrangler.jsonc", "_headers", ".assetsignore"):
            shutil.copy(downloads.SITE / name, site)
        shutil.copytree(guides.COPIES, copies)
        # The pictures do not matter here, and they are most of the work.
        write = apps.write_files
        few = lambda folder, files, *a, **k: write(folder, {
            n: s for n, s in files.items() if not n.endswith((".webp", ".png"))}, *a, **k)
        for target, name, value in (
            (downloads, "DATA", site / "downloads.json"), (apps, "DATA", site / "downloads.json"),
            (apps, "SITE", site), (apps, "SITES_DIR", sites), (apps, "write_files", few),
            (guides, "COPIES", copies), (guides, "RECORD", copies / "guides.json"),
            (guides, "find", self.find), (guides, "fetch", self.fetch),
        ):
            patch = mock.patch.object(target, name, value)
            patch.start()
            self.addCleanup(patch.stop)
        guides.load.cache_clear()
        self.addCleanup(guides.load.cache_clear)
        self.trees = {}
        for app in APPS:
            entry = guides.record()[app.lower()]
            files = {p.relative_to(copies / app.lower()).as_posix(): p.read_bytes()
                     for p in (copies / app.lower()).rglob("*") if p.is_file()}
            self.trees[entry["tree"]] = files
        # The fake releases include the checked-in guide trees, even when
        # the working copies are ahead of the actual desktop releases.
        self.refs = {(app, self.data["apps"][app]["tag"]): guides.record()[app.lower()]["tree"] for app in APPS}

    def find(self, app, ref):
        if (app, ref) not in self.refs:
            raise SystemExit(f"{app} has no {ref}")
        return "c" * 40, self.refs[app, ref]

    def fetch(self, app, tree):
        return self.trees[tree]

    def new_guide(self, app: str, tag: str, change) -> None:
        files = change(dict(self.trees[guides.record()[app.lower()]["tree"]]))
        tree = guides.tree_hash(files)
        self.trees[tree] = files
        self.refs[app, tag] = tree

    def day(self, date) -> None:
        clock = mock.Mock(wraps=datetime.datetime)
        clock.now.return_value = datetime.datetime.combine(date, datetime.time(), datetime.timezone.utc)
        patch = mock.patch.object(publish.datetime, "datetime", clock)
        patch.start()
        self.addCleanup(patch.stop)

    def deploy(self, sites) -> None:
        for site in sites:
            self.web.live[publish.FOLDERS[site] + "state.json"] = publish.state_file(site).read_bytes()

    def forget(self, data, records) -> None:
        """A fresh checkout, which has only what was committed."""
        downloads.write(data)
        for slug, entry in records.items():
            shutil.rmtree(guides.COPIES / slug)
            for path, body in self.trees[entry["tree"]].items():
                dest = guides.COPIES / slug / path
                dest.parent.mkdir(parents=True, exist_ok=True)
                dest.write_bytes(body)
        guides.save_record(records)

    def test_new_release_goes_live_once_and_never_back(self):
        committed = downloads.read(), guides.record()
        sites, problems, _ = publish.prepare()
        self.assertEqual((sites, problems), (list(publish.FOLDERS), []))
        self.deploy(sites)

        # The sites from before the sitemaps have no dates. They are published once more.
        saved = dict(self.web.live)
        for address, body in saved.items():
            state = json.loads(body)
            del state["pages"]
            state["digest"] = "0" * 64
            self.web.live[address] = json.dumps(state).encode()
        self.assertEqual(publish.prepare(), (list(publish.FOLDERS), [], []))
        self.web.live = saved

        # Nothing is new: nothing is published, also on another day.
        first = datetime.date(2030, 1, 2)
        dates = lambda site: dict(re.findall(r"<loc>https://[^/]+/([^<]*)</loc><lastmod>([^<]+)</lastmod>",
                                             (publish.folder(site) / "sitemap.xml").read_text(encoding="utf-8")))
        before = dates("sites/nosos"), dates("sites/jadawel")
        self.day(first)
        self.assertEqual(publish.prepare(), ([], [], []))
        self.assertEqual((dates("sites/nosos"), dates("sites/jadawel")), before)
        self.assertEqual(publish.prepare(everything=True), (list(publish.FOLDERS), [], []))

        # A release and its guide are in every page that names them, without a script.
        self.web.publish("Nosos", self.new)
        self.web.publish(SETUP, "v9.8.7")
        def extra(files):
            for lang in ("en", "ar"):
                name = next(n for n in files if n.startswith(lang + "/01-"))
                files[name] += b"\nZebra42\n"
            return files
        self.new_guide("Nosos", self.new, extra)
        sites, problems, _ = publish.prepare()
        self.assertEqual((sites, problems), (list(publish.FOLDERS), []))
        page = lambda *p: apps.SITES_DIR.joinpath(*p).read_text(encoding="utf-8")
        entry = downloads.read()["apps"]["Nosos"]
        for html in (page("nosos", "index.html"), page("nosos", "ar", "index.html"),
                     (apps.SITE / "en/downloads/index.html").read_text(encoding="utf-8"),
                     (apps.SITE / "downloads/index.html").read_text(encoding="utf-8")):
            for file in entry["files"].values():
                self.assertIn(f'href="{file["url"]}"', html)
                self.assertIn(apps.mb_str(file["bytes"]), html)
            self.assertNotIn(f"/Nosos/releases/download/{self.tag}/", html)
        for file in (*entry["files"].values(), *downloads.read()["setup"]["files"].values()):
            self.assertIn(file["sha256"], html)
            self.assertIn(f'href="{file["url"]}"', html)
        self.assertIn("v9.8.7", html)
        for lang in ((), ("ar",)):
            self.assertIn("Zebra42", page("nosos", *lang, "guide", "start-here.html"))
            self.assertIn(self.new[1:], page("nosos", *lang, "guide", "index.html"))
        # The sitemap gives a new date only to the pages that say something new.
        nosos, jadawel = dates("sites/nosos"), dates("sites/jadawel")
        self.assertEqual({p for p, d in nosos.items() if d == "2030-01-02"},
                         {"", "ar/", "guide/", "ar/guide/", "guide/start-here", "ar/guide/start-here"})
        self.assertEqual(jadawel, before[1])
        self.assertIn('"softwareVersion":"%s"' % self.new[1:], page("nosos", "index.html"))
        self.deploy(sites)

        # GitHub is down, and the repository still has the older values.
        self.forget(*committed)
        self.web.down["github.com"] = 503
        sites, problems, _ = publish.prepare()
        self.assertEqual(sites, [])
        self.assertEqual(len(problems), 7)
        self.assertEqual(downloads.read()["apps"]["Nosos"]["tag"], self.new)
        self.assertIn("Zebra42", page("nosos", "guide", "start-here.html"))

    def test_app_with_a_bad_guide_waits_and_the_others_do_not(self):
        self.deploy(publish.prepare().sites)
        old = downloads.read()["apps"], guides.record()
        rosoom, shara2e7 = (bump(old[0][app]["tag"]) for app in ("Rosoom", "Shara2e7"))
        same = lambda files: files
        self.web.publish("Nosos", self.new)
        self.new_guide("Nosos", self.new, lambda f: {n: b for n, b in f.items() if not n.startswith("ar/01-")})
        self.web.publish("Jadawel", bump(old[0]["Jadawel"]["tag"]))  # It has no guide at all.
        self.web.publish("Rosoom", rosoom)
        self.new_guide("Rosoom", rosoom, same)
        self.web.publish("Shara2e7", shara2e7)
        self.new_guide("Shara2e7", shara2e7, same)
        sites, problems, fresh = publish.prepare()
        self.assertEqual((sites, fresh), (list(publish.FOLDERS), ["Shara2e7", "Rosoom"]))
        self.assertEqual([p.split()[0] for p in problems], ["Nosos", "Jadawel"])
        now = downloads.read()["apps"], guides.record()
        for app in ("Nosos", "Jadawel"):
            self.assertEqual(now[0][app], old[0][app])
            self.assertEqual(now[1][app.lower()], old[1][app.lower()])
        self.assertEqual((now[0]["Rosoom"]["tag"], now[1]["rosoom"]["ref"]), (rosoom, rosoom))

        # The guide of Rosoom breaks a check of the pages. Its version waits too.
        guides.load.cache_clear()
        self.forget({"web": False, "apps": old[0], "setup": downloads.read()["setup"]}, old[1])
        problems = publish.prepare(hold={"Rosoom"}).problems
        self.assertEqual(sorted(p.split()[0] for p in problems), ["Jadawel", "Nosos", "Rosoom"])
        now = downloads.read()["apps"], guides.record()
        self.assertEqual((now[0]["Rosoom"], now[1]["rosoom"]), (old[0]["Rosoom"], old[1]["rosoom"]))
        self.assertEqual((now[0]["Shara2e7"]["tag"], now[1]["shara2e7"]["ref"]), (shara2e7, shara2e7))

    def test_withdrawn_release_goes_back_and_stays_back(self):
        committed = downloads.read(), guides.record()
        self.deploy(publish.prepare().sites)
        before = bump(self.tag, -1)
        self.web.publish("Nosos", before)
        self.new_guide("Nosos", before, lambda files: files)
        self.web.history["Nosos"][self.tag]["prerelease"] = True
        rosoom = bump(committed[0]["apps"]["Rosoom"]["tag"])
        self.web.publish("Rosoom", rosoom)
        self.new_guide("Rosoom", rosoom, lambda files: files)
        sites, problems, _ = publish.prepare()
        self.assertEqual((sites, problems), (list(publish.FOLDERS), []))
        offered = lambda: (downloads.read()["apps"]["Nosos"]["tag"], guides.record()["nosos"]["ref"])
        self.assertEqual(offered(), (before, before))
        self.assertEqual(downloads.read()["apps"]["Rosoom"]["tag"], rosoom)
        self.deploy(sites)

        # The repository still has the withdrawn version. It does not come back, also when GitHub is down.
        self.forget(*committed)
        self.assertEqual(publish.prepare(), ([], [], []))
        self.assertEqual(offered(), (before, before))
        self.forget(*committed)
        self.web.down["github.com"] = 429
        self.assertEqual(publish.prepare().sites, [])
        self.assertEqual(offered(), (before, before))
        self.web.down.clear()

        # It is a full release again.
        self.web.history["Nosos"][self.tag]["prerelease"] = False
        self.web.back_to("Nosos", self.tag)
        self.forget(*committed)
        sites, problems, _ = publish.prepare()
        self.assertEqual((sites, problems, offered()), (list(publish.FOLDERS), [], (self.tag, self.tag)))

    def test_lost_file_is_remembered_between_runs(self):
        self.deploy(publish.prepare().sites)
        before = bump(self.tag, -1)
        self.web.publish("Nosos", before)
        self.web.back_to("Nosos", self.tag)
        self.new_guide("Nosos", before, lambda files: files)
        name = self.data["apps"]["Nosos"]["files"]["macos"]["url"].rsplit("/", 1)[-1]
        release = self.web.releases["Nosos"]
        release["assets"] = [a for a in release["assets"] if a["name"] != name]
        del self.web.sizes[self.data["apps"]["Nosos"]["files"]["macos"]["url"]]
        sites, problems, _ = publish.prepare()
        self.assertEqual((sites, len(problems)), (list(publish.FOLDERS), 1))
        self.assertEqual(downloads.read()["apps"]["Nosos"]["tag"], self.tag)

        # That publish stopped halfway, so the next run is the first one again.
        self.deploy(sites[:3])
        publish.prepare()
        self.assertEqual(downloads.read()["apps"]["Nosos"]["tag"], self.tag)
        self.deploy(sites)
        sites, problems, _ = publish.prepare()
        self.assertEqual(sites, list(publish.FOLDERS))
        self.assertRegex(problems[0], f"^Nosos went back to {before}")
        self.assertEqual((downloads.read()["apps"]["Nosos"]["tag"], guides.record()["nosos"]["ref"]), (before, before))

    def test_nothing_is_published_when_a_live_site_does_not_say_what_it_has(self):
        sites = publish.prepare().sites
        self.deploy(sites)
        address = publish.FOLDERS["sites/rosoom"] + "state.json"
        good = self.web.live[address]
        bad = json.loads(good)
        bad["downloads"]["apps"]["Nosos"]["files"]["windows"]["url"] = "https://example.com/x.exe"
        for body in (b"", b"<html>", b"{}", json.dumps(bad).encode()):
            with self.subTest(body[:20]), self.assertRaises(Problem):
                self.web.live[address] = body
                publish.prepare()
        self.web.live[address] = good
        self.web.down["rosoom.hamzalabs.dev"] = 503
        with self.assertRaises(Problem):
            publish.prepare()


if __name__ == "__main__":
    unittest.main()
