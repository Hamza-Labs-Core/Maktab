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

## Reading the results

The public table rounds GUI medians to the nearest 50 ms and PSS to
whole MiB. A median at the first 50 ms sample gives no information on
the order in which two programs reached that sample. CLI medians use
whole milliseconds. The technical section retains the raw precision
for verification, alongside a table of excluded pixel transfer times.
The GUI time still includes scheduling and window eligibility checks.

## Timing protocol

* Each program gets a separate first opening of the small input (the
  20-page input for batch), then an excluded warmup on every input.
  See raw.json first for those single observations. They include setup,
  shared cache effects and possible earlier CLI activity in the PDF job.
  They are not controlled cold starts. Profiles and caches persist.
  Seed 413 shuffles programs and the size order in each of ten rounds.
  Report median and full range within each job, never pool runners.
* Launch a fresh process on Xvfb at 1600 by 1200 with Openbox. Schedule
  captures at multiples of 50 ms from launch for every program. Skip
  missed deadlines. Under the X server grab, record captured_ms immediately
  before requesting pixels and capture_end_ms on reply. The first stamp
  supplies the elapsed time. Record settled_ms and settled_end_ms in
  the same way for the second frame. All four are relative to launch.
  A worker analyses frames in order while the sampler continues on its
  original schedule. The first passing frame supplies the time. A single
  tick can account for small differences. At one second after capture, sum process
  tree PSS. Require the same content again, close via Alt+F4 and require
  exit zero. A timeout, disappearing window, known truncation banner or
  nonzero exit invalidates the job. Inspect stop and settled evidence
  for other import warnings before publication. These checks cannot
  prove that an application silently preserved every off-screen object.
* On the isolated display, require one visible managed window with focus.
  Read its XRes client PID (falling back to _NET_WM_PID) and require
  the launcher or a live descendant. A launcher that exits early fails.
  Reject extra managed clients and visible override-redirect windows that
  belong to the process tree or overlap the client. Check stacking and
  read the client drawable under an X server grab. Paste only its pixels
  into a black 1600 by 1200 frame at the client position. At the settled
  check require the same XID, PID, rectangle and unobscured content.
  The JSON next to each frame records launcher, owner, region and timestamps.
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
  if half remains. Isolate glyphs before resampling with luminance below
  145. Remove long spreadsheet rules, crop diagram labels inside their
  borders and compare the title or document lines outside the marker.
  CLI checks use the invariant row prefix to allow different page numbers.
  Normalize by band size to 160 by 72, blur with a 1.5 pixel Gaussian and
  require a soft Dice score of at least 0.65 for every program. Allow
  two pixels of horizontal rounding error. Reference masks come from the
  reviewed small trial-zero images in [the previous run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51029527139).
  The command line tools share one reference. Use unscaled, lossless Xvfb
  images. Postprocessing such as blurring can change marker edges and
  cause false negatives even if the glyphs still look legible. Spreadsheet headers clipped
  by an infobar use band width to estimate row height.
  This measures visible content at default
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

## Paired spreadsheet diagnostic

After the XLSX job, run the original whole-screen colour detector and
the previous crop detector once each in ten shuffled pairs on the same
99,000-row fixture, binary, VM and warm profile. Preserve their historical
timestamp conventions. Reject frames that fail the new content test.
Keep the results in paired.json outside the published benchmark. These
measure the effect of the two polling procedures, not a cold launch or
a comparison between different releases. CPU time is cumulative process
user plus system time at detection and can overlap elapsed time.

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
to verify inputs, sample sets and the presence of stop frames. In the locked
environment run `python replay.py DIRECTORY/office-docx` with each timing
directory as an argument to verify crops, content and client boundaries.
Keep office-xlsx/paired.json under results/raw/ for the diagnostic table. Inspect
each program, format and size, with the settled images alongside the stop
frames. Reject any warning, partial import, wrong file or obscured document.
Copy performance.json and office-sizes/packages.json into results/ and
results/raw/ respectively, and each timing job's raw.json into
results/raw/office-TASK.json. Copy clients.json into results/frames/. Retain trial zero in results/frames/TASK/ and update the frame SHA-256 manifest.
Run `python report.py` followed by `python check.py`. Review Arabic
observations separately because the rendering criteria require human
judgment. The archived Arabic grades identify their own runner and build.

To reproduce the three boundary cases in a separate Actions run, use the
archived stress inputs or set the final workloads in office.py to 20000
DOCX paragraphs, 1000 slides and 100000 spreadsheet rows. These files are
excluded from the matched timings. Do not substitute boundary files into published trials.
Run test_timing.py in the locked environment for the thumbnail strips,
scattered colors, missing text, truncation and failed process regressions.

## Round trips and references

The PR job also runs the tests of two checks for a file that a program
saved. Neither starts a program, and neither needs a package.

* `python3 roundtrip.py before.pptx after.pptx --touched ppt/slides/slide1.xml`
  compares two OOXML, VSDX or OpenDocument packages. A part that the edit
  did not touch must be the same as XML or byte for byte. A touched part must
  keep its slide timing, the masters and connection points of its shapes, its
  connectors, its pivot caches, the fields, source and place of a PivotTable,
  and the links from a sheet to one. Links, content types and the package rules
  are checked as well. Repeat `--warned KIND` for each loss that the program
  told the person about. The check fails on a loss without a warning and on a
  warning without a loss. It prints kinds and the part names that every
  such file has, never content. Any other name, such as that of a picture, is
  printed as its number among the sorted names of the package.
* `python3 calc.py write out/` writes a workbook and a presentation. Open
  them, let the program calculate, save, and run `calc.py formulas` or
  `calc.py layout` on the result. The references in `oracles/` are worked out
  again from the definitions in test_calc.py. The output names a cell or a
  reference shape and what kind of difference there is, without the values,
  formulas or positions in the file.

No measurement of a released program with these checks is published yet.
