# Maktab & App Websites

Run `python scripts/site/apps.py` after changing copy, CSS, JS, screenshots, or `website/downloads.json`, and commit the regenerated files in `website/` and `sites/`.

## Structure

- `website/` (`maktab.hamzalabs.dev`), Arabic at `/` and English at `/en/`, with the same pages under both:
  - `/` (`website/index.html`) — main suite page
  - `/web/` (`website/web/index.html`) — Maktab on the web, with a link to the preview at `app.maktab.hamzalabs.dev`
  - `/downloads/` (`website/downloads/index.html`) — all apps, systems, sizes, versions, the SHA-256 of every file, and `Maktab Setup`
  - `/help/` (`website/help/index.html`) — common questions and keyboard shortcuts
  - `/bareed/` (`website/bareed/index.html`) — Bareed overview linking onward to `bareed.hamzalabs.dev`
  - `/404.html` and `/en/404.html` — shown for an address that does not exist
  - Old addresses with `?lang=en` or `?lang=ar` go to the page in that language
  - The language link remembers the choice in the browser. For someone who chose, `/` and `/en/` open in that language, because the apps link to `/`. Links from these sites lead where they say. Nobody else is sent on, search engines included
- `sites/<app>/` (`nosos`, `jadawel`, `shara2e7`, `rosoom`, `wathaeq`):
  - `/` (`sites/<app>/index.html`) — English app site at `https://<app>.hamzalabs.dev/`
  - `/ar/` (`sites/<app>/ar/index.html`) — Arabic app site at `https://<app>.hamzalabs.dev/ar/`

  - `/guide/` and `/ar/guide/` — the app's user guide, one page per file, with its own search
  - `/404.html` and `/ar/404.html` — shown for an address that does not exist
- `sites/bareed/` — only the guide. `bareed.hamzalabs.dev` itself is published from Bareed's repository; this Worker has routes for `/guide` and `/ar/guide` there, which run before it.

## Newest releases

The live sites follow the newest releases by themselves. No commit is needed.

- `.github/workflows/website.yml` runs every hour, on a push to `main` that changes `website/` or `sites/`, and by hand. It runs `scripts/site/publish.py`, which reads the newest release of each app and of Maktab Setup, builds the sites, and publishes only the sites that changed. By hand, it publishes all of them.
- A release counts when it is published, is not a draft or a pre-release, has every file, every file answers, and every checksum agrees with `SHA256SUMS` or `release.json` and with GitHub. Otherwise the sites keep the version they have, and the run fails after publishing the rest, so that someone looks.
- A site does not go back to an older version just because the latest release is older. It goes back when GitHub clearly says that the version on offer was withdrawn: deleted, turned into a draft or a pre-release, or left without one of its files in two runs in a row. Then the newest complete older release is offered, with its guide. An error, a rate limit or a timeout changes nothing.
- An app that has trouble keeps its version and never holds back the others. Each site publishes `state.json` (`/guide/assets/state.json` for Bareed) with the versions it has and the ones that were withdrawn. It is never committed.
- A version and its guide go together. When the guide of a new release is missing or breaks a check, the app keeps its version and its guide, and the run fails after publishing the rest.
- To go back by hand: on GitHub, edit the bad release and tick "Set as a pre-release" (or delete the release). Then run "Publish website" by hand, or wait for the next hourly run. The app goes back to the newest complete older release. To offer it again, untick it and run the workflow again. Changing `website/downloads.json` is not enough, because the live sites know the newer version.
- Do not re-run only the failed jobs of an old run. Its stored files can be older than the sites, so it refuses. Choose "Re-run all jobs", or run the workflow again.
- `website/downloads.json` in the repository is what a build starts from. The downloads workflow refreshes it every 6 hours in a pull request.
- Pictures and descriptions of features do not change by themselves. A person updates them in a pull request.
- Test these rules: `python scripts/site/test_publish.py`

## Search engines and share previews

- Each language of a page has its own address, title and description. `scripts/site/seo.py` writes the canonical link, the language pairs, the share preview, the structured data, `robots.txt` and the sitemaps.
- Structured data says only what the page shows. Questions are read from the page itself, and versions from the releases. No ratings or reviews.
- `publish.py` puts a date in the sitemap for each page: the day it last changed in what it says. The sitemaps in the repository have no dates.
- Titles and descriptions are next to each page's words in `apps.py` (`title_ar`, `desc_ar`, ...). Use words that people search for, only where they are true.
- `python scripts/site/check_seo.py` checks all of this, and `check.py` runs it too.
- Share pictures: `img/og-<app>-<ar|en>.png`. `python scripts/site/artwork3d.py --suite-card` makes the two for Maktab.

## User guides

Each app writes its guide in its own repository, in `docs/guide/{en,ar}/NN-slug.md`. Change the words there, never here.

- `scripts/site/guides/` has an exact copy of each guide, and `guides.json` records where it came from: `ref`, `commit` and the Git `tree` of the folder. A build reads only these copies, and stops when a copy differs from its recorded tree.
- `python scripts/site/guides.py --refresh` copies the guide of the released version, the tag in `website/downloads.json`. An app whose release has no guide yet uses its `main` branch, recorded as a commit, and changes to the release by itself in the first refresh after a release has it. The scheduled downloads workflow runs this every 6 hours.
- A new guide that is broken (a dead link, a page in one language only) is not taken. The refresh warns and keeps the previous copy.
- `python scripts/site/guides.py --refresh Rosoom=refs/pull/70/head` records a guide from a pull request, for an app that has none on `main`. It is checked but never published.
- Pictures: write `![description](../img/name-dark.webp)`, and put `name-dark.webp`, `name-dark@2x.webp`, `name-light.webp` and `name-light@2x.webp` in `docs/guide/img/` (or `docs/guide/{en,ar}/img/`, written `img/name-dark.webp`). WebP or PNG. The page shows the pair that matches the theme.

## Commands

- Regenerate all sites: `python scripts/site/apps.py`
- Verify generated files are up to date: `python scripts/site/apps.py --check`
- Refresh GitHub release data & regenerate: `python scripts/site/downloads.py --refresh`
- Import new captures from GitHub Actions: `python scripts/site/pictures.py [--app Nosos] [--artifact Nosos=123] [--check]`
- Run full checks (freshness, live HTTP HEAD, document luminance, Playwright matrix, contrast, axe-core): `python scripts/site/check.py`

- Check the guides alone, all or some: `python scripts/site/check_guides.py [nosos ...]`

## Picture rules

All canonical captures live in `scripts/site/img/` with stable names (`<app>-<ar|en>-<dark|light>.webp` plus named view captures such as `nosos-report-*`, `rosoom-detail-*`, `shara2e7-slide{2,3,4}-*`). Dark captures must show dark documents inside (center document-area mean luma < 100); light captures must show light documents (> 190).

## Updating pictures

Use both languages (`ar`, `en`) and themes (`dark`, `light`) for each view.

- Refresh the Rosoom editor and approval diagram together with `python scripts/site/pictures.py --local Rosoom=CAPTURES --rosoom-detail`. Use captures from 0.1.9 or newer for the zoomed diagram. The four `editor-{lang}-detail-{theme}@2x.png` files are 2880x1800.
- Import Bareed with `python scripts/site/pictures.py --local Bareed=CAPTURES`. The inbox, calendar, rules and compose windows require `{view}-{lang}-{theme}.png` at 2880x1800. The generator switches to the complete set together.
