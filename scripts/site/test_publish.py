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
        self.releases, self.files, self.sizes, self.live, self.down = {}, {}, {}, {}, set()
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
        return self.releases[repo]

    def asset(self, repo: str, part: str) -> dict:
        return next(a for a in self.releases[repo]["assets"] if part in a["name"])

    def get(self, url: str, method: str = "GET", token: str | None = None) -> tuple[dict, bytes]:
        def refuse(code):
            raise Problem(f"{url} does not answer: {code}") from urllib.error.HTTPError(url, code, "", None, None)
        if any(part in url for part in self.down):
            refuse(503)
        if m := re.fullmatch(r"https://api\.github\.com/repos/Hamza-Labs-Core/([\w-]+)/releases/latest", url):
            return {}, json.dumps(self.releases[m[1]]).encode()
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
    def stays(self, reason: str):
        data, problems = downloads.resolve(self.data)
        self.assertEqual(data["apps"]["Nosos"], self.data["apps"]["Nosos"])
        self.assertEqual(len(problems), 1, problems)
        self.assertRegex(problems[0], "^Nosos stays at .*" + reason)
        self.assertTrue(downloads.valid(data))
        return data

    def test_new_release_is_used(self):
        for repo in [*APPS, SETUP]:
            old = (self.data["apps"].get(repo) or self.data["setup"])["tag"]
            self.web.publish(repo, bump(old))
        data, problems = downloads.resolve(self.data)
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
        self.web.down.add(f"NososSetup-{self.new[1:]}")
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

    def test_github_is_down(self):
        self.web.down.add("github.com")
        data, problems = downloads.resolve(self.data)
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
        self.refs = {(app, guides.record()[app.lower()]["ref"]): guides.record()[app.lower()]["tree"] for app in APPS}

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
        sites, problems = publish.prepare()
        self.assertEqual((sites, problems), (list(publish.FOLDERS), []))
        self.deploy(sites)

        # Nothing is new: nothing is published, also on another day.
        first = datetime.date(2030, 1, 2)
        dates = lambda site: dict(re.findall(r"<loc>https://[^/]+/([^<]*)</loc><lastmod>([^<]+)</lastmod>",
                                             (publish.folder(site) / "sitemap.xml").read_text(encoding="utf-8")))
        before = dates("sites/nosos"), dates("sites/jadawel")
        self.day(first)
        self.assertEqual(publish.prepare(), ([], []))
        self.assertEqual((dates("sites/nosos"), dates("sites/jadawel")), before)
        self.assertEqual(publish.prepare(everything=True), (list(publish.FOLDERS), []))

        # A release and its guide are in every page that names them, without a script.
        self.web.publish("Nosos", self.new)
        self.web.publish(SETUP, "v9.8.7")
        def extra(files):
            for lang in ("en", "ar"):
                name = next(n for n in files if n.startswith(lang + "/01-"))
                files[name] += b"\nZebra42\n"
            return files
        self.new_guide("Nosos", self.new, extra)
        sites, problems = publish.prepare()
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
        self.web.down.add("github.com")
        sites, problems = publish.prepare()
        self.assertEqual(sites, [])
        self.assertEqual(len(problems), 7)
        self.assertEqual(downloads.read()["apps"]["Nosos"]["tag"], self.new)
        self.assertIn("Zebra42", page("nosos", "guide", "start-here.html"))

    def test_broken_guide_does_not_hold_back_the_release(self):
        self.deploy(publish.prepare()[0])
        self.web.publish("Nosos", self.new)
        self.new_guide("Nosos", self.new, lambda f: {n: b for n, b in f.items() if not n.startswith("ar/01-")})
        old = guides.record()["nosos"]
        sites, problems = publish.prepare()
        self.assertEqual(sites, list(publish.FOLDERS))
        self.assertEqual(len(problems), 1)
        self.assertIn("the guide of " + self.new, problems[0])
        self.assertEqual(guides.record()["nosos"], old)
        self.assertEqual(downloads.read()["apps"]["Nosos"]["tag"], self.new)

    def test_nothing_is_published_when_a_live_site_does_not_say_what_it_has(self):
        sites, _ = publish.prepare()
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
        self.web.down.add("rosoom.hamzalabs.dev")
        with self.assertRaises(Problem):
            publish.prepare()


if __name__ == "__main__":
    unittest.main()
