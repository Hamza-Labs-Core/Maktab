# Office measurements · 22 December 2026

## Public summary

Each median covers ten warm launches with synthetic files on a GitHub-hosted Ubuntu 24.04 runner. We sampled every 50 ms to see when each program showed the first content in the main document area. LibreOffice ran in view mode. Default zoom and window sizes differ. Memory is process-tree proportional set size (PSS) about one second after first content. We timed PDF to PNG separately at 72 dpi.

### First content and memory

Times are rounded to the nearest 50 ms and memory to whole MiB. A first-sample result gives no finer timing. Compare within a format only.

| Format | Program | Small | Large | Very large |
|---|---|---|---|---|
| DOCX | ONLYOFFICE | 2,300 ms, 574 MiB | 2,600 ms, 585 MiB | 2,800 ms, 628 MiB |
| DOCX | LibreOffice | 1,000 ms, 297 MiB | 1,050 ms, 310 MiB | 1,100 ms, 335 MiB |
| DOCX | Nosos | 100 ms, 34 MiB | 200 ms, 53 MiB | 400 ms, 92 MiB |
| XLSX | ONLYOFFICE | 2,650 ms, 573 MiB | 2,750 ms, 576 MiB | 3,100 ms, 578 MiB |
| XLSX | Jadawel | 100 ms, 36 MiB | 100 ms, 52 MiB | 500 ms, 115 MiB |
| XLSX | LibreOffice | 750 ms, 214 MiB | 800 ms, 216 MiB | 1,450 ms, 221 MiB |
| PPTX | ONLYOFFICE | 3,150 ms, 567 MiB | 3,450 ms, 588 MiB | 4,000 ms, 633 MiB |
| PPTX | LibreOffice | 1,150 ms, 217 MiB | 1,400 ms, 272 MiB | 2,850 ms, 496 MiB |
| PPTX | Shara2e7 | 100 ms, 44 MiB | 100 ms, 44 MiB | 100 ms, 46 MiB |
| DRAWIO | Rosoom | at the first 50 ms sample, 50 MiB | at the first 50 ms sample, 51 MiB | at the first 50 ms sample, 52 MiB |
| DRAWIO | draw.io Desktop | 1,250 ms, 479 MiB | 1,300 ms, 483 MiB | 1,300 ms, 499 MiB |
| PDF | Wathaeq | 100 ms, 40 MiB | 100 ms, 41 MiB | 100 ms, 49 MiB |
| PDF | qpdfview | 200 ms, 42 MiB | 200 ms, 44 MiB | 300 ms, 62 MiB |

In the [preceding run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51029527139), Wathaeq and qpdfview differed by less than one sampling step on the small PDF. The latest run recorded a larger gap.

### PDF to PNG

The first three timings cover the first page only. The batch includes every page. Times include command startup, encoding, writing and exit.

| Program | 1-page file | 200-page file | 2,000-page file | 20-page batch |
|---|---:|---:|---:|---:|
| MuPDF | 13 ms | 14 ms | 24 ms | 157 ms |
| Poppler | 51 ms | 51 ms | 53 ms | 792 ms |
| Wathaeq | 17 ms | 19 ms | 41 ms | 184 ms |

## Technical measurements

| Measure | Program | Version | Median and full range or exact bytes | Evidence |
|---|---|---|---|---|
| download bytes | Rosoom | v0.1.5 | 20457866 bytes, distribution payload only, excludes system dependencies | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| unpacked bytes | Rosoom | v0.1.5 | 54080751 bytes, distribution payload only, excludes system dependencies | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| download bytes | DesktopEditors | v10.0.0 | 279357060 bytes, distribution payload only, excludes system dependencies | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| unpacked bytes | DesktopEditors | v10.0.0 | 1089774174 bytes, distribution payload only, excludes system dependencies | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| download bytes | Bareed | v0.6.58 | 54937199 bytes, distribution payload only, excludes system dependencies | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| unpacked bytes | Bareed | v0.6.58 | 67585368 bytes, distribution payload only, excludes system dependencies | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| download bytes | Nosos | v0.1.7 | 21239808 bytes, distribution payload only, excludes system dependencies | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| unpacked bytes | Nosos | v0.1.7 | 56052807 bytes, distribution payload only, excludes system dependencies | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| download bytes | Wathaeq | v0.1.7 | 19408613 bytes, distribution payload only, excludes system dependencies | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| unpacked bytes | Wathaeq | v0.1.7 | 56581431 bytes, distribution payload only, excludes system dependencies | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| download bytes | drawio-desktop | v33.0.6 | 128939824 bytes, distribution payload only, excludes system dependencies | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| unpacked bytes | drawio-desktop | v33.0.6 | 374120901 bytes, distribution payload only, excludes system dependencies | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| download bytes | Jadawel | v0.1.8 | 20300718 bytes, distribution payload only, excludes system dependencies | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| unpacked bytes | Jadawel | v0.1.8 | 47680679 bytes, distribution payload only, excludes system dependencies | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| download bytes | Shara2e7 | v0.1.7 | 20221683 bytes, distribution payload only, excludes system dependencies | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| unpacked bytes | Shara2e7 | v0.1.7 | 52918959 bytes, distribution payload only, excludes system dependencies | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| download bytes | Poppler | 24.02.0-1ubuntu9.11 | 211678 bytes, distribution payload only, excludes system dependencies | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| unpacked bytes | Poppler | 24.02.0-1ubuntu9.11 | 707232 bytes, distribution payload only, excludes system dependencies | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| download bytes | MuPDF | 1.23.10+ds1-1build3 | 49338050 bytes, distribution payload only, excludes system dependencies | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| unpacked bytes | MuPDF | 1.23.10+ds1-1build3 | 88448282 bytes, distribution payload only, excludes system dependencies | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| download bytes | LibreOffice | 26.8.3 | 221377373 bytes, distribution payload only, excludes system dependencies | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| unpacked bytes | LibreOffice | 26.8.3 | 221325252 bytes, distribution payload only, excludes system dependencies | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| small DOCX first content ms | Nosos | v0.1.7 | median 103.485, range 103.252–103.799, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| small DOCX PSS bytes | Nosos | v0.1.7 | median 35740672.000, range 35486720.000–41214976.000, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| small DOCX first content ms | DesktopEditors | v10.0.0 | median 2304.615, range 2304.015–2355.945, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| small DOCX PSS bytes | DesktopEditors | v10.0.0 | median 601873920.000, range 583325696.000–604383232.000, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| small DOCX first content ms | LibreOffice | 26.8.3 | median 1005.712, range 1003.462–1012.609, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| small DOCX PSS bytes | LibreOffice | 26.8.3 | median 311002624.000, range 310790144.000–311256064.000, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| large DOCX first content ms | Nosos | v0.1.7 | median 203.450, range 203.209–203.788, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| large DOCX PSS bytes | Nosos | v0.1.7 | median 55216640.000, range 55013376.000–55632896.000, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| large DOCX first content ms | DesktopEditors | v10.0.0 | median 2605.060, range 2603.894–2654.747, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| large DOCX PSS bytes | DesktopEditors | v10.0.0 | median 613430784.000, range 607196160.000–623977472.000, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| large DOCX first content ms | LibreOffice | 26.8.3 | median 1061.640, range 1008.179–1106.713, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| large DOCX PSS bytes | LibreOffice | 26.8.3 | median 325488128.000, range 325104640.000–325624832.000, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| very-large DOCX first content ms | Nosos | v0.1.7 | median 403.517, range 353.302–403.803, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| very-large DOCX PSS bytes | Nosos | v0.1.7 | median 96481792.000, range 92565504.000–97002496.000, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| very-large DOCX first content ms | DesktopEditors | v10.0.0 | median 2804.795, range 2754.334–2857.765, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| very-large DOCX PSS bytes | DesktopEditors | v10.0.0 | median 658254848.000, range 641988608.000–660626432.000, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| very-large DOCX first content ms | LibreOffice | 26.8.3 | median 1110.373, range 1103.716–1964.901, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| very-large DOCX PSS bytes | LibreOffice | 26.8.3 | median 351769088.000, range 350857216.000–352012288.000, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| small XLSX first content ms | Jadawel | v0.1.8 | median 103.816, range 103.551–104.251, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| small XLSX PSS bytes | Jadawel | v0.1.8 | median 38217216.000, range 38057984.000–38421504.000, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| small XLSX first content ms | DesktopEditors | v10.0.0 | median 2629.750, range 2603.638–2655.300, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| small XLSX PSS bytes | DesktopEditors | v10.0.0 | median 601346048.000, range 600710144.000–608816128.000, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| small XLSX first content ms | LibreOffice | 26.8.3 | median 759.356, range 754.086–805.031, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| small XLSX PSS bytes | LibreOffice | 26.8.3 | median 223922688.000, range 223451136.000–224416768.000, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| large XLSX first content ms | Jadawel | v0.1.8 | median 103.824, range 103.582–154.072, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| large XLSX PSS bytes | Jadawel | v0.1.8 | median 55001088.000, range 54814720.000–55169024.000, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| large XLSX first content ms | DesktopEditors | v10.0.0 | median 2729.753, range 2703.866–2805.133, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| large XLSX PSS bytes | DesktopEditors | v10.0.0 | median 604083712.000, range 602924032.000–607499264.000, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| large XLSX first content ms | LibreOffice | 26.8.3 | median 811.793, range 803.996–855.469, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| large XLSX PSS bytes | LibreOffice | 26.8.3 | median 226892288.000, range 225676288.000–228293632.000, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| very-large XLSX first content ms | Jadawel | v0.1.8 | median 503.708, range 503.649–503.952, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| very-large XLSX PSS bytes | Jadawel | v0.1.8 | median 121044992.000, range 120858624.000–121529344.000, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| very-large XLSX first content ms | DesktopEditors | v10.0.0 | median 3104.747, range 3054.337–3106.222, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| very-large XLSX PSS bytes | DesktopEditors | v10.0.0 | median 606326272.000, range 605243392.000–607946752.000, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| very-large XLSX first content ms | LibreOffice | 26.8.3 | median 1432.916, range 1403.671–1503.723, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| very-large XLSX PSS bytes | LibreOffice | 26.8.3 | median 232077824.000, range 230496256.000–233462784.000, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| small PPTX first content ms | Shara2e7 | v0.1.7 | median 105.383, range 105.243–105.879, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| small PPTX PSS bytes | Shara2e7 | v0.1.7 | median 45661696.000, range 45308928.000–46051328.000, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| small PPTX first content ms | DesktopEditors | v10.0.0 | median 3156.955, range 3106.531–3207.020, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| small PPTX PSS bytes | DesktopEditors | v10.0.0 | median 594743296.000, range 589996032.000–598498304.000, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| small PPTX first content ms | LibreOffice | 26.8.3 | median 1157.031, range 1108.053–1206.037, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| small PPTX PSS bytes | LibreOffice | 26.8.3 | median 227063296.000, range 226679808.000–228434944.000, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| large PPTX first content ms | Shara2e7 | v0.1.7 | median 105.775, range 105.354–106.048, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| large PPTX PSS bytes | Shara2e7 | v0.1.7 | median 46633472.000, range 46232576.000–46883840.000, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| large PPTX first content ms | DesktopEditors | v10.0.0 | median 3456.633, range 3360.430–3460.511, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| large PPTX PSS bytes | DesktopEditors | v10.0.0 | median 616192000.000, range 609148928.000–619523072.000, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| large PPTX first content ms | LibreOffice | 26.8.3 | median 1411.094, range 1406.167–1508.503, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| large PPTX PSS bytes | LibreOffice | 26.8.3 | median 285366784.000, range 284993536.000–286512128.000, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| very-large PPTX first content ms | Shara2e7 | v0.1.7 | median 105.428, range 105.327–105.906, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| very-large PPTX PSS bytes | Shara2e7 | v0.1.7 | median 48448512.000, range 48239616.000–53912576.000, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| very-large PPTX first content ms | DesktopEditors | v10.0.0 | median 3982.297, range 3858.379–4059.110, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| very-large PPTX PSS bytes | DesktopEditors | v10.0.0 | median 663418880.000, range 656346112.000–665414656.000, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| very-large PPTX first content ms | LibreOffice | 26.8.3 | median 2856.265, range 2806.026–2956.229, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| very-large PPTX PSS bytes | LibreOffice | 26.8.3 | median 520020480.000, range 519584768.000–521480192.000, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| small DRAWIO first content ms | drawio-desktop | v33.0.6 | median 1253.534, range 1252.776–1452.923, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| small DRAWIO PSS bytes | drawio-desktop | v33.0.6 | median 502387200.000, range 500379648.000–507570176.000, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| small DRAWIO first content ms | Rosoom | v0.1.5 | median 53.197, range 52.963–103.457, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| small DRAWIO PSS bytes | Rosoom | v0.1.5 | median 52658688.000, range 52442112.000–52917248.000, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| large DRAWIO first content ms | drawio-desktop | v33.0.6 | median 1302.748, range 1252.705–1353.790, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| large DRAWIO PSS bytes | drawio-desktop | v33.0.6 | median 506759168.000, range 503344128.000–529611776.000, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| large DRAWIO first content ms | Rosoom | v0.1.5 | median 53.127, range 52.765–103.911, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| large DRAWIO PSS bytes | Rosoom | v0.1.5 | median 53328896.000, range 52826112.000–53438464.000, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| very-large DRAWIO first content ms | drawio-desktop | v33.0.6 | median 1303.372, range 1302.787–1402.827, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| very-large DRAWIO PSS bytes | drawio-desktop | v33.0.6 | median 522787840.000, range 508817408.000–530979840.000, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| very-large DRAWIO first content ms | Rosoom | v0.1.5 | median 53.237, range 52.601–102.618, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| very-large DRAWIO PSS bytes | Rosoom | v0.1.5 | median 54135808.000, range 53561344.000–54406144.000, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| small PDF page 1 PNG ms | Wathaeq | v0.1.7 | median 17.143, range 16.805–17.847, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| small PDF page 1 PNG ms | Poppler | 24.02.0-1ubuntu9.11 | median 50.506, range 50.238–51.013, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| small PDF page 1 PNG ms | MuPDF | 1.23.10+ds1-1build3 | median 13.173, range 13.013–13.416, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| large PDF page 1 PNG ms | Wathaeq | v0.1.7 | median 19.261, range 18.751–19.667, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| large PDF page 1 PNG ms | Poppler | 24.02.0-1ubuntu9.11 | median 50.935, range 50.406–51.155, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| large PDF page 1 PNG ms | MuPDF | 1.23.10+ds1-1build3 | median 14.207, range 14.070–14.774, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| very-large PDF page 1 PNG ms | Wathaeq | v0.1.7 | median 41.144, range 40.450–50.260, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| very-large PDF page 1 PNG ms | Poppler | 24.02.0-1ubuntu9.11 | median 52.633, range 52.372–53.497, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| very-large PDF page 1 PNG ms | MuPDF | 1.23.10+ds1-1build3 | median 23.695, range 23.243–24.291, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| small PDF first content ms | Wathaeq | v0.1.7 | median 103.978, range 103.764–104.160, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| small PDF PSS bytes | Wathaeq | v0.1.7 | median 41949184.000, range 41639936.000–42511360.000, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| small PDF first content ms | qpdfview | 0.5.0+ds-4build4 | median 204.167, range 203.876–604.040, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| small PDF PSS bytes | qpdfview | 0.5.0+ds-4build4 | median 43595776.000, range 43516928.000–43708416.000, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| large PDF first content ms | Wathaeq | v0.1.7 | median 104.022, range 103.844–104.242, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| large PDF PSS bytes | Wathaeq | v0.1.7 | median 43265024.000, range 43051008.000–43604992.000, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| large PDF first content ms | qpdfview | 0.5.0+ds-4build4 | median 203.873, range 203.754–204.101, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| large PDF PSS bytes | qpdfview | 0.5.0+ds-4build4 | median 45655040.000, range 45509632.000–45687808.000, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| very-large PDF first content ms | Wathaeq | v0.1.7 | median 103.826, range 103.745–104.224, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| very-large PDF PSS bytes | Wathaeq | v0.1.7 | median 50994688.000, range 50520064.000–56516608.000, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| very-large PDF first content ms | qpdfview | 0.5.0+ds-4build4 | median 303.955, range 303.852–304.328, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| very-large PDF PSS bytes | qpdfview | 0.5.0+ds-4build4 | median 64831488.000, range 64576512.000–64932864.000, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| 20-page PDF all pages PNG ms | Poppler | 24.02.0-1ubuntu9.11 | median 792.164, range 791.063–794.166, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033090698) |
| 20-page PDF all pages PNG ms | MuPDF | 1.23.10+ds1-1build3 | median 157.122, range 156.349–158.057, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033090698) |
| 20-page PDF all pages PNG ms | Wathaeq | v0.1.7 | median 183.894, range 182.242–192.700, n=10 | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033090698) |
| Linux desktop benchmarks | Microsoft Office | not measured | not measured. No equivalent installation in the Linux runner protocol. | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| Linux desktop benchmarks | Acrobat | not measured | not measured. No equivalent installation in the Linux runner protocol. | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| Linux desktop benchmarks | WPS | not measured | not measured. No equivalent installation in the Linux runner protocol. | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |
| Linux desktop benchmarks | Google | not measured | not measured. No equivalent installation in the Linux runner protocol. | [run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) |

The [manual run](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033639581) supplied 480 warm observations, [client records](frames/clients.json) and package counts. The [independent batch job](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51033090698) supplied the remaining 30 observations with the same CLI code and release pins.

Each warm median uses ten launches. See [raw samples](raw/) for the order, input hashes, CPU, image and versions. The largest inputs have 6,000 paragraphs, 99,000 rows, 500 slides, 60 diagram pages or 2,000 PDF pages.

The GUI time records when each program showed the first content in the main document area. Frames were sampled on 50 ms deadlines. Treat differences within one tick cautiously. LibreOffice uses view mode while ONLYOFFICE and draw.io initialize editing controls. Zoom and window sizes vary. PSS is a process-tree snapshot one second later. CLI timings include PNG encoding and exit. Package counts exclude system dependencies. LibreOffice unpacking stops at the bundled DEBs, so do not rank installed sizes.

### Pixel transfer excluded from GUI timing

We timestamped each frozen client immediately before requesting its pixels. These durations cover only the image read that followed, across the 30 warm captures per program and format. Earlier samples can still affect the running application while the display server is held.

| Format | Program | Median pixel read (ms) | Range (ms) |
|---|---|---:|---:|
| DOCX | DesktopEditors | 4.07 | 2.91 to 7.46 |
| DOCX | LibreOffice | 11.44 | 8.18 to 14.19 |
| DOCX | Nosos | 2.67 | 1.76 to 3.51 |
| DRAWIO | Rosoom | 1.52 | 1.21 to 1.86 |
| DRAWIO | drawio-desktop | 3.82 | 2.99 to 5.79 |
| PDF | Wathaeq | 5.59 | 3.33 to 8.73 |
| PDF | qpdfview | 1.39 | 1.01 to 1.97 |
| PPTX | DesktopEditors | 2.58 | 2.12 to 4.11 |
| PPTX | LibreOffice | 7.05 | 4.95 to 9.95 |
| PPTX | Shara2e7 | 2.19 | 1.90 to 5.67 |
| XLSX | DesktopEditors | 3.27 | 2.42 to 4.60 |
| XLSX | Jadawel | 2.61 | 1.71 to 3.63 |
| XLSX | LibreOffice | 12.49 | 8.87 to 14.53 |

## First observations

One observation per program and operation before warmup. Setup, including LibreOffice welcome dismissal, may affect this observation. Shared caches persist and the PDF CLI runs before the viewers. These observations do not measure controlled cold startup.

| Input | Program | Operation | ms | PSS MiB |
|---|---|---|---:|---:|
| 20-page PDF | Wathaeq | all pages PNG | 185.47 | - |
| 20-page PDF | MuPDF | all pages PNG | 157.60 | - |
| 20-page PDF | Poppler | all pages PNG | 797.63 | - |
| small DOCX | Nosos | first content | 103.34 | 34.06 |
| small DOCX | LibreOffice | first content | 4903.75 | 304.13 |
| small DOCX | DesktopEditors | first content | 4157.74 | 612.28 |
| small DRAWIO | Rosoom | first content | 103.53 | 56.41 |
| small DRAWIO | drawio-desktop | first content | 3153.29 | 507.26 |
| small PDF | Wathaeq | page 1 PNG | 19.03 | - |
| small PDF | MuPDF | page 1 PNG | 14.86 | - |
| small PDF | Poppler | page 1 PNG | 53.01 | - |
| small PDF | qpdfview | first content | 353.91 | 41.49 |
| small PDF | Wathaeq | first content | 103.78 | 40.30 |
| small PPTX | Shara2e7 | first content | 106.61 | 48.77 |
| small PPTX | LibreOffice | first content | 3105.87 | 219.96 |
| small PPTX | DesktopEditors | first content | 4509.96 | 619.04 |
| small XLSX | Jadawel | first content | 104.46 | 36.39 |
| small XLSX | LibreOffice | first content | 4004.04 | 220.06 |
| small XLSX | DesktopEditors | first content | 4404.67 | 611.37 |

## Jadawel on 99,000 rows

The 374.4 ms and 498.5 ms medians came from different runners (AMD EPYC 9V45 and Intel Xeon Platinum 8573C). Both used Jadawel v0.1.8 and identical worksheet XML. The [paired diagnostic](raw/paired.json) replayed both historical polling methods in shuffled pairs on one VM. Process CPU and detector elapsed time overlap. These launches are excluded from the warm benchmark. The two historical runs cannot isolate a cause.

| Historical method | Median ms | Range ms | Median process CPU ms | Median detector elapsed ms |
|---|---:|---:|---:|---:|
| original | 533.61 | 485.36 to 541.04 | 520.00 | 11.55 |
| previous | 527.58 | 521.54 to 568.26 | 520.00 | 37.96 |

Median paired difference (previous minus original) was -2.62 ms on INTEL(R) XEON(R) PLATINUM 8573C.

A separate [pilot](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51028935445/job/157547686364) on an EPYC 9V45 recorded 330 and 340 ms of process CPU. Its detector timestamps included final analysis for both methods. The evidence points to substantial runner variation. It does not locate a regression in a particular import stage.

## Arabic rendering

The [new run](arabic-26.8.3/environment.json) includes [fresh inputs](arabic-26.8.3/fixtures.json), screenshots and [extraction results](arabic-26.8.3/copy-order.json). Wathaeq matched 5/6 source lines in logical order. Poppler extraction matched 0/6 for each of the four LibreOffice 26.8.3 exports. Extra spaces inside words break these exact matches. This measures the exporter and extractor together. It cannot establish a visual rendering defect.

The visual grades and commentary below refer to the earlier LibreOffice 24.2.7.2 run. They have not been reassigned to the new build. The archived Office inputs have been repackaged to remove template metadata. Their updated hashes identify those sanitized copies.

DesktopEditors is ONLYOFFICE Desktop Editors. The first six probes cover joining including lam-alef, marks, mixed direction and punctuation, Arabic-Indic digits in a literal Hijri date, bold and italic. Additional probes exercise justification, wrap, RTL table, list and columns. See [expected output](office-arabic/expected.json) and [per-case observations](arabic-rendering.json). A dash means the case was outside this fixture or hidden.

| Program | Input | Join | Marks | Mixed | Date | Bold | Italic | Justify | Wrap | Table | List | Columns | Kashida | Proof |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| Nosos | DOCX | yes | yes | yes | yes | yes | no | yes | yes | yes | yes | no | no | [1](office-arabic/Nosos-docx.png) [2](office-arabic/Nosos-docx-lower.png) |
| LibreOffice | DOCX | yes | yes | yes | yes | yes | yes | yes | yes | yes | yes | yes | yes | [1](office-arabic/LibreOffice-docx/page-1.png) [2](office-arabic/LibreOffice-docx/copy.txt) |
| DesktopEditors | DOCX | yes | yes | partly | yes | yes | yes | yes | yes | no | yes | no | no | [1](office-arabic/DesktopEditors-docx-lower.png) [2](office-arabic/DesktopEditors-docx.png) [3](office-arabic/DesktopEditors-docx-end.png) |
| Nosos | ODT | yes | yes | yes | yes | no | no | — | — | — | — | — | — | [1](office-arabic/Nosos-odt.png) |
| Jadawel | XLSX | yes | yes | yes | yes | yes | no | — | — | — | — | — | — | [1](office-arabic/Jadawel-xlsx.png) |
| Shara2e7 | PPTX | yes | yes | yes | yes | yes | no | — | — | — | — | — | — | [1](office-arabic/Shara2e7-pptx.png) |
| Rosoom | DRAWIO | yes | yes | yes | yes | yes | no | — | — | — | — | — | — | [1](office-arabic/Rosoom-drawio.png) |
| Wathaeq | PDF | yes | yes | yes | yes | yes | yes | yes | yes | yes | yes | yes | — | [1](office-arabic/Wathaeq-pdf.png) [2](office-arabic/Wathaeq-pdf-lower.png) [3](office-arabic/Wathaeq-copy.txt) |
| drawio-desktop | DRAWIO | yes | yes | yes | yes | yes | yes | — | — | — | — | — | — | [1](office-arabic/drawio-desktop-drawio.png) |
| LibreOffice | PPTX | yes | yes | yes | yes | yes | yes | — | — | — | — | — | — | [1](office-arabic/LibreOffice-pptx/page-1.png) [2](office-arabic/LibreOffice-pptx/copy.txt) |
| LibreOffice | XLSX | yes | yes | yes | yes | yes | yes | — | — | — | — | — | — | [1](office-arabic/LibreOffice-xlsx/page-1.png) [2](office-arabic/LibreOffice-xlsx/copy.txt) |
| LibreOffice | ODT | yes | yes | yes | yes | yes | yes | — | — | — | — | — | — | [1](office-arabic/LibreOffice-odt/page-1.png) [2](office-arabic/LibreOffice-odt/copy.txt) |
| LibreOffice | PDF | yes | yes | yes | yes | yes | no | yes | yes | yes | partly | yes | — | [1](office-arabic/LibreOffice-pdf.png) |
| DesktopEditors | PPTX | yes | yes | partly | yes | yes | yes | — | — | — | — | — | — | [1](office-arabic/DesktopEditors-pptx.png) |
| DesktopEditors | XLSX | yes | yes | partly | yes | yes | yes | — | — | — | — | — | — | [1](office-arabic/DesktopEditors-xlsx.png) |
| DesktopEditors | ODT | yes | yes | partly | yes | no | no | — | — | — | — | — | — | [1](office-arabic/DesktopEditors-odt.png) |
| DesktopEditors | PDF | yes | yes | yes | yes | yes | yes | yes | yes | yes | yes | yes | — | [1](office-arabic/DesktopEditors-pdf.png) [2](office-arabic/DesktopEditors-pdf-lower.png) [3](office-arabic/DesktopEditors-pdf-end.png) |

On the six source lines, Wathaeq export-text matched 5/6 in logical order. Poppler extraction of the LibreOffice exports matched 3/6 for DOCX, ODT and XLSX and 2/6 for PPTX. In the four office files ONLYOFFICE showed two opening parentheses. In its PDF view the brackets were correct. A match includes word spacing after normalization.

## Faults and limits, highest impact first

1. Nosos displays [Document truncated](stress/Nosos-very-large.png) on the [20,000-paragraph DOCX](stress/very-large.docx). Excluded from timings.
2. Shara2e7 refuses [1,000 slides](stress/very-large.pptx) with slide limit. [Runner log](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51018471829) and [512-slide guard](https://github.com/Hamza-Labs-Core/Shara2e7/blob/v0.1.7/core/src/ppt.rs#L349). Jadawel rejects [500,003 cells](stress/very-large.xlsx) at the [500,000-cell cap](https://github.com/Hamza-Labs-Core/Maktab/actions/runs/51018915638). These are explicit limits.
3. Wathaeq export-text on [audit.pdf](office-arabic/audit.pdf) swaps the Arabic phrases around Office 42 (ABC). Compare [output](office-arabic/Wathaeq-copy.txt) with the logical source. Poppler extraction of all four LibreOffice exports also misplaced a closing bracket, dropped spaces after the Arabic-Indic digits and split marks. See the [logical order checks](office-arabic/copy-order.json). This cannot isolate the exporter from the extractor.
4. Nosos on [audit.docx](office-arabic/audit.docx) moves the start of the RTL columns to a second page on the left. The first justified line uses spacing without visible kashida. On [audit.odt](office-arabic/audit.odt) bold appears regular.
5. The italic line looks upright in Nosos, Jadawel, Shara2e7 and Rosoom. This is a visual result with the installed fonts. Font substitution and synthetic styling were not isolated.

## Gaps

True cold startup, keyboard readiness, full installation footprint, spreadsheet recalculation, PDFium, mail and proprietary suites were not measured. See the [protocol](../README.md). No direct clipboard automation was used. Copy order is a text extraction proxy. No comparable unattended PDF export was established for the other editors. The drawio comparison uses draw.io Desktop. No drawio rendering was verified in LibreOffice or ONLYOFFICE.
