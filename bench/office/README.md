# Released Linux office applications

Run **Office measurements** from GitHub Actions on ubuntu-24.04. The manual
workflow runs independent jobs with a 35 minute limit. The PR job checks
only this directory and never launches an application. Download the
office-* artifacts and keep their subdirectories separate. Each timing
artifact contains raw.json (in execution order, zero-based trial, input
SHA-256, runner image, CPU and versions), timings.json and the inputs and
each stop frame, plus the settled frame from the PSS sample. The batch
export checks every page and retains one representative PNG per trial. Release assets are pinned by SHA-256 in releases.json.
Ubuntu updates can change distro packages. See packages.json and raw.json
for the versions actually measured. The jobs use public, synthetic data.

## Timing protocol

* Each program gets a separate first opening of the small input (the
  20-page input for batch), then an excluded warmup on every input.
  See raw.json first for those single observations. They include setup,
  shared cache effects and possible earlier CLI activity in the PDF job.
  They are not controlled cold starts. Profiles and caches persist.
  Seed 413 shuffles programs and the size order in each of ten rounds.
  Report median and full range within each job, never pool runners.
* Launch a fresh process on Xvfb at 1600 by 1200 with Openbox. Poll at
  25 ms plus screen capture and processing time. Time to the capture
  of the first passing frame. At one second after capture, sum process
  tree PSS. Require the same content again, close via Alt+F4 and require
  exit zero. A timeout, disappearing window, known truncation banner or
  nonzero exit invalidates the job. Inspect stop and settled evidence
  for other import warnings before publication. These checks cannot
  prove that an application silently preserved every off-screen object.
* Calibrate the fixed canvas rectangles in timing.py on the previous
  full desktop reference frames, in pixels from the upper left. Nosos
  and Wathaeq start to the right of the page rail. Shara2e7 ends before
  its right slide rail. Impress and ONLYOFFICE slides start after their
  left rails. ONLYOFFICE documents and sheets have no slide rail. Use the
  visible grid for all sheet programs. Crop qpdfview to its viewport
  and both diagram editors between their tool panes. Recheck the crops
  after UI or runner changes. CLI images use the complete page.
* Apply the same test inside each crop. At half resolution require
  ordered, aligned pink, green and blue rectangles with comparable
  widths, at least 80% fill within seven RGB levels, gaps at most 32%
  of one band, and the expected aspect ratio (spreadsheet cells are
  squarer). Allow the last band to be clipped at the viewport edge
  if half remains. Require dark ink on a light field below the marker,
  or above for the slide title. This measures visible content at default
  zoom, with different window sizes and controls. It cannot establish
  editing readiness or completion of background layout.
* PDF fixtures have 1, 200 and 2,000 letter pages of vector shapes and text.
  DOCX uses 20, 2,000 and 6,000 paragraphs, XLSX uses 100, 10,000 and
  99,000 rows of five numbers, PPTX uses 1, 100 and 500 slides.
  drawio has 1, 20 or 60 pages with 20 nodes per page.
  Size names describe logical workload. Repeated content compresses well.
* CLI tests time process launch through PNG writes and exit at 72 dpi.
  A separate 20-page PDF exercises batch export. Check page count, dimensions
  and markers outside the timer. Use released Wathaeq, mutool and pdftoppm
  executables only. No linked libraries from competitors. These timings
  include PNG encoding and startup and cannot be compared with GUI times.
* Download bytes and unpacked regular-file bytes are exact counts of
  distribution payloads. Repeating byte counts would not estimate speed.
  No filesystem block rounding, symlinks, shared system packages, post-install
  changes or user data. LibreOffice 26.8.3 counts the official SHA-256-checked tarball and
  the regular files it contains (mostly DEBs, still compressed).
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
DesktopEditors means ONLYOFFICE Desktop Editors. Its default editing
window has more UI to initialize than our viewers and LibreOffice --view.
Read those figures as launch-to-content times for these launch modes.


## Collect and review

The collect job creates a performance artifact. To verify it independently,
download all artifacts from one manual run using
`gh run download RUN_ID -R Hamza-Labs-Core/Maktab -D evidence`.
From this folder run `python3 collect.py evidence` with Python 3.11 or newer.
This verifies the input hashes and ten trials per reported row and writes
performance.json. A yes in performance means the measurement was obtained.
Units are in feature and the numeric results are in note. Exclude a pair
if either screenshot shows truncation, a modal blocking content or the
wrong document. Keep the failed files for reproduction.

The Arabic job also writes copy-order.json. It compares each original
line against the remaining logical text, normalizing Unicode NFC,
format controls and whitespace. A missing space or a displaced mark
counts as a mismatch. It checks the Wathaeq export-text command on the
Writer PDF and Poppler pdftotext on all four LibreOffice exports.

Generated Office packages and Writer PDFs may include creation timestamps.
For byte-identical reruns, reuse the original input from each Actions
artifact and its digest. For a fresh run, the comparison always uses one
generated file for all applications in a round. The initial release was
run with a temporary branch-only push trigger because GitHub discovers
manual workflows from the default branch. The final workflow has only
manual and path-filtered pull request triggers.

Review the new office-arabic images against expected.json, then write
arabic-rendering.json using the checked-in results as a schema example.
Use the new run URL, version, image filename and date for each observation.
Do not transfer judgments from old screenshots. The current performance snapshot comes from one dispatch. The earlier
Arabic visual grades retain their own source evidence.
Each comparison uses one job. See results/report.md for exclusions, exact
versions and reproduction files. Package hashes are in results/raw/packages.json.
The PR check validates the snapshot without network access after checkout.

To refresh the timing snapshot, download the eight office-* artifacts from
the same dispatch into a single directory. Run `python collect.py DIRECTORY`
to verify inputs, sample sets and the presence of stop frames. Inspect
each program, format and size, with the settled images alongside the stop
frames. Reject any warning, partial import, wrong file or obscured document.
Copy performance.json and office-sizes/packages.json into results/ and
results/raw/ respectively, and each timing job's raw.json into
results/raw/office-TASK.json. Retain trial zero in results/frames/TASK/.
Run `python report.py` followed by `python check.py`. Review Arabic
observations separately because the rendering criteria require human
judgment. The archived Arabic grades identify their own runner and build.

To reproduce the three boundary cases in a separate Actions run, use the
archived stress inputs or set the final workloads in office.py to 20000
DOCX paragraphs, 1000 slides and 100000 spreadsheet rows. These files are
excluded from the matched timings. Do not substitute boundary files into published trials.
Run test_timing.py in the locked environment for the thumbnail strips,
scattered colors, missing text, truncation and failed process regressions.
