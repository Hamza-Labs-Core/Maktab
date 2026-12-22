# Maktab & App Websites

Run `python scripts/site/apps.py` after changing copy, CSS, JS, screenshots, or `website/downloads.json`, and commit the regenerated files in `website/` and `sites/`.

## Structure

- `website/` (`maktab.hamzalabs.dev`):
  - `/` (`website/index.html`) — main suite page
  - `/web/` (`website/web/index.html`) — Maktab on the web (in development)
  - `/downloads/` (`website/downloads/index.html`) — all apps, systems, sizes, versions, SHA-256 verification, and automatic `Maktab Setup` banner when `setupRepo` is set
  - `/help/` (`website/help/index.html`) — common questions and keyboard shortcuts
  - `/bareed/` (`website/bareed/index.html`) — Bareed overview linking onward to `bareed.hamzalabs.dev`
- `sites/<app>/` (`nosos`, `jadawel`, `shara2e7`, `rosoom`, `wathaeq`):
  - `/` (`sites/<app>/index.html`) — English app site at `https://<app>.hamzalabs.dev/`
  - `/ar/` (`sites/<app>/ar/index.html`) — Arabic app site at `https://<app>.hamzalabs.dev/ar/`

## Commands

- Regenerate all sites: `python scripts/site/apps.py`
- Verify generated files are up to date: `python scripts/site/apps.py --check`
- Refresh GitHub release data & regenerate: `python scripts/site/downloads.py --refresh`
- Import new captures from GitHub Actions: `python scripts/site/pictures.py [--app Nosos] [--artifact Nosos=123] [--check]`
- Run full checks (freshness, live HTTP HEAD, document luminance, Playwright matrix, contrast, axe-core): `python scripts/site/check.py`

## Picture rules

All canonical captures live in `scripts/site/img/` with stable names (`<app>-<ar|en>-<dark|light>.webp` plus named view captures such as `nosos-report-*`, `rosoom-detail-*`, `shara2e7-slide{2,3,4}-*`). Dark captures must show dark documents inside (center document-area mean luma < 100); light captures must show light documents (> 190).

## Pending pictures

Use both languages (`ar`, `en`) and themes (`dark`, `light`) for each view.

- Rosoom uses the full editor and compact window. The separate detail view is missing. Only after approval, import the corrected set with `python scripts/site/pictures.py --local Rosoom=CAPTURES --rosoom-detail`. This requires four `editor-{lang}-detail-{theme}@2x.png` files at 2880x1800 alongside the full and compact windows. Never crop the full window to fill this slot.
- Import Bareed with `python scripts/site/pictures.py --local Bareed=CAPTURES`. The inbox, calendar, rules and compose windows require `{view}-{lang}-{theme}.png` at 2880x1800. The generator switches to the complete set together.
