# Released Linux office applications

Run **Office measurements** from GitHub Actions on ubuntu-24.04. The manual
workflow runs independent jobs with a 19 minute limit. The PR job checks
only this directory and never launches an application. Download the
office-* artifacts and keep their subdirectories separate. Each timing
artifact contains raw.json (in execution order, zero-based trial, input
SHA-256, runner image, CPU and versions), timings.json and the inputs and
first-trial pictures. Release assets are pinned by SHA-256 in releases.json.
Ubuntu updates can change distro packages. See packages.json and raw.json
for the versions actually measured. The jobs use public, synthetic data.

## Timing protocol

* Within each format and size a seeded shuffle selects the order for each of
  ten complete rounds on one VM. Report median and full min–max range.
  Compare within a job only. No pooled scores across runners or file types.
* GUI tests launch a fresh process with the path. On the same Xvfb display
  and Openbox configuration, poll the whole screen every 25 ms plus capture
  and processing time. Require all three fixture colors within 7 RGB levels
  over more than 15 pixels each after nearest-neighbor sampling to 400×300.
  Check the screen is clear before launch. Inspect the first-trial images.
  This measures first visible content, which can include a preview. It does
  not establish completion of background layout or keyboard readiness.
  A second later sum proportional set size (PSS) for the process tree.
  Close via Alt+F4 and wait for exit. Fail on missing marker or stuck window.
  Default zoom and window dimensions vary. Profiles and the OS cache persist.
* PDF fixtures have 1, 200 and 2,000 letter pages of vector shapes and text.
  DOCX uses 20, 2,000 and 20,000 paragraphs, XLSX uses 100, 10,000 and
  100,000 rows of five numbers, PPTX uses 1, 100 and 1,000 slides.
  Size names describe logical workload. Repeated content compresses well.
* CLI tests time process launch through PNG writes and exit at 72 dpi.
  A separate 20-page PDF exercises batch export. Check page count, dimensions
  and markers outside the timer. Use released Wathaeq, mutool and pdftoppm
  executables only. No linked libraries from competitors. These timings
  include PNG encoding and startup and cannot be compared with GUI times.
* Download bytes and unpacked regular-file bytes are exact counts of
  distribution payloads. Repeating byte counts would not estimate speed.
  No filesystem block rounding, symlinks, shared system packages, post-install
  changes or user data. LibreOffice counts core/common/writer/calc/impress/draw.
  Poppler's utilities depend on a separate library. Bareed ships a setup
  archive. These counts cannot establish installed footprint or a fair
  ranking across package types.

## Arabic review

Read expected.json before opening the pictures. The logical strings and
criteria are in fixtures.py. Apply [UAX #9](https://www.unicode.org/reports/tr9/)
W1–W7, N0–N2, I1–I2 and L1–L4 to the RTL paragraphs. Compare joining
and mark placement against the clusters in Noto Naskh Arabic. For OOXML
use ECMA-376 part 1 WordprocessingML bidi, bidiVisual, cols, jc, bCs and
iCs, DrawingML rtl and SpreadsheetML readingOrder. Elongation is one
justification technique, not a required glyph sequence. Inspect actual
output rather than inferring quality from the font name. The same open
fonts are installed on the VM. Renderers may substitute or synthesize
faces. The Hijri date is literal text, not a calendar calculation.

Use yes for all visible criteria met, partly for a specific visible defect
with some correct content, no for a missing or incorrect result, and
not verified for hidden, ambiguous or untested output. Record image path
and observation per case. Compare PDF text extraction in logical order
after removing directional controls and normalizing whitespace. Inspect
punctuation and numerals too. A PDF raster alone says nothing about copy
order. The PDF input is the Writer export of the original DOCX. It can
inherit layout defects, so judge PDF viewers against the encoded page.

## Limits

No true cold-cache or comparable blank usable window probe. Some viewers
require an input. No common released recalculation command with an observable
completion event. No mail/account workload for Thunderbird or Bareed.
Microsoft Office, Acrobat, WPS and Google are **not measured**. This test has
no equivalent freely installable Linux desktop configuration for them.
No PDFium library timing against a process. LibreOffice and ONLYOFFICE
are not used as drawio renderers. A failed capture is never a zero time.
