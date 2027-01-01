(function () {
  "use strict";

  const DOWNLOADS = {
  "web": false,
  "apps": {
    "Nosos": {
      "tag": "v0.1.76",
      "color": "var(--app-nosos)",
      "btnColor": "var(--btn-nosos)",
      "icon": "img/nosos.svg",
      "arName": "نصوص",
      "enName": "Nosos",
      "arRole": "المستندات",
      "enRole": "Documents",
      "checksums": "https://github.com/Hamza-Labs-Core/Nosos/releases/download/v0.1.76/SHA256SUMS.txt",
      "files": {
        "windows": {
          "url": "https://github.com/Hamza-Labs-Core/Nosos/releases/download/v0.1.76/NososSetup-0.1.76-windows-x64.exe",
          "bytes": 60064176
        },
        "macos": {
          "url": "https://github.com/Hamza-Labs-Core/Nosos/releases/download/v0.1.76/Nosos-0.1.76-macos-arm64.tar.gz",
          "bytes": 38011243
        },
        "linux": {
          "url": "https://github.com/Hamza-Labs-Core/Nosos/releases/download/v0.1.76/Nosos-0.1.76-linux-x64.tar.gz",
          "bytes": 42541101
        }
      }
    },
    "Jadawel": {
      "tag": "v0.1.94",
      "color": "var(--app-jadawel)",
      "btnColor": "var(--btn-jadawel)",
      "icon": "img/jadawel.svg",
      "arName": "جداول",
      "enName": "Jadawel",
      "arRole": "الجداول الحسابية",
      "enRole": "Spreadsheets",
      "checksums": "https://github.com/Hamza-Labs-Core/Jadawel/releases/download/v0.1.94/SHA256SUMS.txt",
      "files": {
        "windows": {
          "url": "https://github.com/Hamza-Labs-Core/Jadawel/releases/download/v0.1.94/JadawelSetup-0.1.94-windows-x64.exe",
          "bytes": 60336568
        },
        "macos": {
          "url": "https://github.com/Hamza-Labs-Core/Jadawel/releases/download/v0.1.94/Jadawel-0.1.94-macos-arm64.tar.gz",
          "bytes": 35893158
        },
        "linux": {
          "url": "https://github.com/Hamza-Labs-Core/Jadawel/releases/download/v0.1.94/Jadawel-0.1.94-linux-x64.tar.gz",
          "bytes": 41025233
        }
      }
    },
    "Shara2e7": {
      "tag": "v0.1.73",
      "color": "var(--app-shara2e7)",
      "btnColor": "var(--btn-shara2e7)",
      "icon": "img/shara2e7.svg",
      "arName": "شرائح",
      "enName": "Shara2e7",
      "arRole": "العروض التقديمية",
      "enRole": "Presentations",
      "checksums": "https://github.com/Hamza-Labs-Core/Shara2e7/releases/download/v0.1.73/SHA256SUMS.txt",
      "files": {
        "windows": {
          "url": "https://github.com/Hamza-Labs-Core/Shara2e7/releases/download/v0.1.73/Shara2e7Setup-0.1.73-windows-x64.exe",
          "bytes": 59182016
        },
        "macos": {
          "url": "https://github.com/Hamza-Labs-Core/Shara2e7/releases/download/v0.1.73/Shara2e7-0.1.73-macos-arm64.tar.gz",
          "bytes": 36452164
        },
        "linux": {
          "url": "https://github.com/Hamza-Labs-Core/Shara2e7/releases/download/v0.1.73/Shara2e7-0.1.73-linux-x64.tar.gz",
          "bytes": 41459141
        }
      }
    },
    "Rosoom": {
      "tag": "v0.1.95",
      "color": "var(--app-rosoom)",
      "btnColor": "var(--btn-rosoom)",
      "icon": "img/rosoom.svg",
      "arName": "رسوم",
      "enName": "Rosoom",
      "arRole": "المخططات",
      "enRole": "Diagrams",
      "checksums": "https://github.com/Hamza-Labs-Core/Rosoom/releases/download/v0.1.95/SHA256SUMS.txt",
      "files": {
        "windows": {
          "url": "https://github.com/Hamza-Labs-Core/Rosoom/releases/download/v0.1.95/RosoomSetup-0.1.95-windows-x64.exe",
          "bytes": 57204664
        },
        "macos": {
          "url": "https://github.com/Hamza-Labs-Core/Rosoom/releases/download/v0.1.95/Rosoom-0.1.95-macos-arm64.tar.gz",
          "bytes": 35124206
        },
        "linux": {
          "url": "https://github.com/Hamza-Labs-Core/Rosoom/releases/download/v0.1.95/Rosoom-0.1.95-linux-x64.tar.gz",
          "bytes": 39968080
        }
      }
    },
    "Wathaeq": {
      "tag": "v0.1.70",
      "color": "var(--app-wathaeq)",
      "btnColor": "var(--btn-wathaeq)",
      "icon": "img/wathaeq.svg",
      "arName": "وثائق",
      "enName": "Wathaeq",
      "arRole": "ملفات PDF",
      "enRole": "PDF Viewer",
      "checksums": "https://github.com/Hamza-Labs-Core/Wathaeq/releases/download/v0.1.70/SHA256SUMS.txt",
      "files": {
        "windows": {
          "url": "https://github.com/Hamza-Labs-Core/Wathaeq/releases/download/v0.1.70/WathaeqSetup-0.1.70-windows-x64.exe",
          "bytes": 52598200
        },
        "macos": {
          "url": "https://github.com/Hamza-Labs-Core/Wathaeq/releases/download/v0.1.70/Wathaeq-0.1.70-macos-arm64.tar.gz",
          "bytes": 29830938
        },
        "linux": {
          "url": "https://github.com/Hamza-Labs-Core/Wathaeq/releases/download/v0.1.70/Wathaeq-0.1.70-linux-x64.tar.gz",
          "bytes": 35154979
        }
      }
    },
    "Bareed": {
      "tag": "v0.6.100",
      "color": "var(--app-bareed)",
      "btnColor": "var(--btn-bareed)",
      "icon": "img/bareed.svg",
      "arName": "بريد",
      "enName": "Bareed",
      "arRole": "البريد والتقويم",
      "enRole": "Mail & Calendar",
      "checksums": "https://github.com/Hamza-Labs-Core/Bareed/releases/download/v0.6.100/SHA256SUMS.txt",
      "files": {
        "windows": {
          "url": "https://github.com/Hamza-Labs-Core/Bareed/releases/download/v0.6.100/BareedSetup-0.6.100-windows-x64.exe",
          "bytes": 72719776
        },
        "macos": {
          "url": "https://github.com/Hamza-Labs-Core/Bareed/releases/download/v0.6.100/BareedSetup-0.6.100-macos-arm64.tar.gz",
          "bytes": 58178212
        },
        "linux": {
          "url": "https://github.com/Hamza-Labs-Core/Bareed/releases/download/v0.6.100/BareedSetup-0.6.100-linux-x64.tar.gz",
          "bytes": 68353332
        }
      }
    }
  }
};
  const SHOT_META = {
  "nosos": {
    "w1": 1280,
    "h1": 800,
    "w2": 2560,
    "alwaysAr": false
  },
  "nosos-report": {
    "w1": 1264,
    "h1": 790,
    "w2": 2528,
    "alwaysAr": false
  },
  "nosos-styles": {
    "w1": 1280,
    "h1": 800,
    "w2": 2560,
    "alwaysAr": false
  },
  "jadawel": {
    "w1": 1280,
    "h1": 800,
    "w2": 2560,
    "alwaysAr": false
  },
  "jadawel-hijri": {
    "w1": 1440,
    "h1": 900,
    "w2": 2880,
    "alwaysAr": false
  },
  "jadawel-hijri-detail": {
    "w1": 1316,
    "h1": 716,
    "w2": 2632,
    "alwaysAr": false
  },
  "jadawel-detail": {
    "w1": 1024,
    "h1": 700,
    "w2": 2048,
    "alwaysAr": false,
    "maxDisplayW": 840
  },
  "shara2e7": {
    "w1": 1280,
    "h1": 800,
    "w2": 2560,
    "alwaysAr": false
  },
  "shara2e7-slide2": {
    "w1": 1280,
    "h1": 720,
    "w2": 2560,
    "alwaysAr": false
  },
  "shara2e7-slide3": {
    "w1": 1280,
    "h1": 720,
    "w2": 2560,
    "alwaysAr": false
  },
  "shara2e7-slide4": {
    "w1": 1280,
    "h1": 720,
    "w2": 2560,
    "alwaysAr": false
  },
  "rosoom": {
    "w1": 1280,
    "h1": 800,
    "w2": 2560,
    "alwaysAr": false
  },
  "rosoom-compact": {
    "w1": 1024,
    "h1": 700,
    "w2": 2048,
    "alwaysAr": true,
    "maxDisplayW": 840
  },
  "rosoom-detail": {
    "w1": 1280,
    "h1": 800,
    "w2": 2560,
    "alwaysAr": false
  },
  "rosoom-tables": {
    "w1": 1280,
    "h1": 800,
    "w2": 2560,
    "alwaysAr": false
  },
  "rosoom-visio": {
    "w1": 1280,
    "h1": 800,
    "w2": 2560,
    "alwaysAr": false
  },
  "wathaeq": {
    "w1": 1280,
    "h1": 800,
    "w2": 2560,
    "alwaysAr": false
  },
  "wathaeq-detail": {
    "w1": 1280,
    "h1": 800,
    "w2": 2560,
    "alwaysAr": false
  },
  "wathaeq-text": {
    "w1": 1280,
    "h1": 800,
    "w2": 2560,
    "alwaysAr": false
  },
  "wathaeq-compare": {
    "w1": 1280,
    "h1": 800,
    "w2": 2560,
    "alwaysAr": false
  },
  "wathaeq-blackout": {
    "w1": 1120,
    "h1": 350,
    "w2": 2240,
    "alwaysAr": false
  },
  "bareed": {
    "w1": 1280,
    "h1": 803,
    "w2": null,
    "alwaysAr": false
  },
  "bareed-calendar": {
    "w1": 1280,
    "h1": 800,
    "w2": null,
    "alwaysAr": false
  },
  "bareed-rules": {
    "w1": 1280,
    "h1": 800,
    "w2": null,
    "alwaysAr": false
  },
  "bareed-compose": {
    "w1": 1280,
    "h1": 800,
    "w2": null,
    "alwaysAr": true
  },
  "bareed-detail": {
    "w1": 970,
    "h1": 606,
    "w2": null,
    "alwaysAr": false,
    "maxDisplayW": 760
  }
};

  const SVG_NS = "http://www.w3.org/2000/svg";
  const APP_SLUGS = ["nosos", "jadawel", "shara2e7", "rosoom", "wathaeq", "bareed"];
  const APP_KEYS = ["Nosos", "Jadawel", "Shara2e7", "Rosoom", "Wathaeq", "Bareed"];
  const OS_KEYS = ["windows", "macos", "linux"];
  const JOB_KEYS = ["report", "sales", "deck", "approval", "contract"];
  const SHOT_NAMES = [
    "nosos", "nosos-report", "nosos-styles", "jadawel", "jadawel-detail", "jadawel-hijri", "jadawel-hijri-detail",
    "shara2e7", "shara2e7-slide2", "shara2e7-slide3", "shara2e7-slide4",
    "rosoom", "rosoom-compact", "rosoom-detail", "rosoom-tables", "rosoom-visio", "wathaeq", "wathaeq-detail", "wathaeq-text", "wathaeq-compare", "wathaeq-blackout", "bareed", "bareed-detail", "bareed-calendar", "bareed-rules", "bareed-compose",
    "web-launcher", "web-nosos", "web-jadawel", "web-shara2e7",
    "web-presenter", "web-rosoom", "web-wathaeq"
  ];
  const SAFE_ROUTES = [
    "./", "../", "ar/", "en/",
    "../en/web/", "../en/downloads/", "../en/help/", "../en/bareed/",
    "../../web/", "../../downloads/", "../../help/", "../../bareed/",
    "/", "/web/", "/downloads/", "/help/", "/bareed/",
    "/en/", "/en/web/", "/en/downloads/", "/en/help/", "/en/bareed/", "web/", "../web/", "downloads/", "../downloads/",
    "help/", "../help/", "bareed/", "../bareed/",
    "index.html", "nosos.html", "jadawel.html", "shara2e7.html",
    "rosoom.html", "wathaeq.html", "bareed.html", "web.html",
    "downloads.html", "help.html",
    "https://maktab.hamzalabs.dev/",
    "https://maktab.hamzalabs.dev/web/",
    "https://maktab.hamzalabs.dev/downloads/",
    "https://maktab.hamzalabs.dev/help/",
    "https://maktab.hamzalabs.dev/bareed/",
    "https://maktab.hamzalabs.dev/en/",
    "https://maktab.hamzalabs.dev/en/web/",
    "https://maktab.hamzalabs.dev/en/downloads/",
    "https://maktab.hamzalabs.dev/en/help/",
    "https://maktab.hamzalabs.dev/en/bareed/",
    "https://nosos.hamzalabs.dev/", "https://nosos.hamzalabs.dev/ar/",
    "https://jadawel.hamzalabs.dev/", "https://jadawel.hamzalabs.dev/ar/",
    "https://shara2e7.hamzalabs.dev/", "https://shara2e7.hamzalabs.dev/ar/",
    "https://rosoom.hamzalabs.dev/", "https://rosoom.hamzalabs.dev/ar/",
    "https://wathaeq.hamzalabs.dev/", "https://wathaeq.hamzalabs.dev/ar/"
  ];
  const SAFE_HASHES = ["#verify", "#download", "#main"];

  const STAGE_APPS = {
    nosos: {
      color: "var(--app-nosos)",
      textColor: "var(--text-nosos)",
      icon: "img/nosos.svg",
      ver: DOWNLOADS.apps.Nosos.tag,
      slug: "nosos",
      arTitle: "نصوص · Nosos",
      enTitle: "Nosos · Documents",
      arLink: "تعرّف على نصوص",
      enLink: "Explore Nosos",
      arCap: "تقرير مبيعات فيه قائمة واقتباس وجدول، وبجانبه مخطط المستند.",
      enCap: "A sales report with a list, a quote, and a table, beside the document outline.",
      arAlt: "تقرير مبيعات دار الخزف في نصوص مع مخطط المستند",
      enAlt: "Nosos showing a workshop sales report beside its outline"
    },
    jadawel: {
      color: "var(--app-jadawel)",
      textColor: "var(--text-jadawel)",
      icon: "img/jadawel.svg",
      ver: DOWNLOADS.apps.Jadawel.tag,
      slug: "jadawel",
      arTitle: "جداول · Jadawel",
      enTitle: "Jadawel · Spreadsheets",
      arLink: "تعرّف على جداول",
      enLink: "Explore Jadawel",
      arCap: "مبيعات كل فرع في ثلاثة أشهر، مع صيغة جمع الإجمالي في شريط الصيغة.",
      enCap: "Three months of sales by branch, with the total formula in the formula bar.",
      arAlt: "ورقة مبيعات الفروع في جداول مع تحديد خلية الإجمالي",
      enAlt: "Jadawel branch sales sheet with the total cell selected"
    },
    shara2e7: {
      color: "var(--app-shara2e7)",
      textColor: "var(--text-shara2e7)",
      icon: "img/shara2e7.svg",
      ver: DOWNLOADS.apps.Shara2e7.tag,
      slug: "shara2e7",
      arTitle: "شرائح · Shara2e7",
      enTitle: "Shara2e7 · Presentations",
      arLink: "تعرّف على شرائح",
      enLink: "Explore Shara2e7",
      arCap: "قائمة الشرائح على الجانب، وملاحظات المتحدث أسفل الشريحة التي تحررها.",
      enCap: "Slides in a list on the side, and speaker notes under the one you edit.",
      arAlt: "نافذة تطبيق شرائح يعرض نتائج الربع الثالث مع ملاحظات المتحدث",
      enAlt: "Full window of Shara2e7 showing a quarterly results slide deck with speaker notes"
    },
    rosoom: {
      color: "var(--app-rosoom)",
      textColor: "var(--text-rosoom)",
      icon: "img/rosoom.svg",
      ver: DOWNLOADS.apps.Rosoom.tag,
      slug: "rosoom",
      arTitle: "رسوم · Rosoom",
      enTitle: "Rosoom · Diagrams",
      arLink: "تعرّف على رسوم",
      enLink: "Explore Rosoom",
      arCap: "مخطط اعتماد عقد بأسهم منحنية وتسميات للقرار وطبقات.",
      enCap: "A contract approval with curved connectors, decision labels, and layers.",
      arAlt: "نافذة تطبيق رسوم يعرض مخطط اعتماد العقود",
      enAlt: "Full window of Rosoom showing a contract approval diagram"
    },
    wathaeq: {
      color: "var(--app-wathaeq)",
      textColor: "var(--text-wathaeq)",
      icon: "img/wathaeq.svg",
      ver: DOWNLOADS.apps.Wathaeq.tag,
      slug: "wathaeq",
      arTitle: "وثائق · Wathaeq",
      enTitle: "Wathaeq · PDF",
      arLink: "تعرّف على وثائق",
      enLink: "Explore Wathaeq",
      arCap: "عقد توريد وبجانب الصفحة فهرسه.",
      enCap: "An agreement with its outline beside the page.",
      arAlt: "نافذة تطبيق وثائق يعرض عقد PDF عربيًا مع مخطط الأقسام وشريط البحث العربي وزر الصفحة البيضاء",
      enAlt: "Full window of Wathaeq displaying a PDF contract with document outline, search bar, and optional dark pages"
    },
    bareed: {
      color: "var(--app-bareed)",
      textColor: "var(--text-bareed)",
      icon: "img/bareed.svg",
      ver: DOWNLOADS.apps.Bareed.tag,
      slug: "bareed",
      arTitle: "بريد · Bareed",
      enTitle: "Bareed · Mail",
      arLink: "تعرّف على بريد",
      enLink: "Explore Bareed",
      arCap: "تطبيق بريد وتقويم وقواعد على جهازك لحسابات Outlook وGmail وProton وIMAP.",
      enCap: "Desktop mail, calendar, and local rules for Outlook, Gmail, Proton, and IMAP mailboxes.",
      arAlt: "نافذة تطبيق بريد يعرض البريد الوارد وجزء القراءة",
      enAlt: "Full window of Bareed showing the inbox and reading pane"
    }
  };

  function getParams() {
    return new URLSearchParams(window.location.search);
  }

  function safeStorageGet(k) {
    try { return window.localStorage.getItem(k); } catch { return null; }
  }

  function safeStorageSet(k, v) {
    try { window.localStorage.setItem(k, v); } catch {}
  }

  function detectOS() {
    const ua = (navigator.userAgent || "").toLowerCase();
    if (ua.includes("mac")) return "macos";
    if (ua.includes("linux")) return "linux";
    return "windows";
  }

  const body = document.body;
  const rawFixed = body.getAttribute("data-fixed-lang");
  const fixedLang = rawFixed === "ar" ? "ar" : (rawFixed === "en" ? "en" : null);
  const previewMode = body.getAttribute("data-preview-mode") === "1";
  const assetPrefix = ["../", "../../", "/"].find((x) => x === body.getAttribute("data-asset-prefix")) || "";
  const linkRoot = ["../", "/", "/en/"].find((x) => x === body.getAttribute("data-link-root")) || "";
  const params = getParams();

  const lightMedia = typeof window.matchMedia === "function"
    ? window.matchMedia("(prefers-color-scheme: light)")
    : null;

  function systemTheme() {
    return lightMedia && lightMedia.matches ? "light" : "dark";
  }

  function validTheme(val) {
    return val === "light" || val === "dark" ? val : null;
  }

  const queryTheme = validTheme(params.get("theme"));
  const savedTheme = validTheme(safeStorageGet("maktab_theme"));

  const state = {
    lang: fixedLang || (params.get("lang") === "en" ? "en" : (params.get("lang") === "ar" ? "ar" : (safeStorageGet("maktab_lang") === "en" ? "en" : "ar"))),
    theme: queryTheme || savedTheme || systemTheme(),
    themeExplicit: Boolean(queryTheme || savedTheme),
    os: detectOS(),
    stageApp: "nosos",
    job: "report"
  };

  const initialHrefs = new WeakMap();

  function formatMB(bytes, lang) {
    const mb = (bytes / 1000000).toFixed(1);
    return lang === "ar" ? mb + "\u00a0ميجابايت" : mb + "\u00a0MB";
  }

  function osShort(os) {
    if (os === "macos") return "macOS";
    if (os === "linux") return "Linux";
    return "Windows";
  }

  function appSiteUrl(slug, lang) {
    const safeSlug = APP_SLUGS.find((s) => s === slug);
    const themeAmp = state.themeExplicit ? ("&theme=" + state.theme) : "";
    const themeQ = state.themeExplicit ? ("?theme=" + state.theme) : "";
    if (!safeSlug) return previewMode ? ("index.html?lang=" + lang + themeAmp) : (linkRoot || "./");
    if (previewMode) {
      return safeSlug + ".html?lang=" + lang + themeAmp;
    }
    if (safeSlug === "bareed") {
      return linkRoot + "bareed/" + themeQ;
    }
    return "https://" + safeSlug + ".hamzalabs.dev/" + (lang === "ar" ? "ar/" : "") + themeQ;
  }

  const LATIN_RUN_RE = /((?:\*|\.)?[A-Za-z](?:[A-Za-z0-9+/_:*?-]|\.(?=[A-Za-z0-9+/_:*?-]))*(?:(?: | · )[A-Za-z0-9](?:[A-Za-z0-9+/_:*?-]|\.(?=[A-Za-z0-9+/_:*?-]))*)*)/g;

  function setBidiText(el, text, isAr) {
    if (!isAr) {
      el.textContent = text;
      return;
    }
    const nodes = [];
    let last = 0;
    LATIN_RUN_RE.lastIndex = 0;
    let m;
    while ((m = LATIN_RUN_RE.exec(text)) !== null) {
      if (m.index > last) nodes.push(document.createTextNode(text.slice(last, m.index)));
      const bdi = document.createElement("bdi");
      bdi.dir = "ltr";
      bdi.textContent = m[0];
      nodes.push(bdi);
      last = m.index + m[0].length;
    }
    if (last < text.length) nodes.push(document.createTextNode(text.slice(last)));
    el.replaceChildren(...nodes);
  }

  function safeCarryHref(rawHref) {
    if (!rawHref) return null;
    const hashIdx = rawHref.indexOf("#");
    const rawHash = hashIdx >= 0 ? rawHref.slice(hashIdx) : "";
    const beforeHash = hashIdx >= 0 ? rawHref.slice(0, hashIdx) : rawHref;
    const queryIdx = beforeHash.indexOf("?");
    const rawBase = queryIdx >= 0 ? beforeHash.slice(0, queryIdx) : beforeHash;

    const base = SAFE_ROUTES.find((r) => r === rawBase);
    if (!base) return null;
    const hash = rawHash ? (SAFE_HASHES.find((h) => h === rawHash) || "") : "";

    const qs = [];
    if (!base.startsWith("https://") && !fixedLang) {
      qs.push("lang=" + state.lang);
    }
    if (state.themeExplicit) {
      qs.push("theme=" + state.theme);
    }
    return base + (qs.length ? "?" + qs.join("&") : "") + hash;
  }

  function syncUrlAndLinks() {
    try {
      const url = new URL(window.location.href);
      if (fixedLang) {
        url.searchParams.delete("lang");
      } else {
        url.searchParams.set("lang", state.lang);
      }
      if (state.themeExplicit) {
        url.searchParams.set("theme", state.theme);
      } else {
        url.searchParams.delete("theme");
      }
      window.history.replaceState(null, "", url.pathname + url.search + url.hash);
    } catch {}

    document.querySelectorAll("a[href]").forEach((a) => {
      if (!initialHrefs.has(a)) {
        initialHrefs.set(a, a.getAttribute("href") || "");
      }
      if (a.hasAttribute("data-bareed-site")) {
        a.setAttribute("href", state.lang === "ar" ? "https://bareed.hamzalabs.dev/ar/" : "https://bareed.hamzalabs.dev/");
        return;
      }
      if (a.hasAttribute("data-app-site")) {
        const safeSlug = APP_SLUGS.find((s) => s === a.getAttribute("data-app-site"));
        if (safeSlug) {
          a.setAttribute("href", appSiteUrl(safeSlug, state.lang));
        }
        return;
      }
      if (a.hasAttribute("data-guide-site")) {
        const safeSlug = APP_SLUGS.find((s) => s === a.getAttribute("data-guide-site"));
        if (safeSlug) {
          a.setAttribute("href", "https://" + safeSlug + ".hamzalabs.dev/" + (state.lang === "ar" ? "ar/" : "") + "guide/"
            + (state.themeExplicit ? "?theme=" + state.theme : ""));
        }
        return;
      }
      if (a.origin === window.location.origin && a.pathname.includes("/guide/")) {
        // Links inside a guide keep a chosen theme. Links to a heading stay on the page.
        if (!initialHrefs.get(a).startsWith("#")) a.search = state.themeExplicit ? "?theme=" + state.theme : "";
        return;
      }
      const nextHref = safeCarryHref(initialHrefs.get(a));
      if (nextHref) {
        a.setAttribute("href", nextHref);
      }
    });
  }

  function svgEl(tag, attrs) {
    const node = document.createElementNS(SVG_NS, tag);
    Object.entries(attrs).forEach(([k, v]) => node.setAttribute(k, v));
    return node;
  }

  function renderTheme() {
    document.documentElement.setAttribute("data-theme", state.theme);
    const btn = document.getElementById("theme-toggle");
    const txt = document.getElementById("theme-toggle-text");
    const icon = document.getElementById("theme-icon");
    if (!btn || !txt || !icon) return;
    const isLight = state.theme === "light";
    btn.setAttribute("aria-pressed", String(isLight));
    txt.textContent = state.lang === "ar"
      ? (isLight ? "داكن" : "فاتح")
      : (isLight ? "Dark" : "Light");
    btn.setAttribute("aria-label", state.lang === "ar"
      ? (isLight ? "التبديل إلى المظهر الداكن" : "التبديل إلى المظهر الفاتح")
      : (isLight ? "Switch to dark theme" : "Switch to light theme"));
    if (isLight) {
      icon.replaceChildren(
        svgEl("path", { d: "M21 12.79A9 9 0 1 1 11.21 3 7 7 0 0 0 21 12.79z" })
      );
    } else {
      icon.replaceChildren(
        svgEl("circle", { cx: "12", cy: "12", r: "4" }),
        svgEl("path", { d: "M12 2v2M12 20v2M4.93 4.93l1.41 1.41M17.66 17.66l1.41 1.41M2 12h2M20 12h2M6.34 17.66l-1.41 1.41M19.07 4.93l-1.41 1.41" })
      );
    }
  }

  function renderLanguage() {
    const ar = state.lang === "ar";
    document.documentElement.lang = state.lang;
    document.documentElement.dir = ar ? "rtl" : "ltr";
    if (!fixedLang) {
      const titleAttr = ar ? "data-title-ar" : "data-title-en";
      const newTitle = body.getAttribute(titleAttr);
      if (newTitle) document.title = newTitle;
    }

    document.querySelectorAll("[data-aria-ar]").forEach((el) => {
      const label = el.getAttribute(ar ? "data-aria-ar" : "data-aria-en");
      if (label) el.setAttribute("aria-label", label);
    });

    const langBtn = document.getElementById("lang-toggle");
    const langTxt = document.getElementById("lang-toggle-text");
    if (langBtn && langTxt && !fixedLang) {
      langTxt.textContent = ar ? "English" : "العربية";
      langBtn.setAttribute("aria-label", ar ? "Switch language to English" : "التبديل إلى اللغة العربية");
    }
  }

  function applyShot(img, base, lang, theme) {
    const safeShot = SHOT_NAMES.find((n) => n === base);
    if (!safeShot) return;
    const safeLang = lang === "en" ? "en" : "ar";
    const safeTheme = theme === "light" ? "light" : "dark";
    const meta = SHOT_META[safeShot];
    const url1 = assetPrefix + "img/" + safeShot + "-" + safeLang + "-" + safeTheme + ".webp";
    img.src = url1;
    if (meta && meta.w1) {
      if (meta.w2) {
        const url2 = assetPrefix + "img/" + safeShot + "-" + safeLang + "-" + safeTheme + "@2x.webp";
        img.srcset = url1 + " " + meta.w1 + "w, " + url2 + " " + meta.w2 + "w";
      } else {
        img.srcset = url1 + " " + meta.w1 + "w";
      }
      img.width = meta.w1;
      img.height = meta.h1;
    } else {
      img.removeAttribute("srcset");
    }
  }

  function renderImages() {
    document.querySelectorAll("img[data-shot]").forEach((img) => {
      const base = SHOT_NAMES.find((n) => n === img.getAttribute("data-shot"));
      if (base) {
        const meta = SHOT_META[base];
        const lockedAr = img.getAttribute("data-shot-lang") === "ar" || Boolean(meta && meta.alwaysAr);
        const shotLang = lockedAr ? "ar" : state.lang;
        applyShot(img, base, shotLang, state.theme);
      }
    });
    document.querySelectorAll("img[data-alt-ar]").forEach((img) => {
      const altAttr = state.lang === "ar" ? "data-alt-ar" : "data-alt-en";
      const alt = img.getAttribute(altAttr);
      if (alt) img.alt = alt;
    });
  }

  function renderStage() {
    const stage = document.getElementById("hero-stage");
    if (!stage) return;
    const app = STAGE_APPS[state.stageApp];
    if (!app) return;
    stage.style.setProperty("--stage-accent", app.color);
    stage.style.setProperty("--stage-text", app.textColor);
    const icon = document.getElementById("stage-icon");
    const title = document.getElementById("stage-title");
    const ver = document.getElementById("stage-ver");
    const link = document.getElementById("stage-link");
    const img = document.getElementById("stage-img");
    const cap = document.getElementById("stage-caption");

    icon.src = assetPrefix + app.icon;
    title.textContent = state.lang === "ar" ? app.arTitle : app.enTitle;
    ver.textContent = app.ver;
    ver.style.setProperty("--app-color", app.color);
    link.setAttribute("href", appSiteUrl(app.slug, state.lang));
    link.setAttribute("data-app-site", app.slug);
    link.textContent = state.lang === "ar" ? app.arLink : app.enLink;
    applyShot(img, app.slug, state.lang, state.theme);
    img.alt = state.lang === "ar" ? app.arAlt : app.enAlt;
    setBidiText(cap, state.lang === "ar" ? app.arCap : app.enCap, state.lang === "ar");

    document.querySelectorAll(".dock-tab").forEach((tab) => {
      const active = tab.getAttribute("data-stage-app") === state.stageApp;
      tab.setAttribute("aria-selected", String(active));
      tab.tabIndex = active ? 0 : -1;
    });
  }

  function renderJobs() {
    const tabs = document.querySelectorAll(".job-tab");
    if (!tabs.length) return;
    tabs.forEach((tab) => {
      const active = tab.getAttribute("data-job") === state.job;
      tab.setAttribute("aria-selected", String(active));
      tab.tabIndex = active ? 0 : -1;
    });
    document.querySelectorAll(".job-panel").forEach((panel) => {
      const isSelected = panel.getAttribute("data-job-panel") === state.job;
      panel.hidden = !isSelected;
      if (isSelected) {
        panel.querySelectorAll("img[data-shot]").forEach((img) => {
          const base = SHOT_NAMES.find((n) => n === img.getAttribute("data-shot"));
          if (base) {
            const meta = SHOT_META[base];
            const lockedAr = img.getAttribute("data-shot-lang") === "ar" || Boolean(meta && meta.alwaysAr);
            applyShot(img, base, lockedAr ? "ar" : state.lang, state.theme);
          }
        });
      }
    });
  }

  function renderAppPrimaryDownload() {
    const btn = document.getElementById("app-primary-dl");
    if (!btn) return;
    const appKey = APP_KEYS.find((k) => k === btn.getAttribute("data-app-key"));
    if (!appKey) return;
    const app = DOWNLOADS.apps[appKey];
    if (!app) return;
    const file = app.files[state.os];
    const size = formatMB(file.bytes, state.lang);
    btn.href = file.url;
    const labelSpan = makeEl("span", "btn-label");
    const labelText = state.lang === "ar"
      ? "تنزيل " + app.arName + " لنظام " + osShort(state.os)
      : "Download " + app.enName + " for " + osShort(state.os);
    setBidiText(labelSpan, labelText, state.lang === "ar");
    const sizeSpan = makeEl("span", "btn-size", "(" + size + ")");
    btn.replaceChildren(labelSpan, sizeSpan);
    OS_KEYS.forEach((k) => {
      const card = document.getElementById("card-" + k);
      if (card) card.classList.toggle("recommended", k === state.os);
    });
  }

  function makeEl(tag, className, text) {
    const el = document.createElement(tag);
    if (className) el.className = className;
    if (text !== undefined) el.textContent = text;
    return el;
  }

  function renderDownloadsHub() {
    const grid = document.getElementById("dl-grid");
    if (!grid) return;
    const os = state.os;
    const osName = osShort(os);

    document.querySelectorAll(".os-tab").forEach((tab) => {
      const active = tab.getAttribute("data-os") === os;
      tab.setAttribute("aria-selected", String(active));
      tab.tabIndex = active ? 0 : -1;
    });

    // The links are in the page already. Only the system in use is put forward.
    document.querySelectorAll("[data-setup]").forEach((link) => {
      const key = link.getAttribute("data-setup");
      link.classList.toggle("btn-primary", key === os);
      link.classList.toggle("btn-secondary", key !== os);
    });
    document.querySelectorAll("[data-setup-how]").forEach((note) => {
      note.hidden = note.getAttribute("data-setup-how") !== os;
    });

    const cards = APP_KEYS.map((key) => {
      const app = DOWNLOADS.apps[key];
      const file = app.files[os];
      const size = formatMB(file.bytes, state.lang);
      const name = state.lang === "ar" ? app.arName : app.enName;
      const sub = state.lang === "ar" ? app.enName + " · " + app.arRole : app.arName + " · " + app.enRole;
      const dlLabel = state.lang === "ar" ? "تنزيل لنظام " + osName : "Download for " + osName;
      const shaLabel = state.lang === "ar" ? "بصمات SHA-256" : "SHA256SUMS.txt";
      const pageLabel = state.lang === "ar" ? "تعرّف على " + app.arName : "Explore " + app.enName;
      const slug = APP_SLUGS.find((s) => s === key.toLowerCase()) || "nosos";
      const pageHref = appSiteUrl(slug, state.lang);

      const card = makeEl("article", "dl-card");
      card.style.setProperty("--app-color", app.color);
      card.style.setProperty("--app-btn", app.btnColor);

      const top = makeEl("div", "dl-card-top");
      const idBox = makeEl("div", "dl-app-id");
      const iconImg = document.createElement("img");
      iconImg.className = "dl-icon-3d";
      const icon160 = assetPrefix + "img/icon3d-" + slug + "-160.webp";
      const icon320 = assetPrefix + "img/icon3d-" + slug + "-320.webp";
      iconImg.src = icon160;
      iconImg.srcset = icon160 + " 160w, " + icon320 + " 320w";
      iconImg.sizes = "68px";
      iconImg.alt = "";
      iconImg.width = 160;
      iconImg.height = 144;
      iconImg.loading = "lazy";
      const textWrap = document.createElement("div");
      textWrap.append(
        makeEl("div", "dl-app-name", name),
        makeEl("div", "dl-app-role", sub)
      );
      idBox.append(iconImg, textWrap);
      top.append(idBox, makeEl("span", "version-pill", app.tag));

      const dlBtn = makeEl("a", "btn btn-app", dlLabel);
      dlBtn.href = file.url;

      const meta = makeEl("div", "dl-meta");
      const linksSpan = document.createElement("span");
      const pageLink = makeEl("a", "", pageLabel);
      pageLink.setAttribute("href", pageHref);
      pageLink.setAttribute("data-app-site", slug);
      const shaLink = makeEl("a", "", shaLabel);
      shaLink.href = app.checksums;
      shaLink.rel = "noopener noreferrer";
      linksSpan.append(pageLink, document.createTextNode(" · "), shaLink);
      meta.append(makeEl("span", "", size), linksSpan);

      card.append(top, dlBtn, meta);
      return card;
    });

    grid.replaceChildren(...cards);
  }

  function wireTablist(selector, onSelect) {
    const tabs = Array.from(document.querySelectorAll(selector));
    tabs.forEach((tab, idx) => {
      tab.addEventListener("click", () => onSelect(tab));
      tab.addEventListener("keydown", (e) => {
        const rtl = document.documentElement.dir === "rtl";
        let next = null;
        if (e.key === "ArrowRight") next = rtl ? idx - 1 : idx + 1;
        else if (e.key === "ArrowLeft") next = rtl ? idx + 1 : idx - 1;
        else if (e.key === "Home") next = 0;
        else if (e.key === "End") next = tabs.length - 1;
        if (next !== null) {
          e.preventDefault();
          const target = tabs[(next + tabs.length) % tabs.length];
          target.focus();
          onSelect(target);
        }
      });
    });
  }

  function wireMenus() {
    const appsBtn = document.getElementById("apps-menu-btn");
    const appsMenu = document.getElementById("apps-dropdown");
    if (appsBtn && appsMenu) {
      function closeApps(returnFocus) {
        appsBtn.setAttribute("aria-expanded", "false");
        appsMenu.hidden = true;
        if (returnFocus) appsBtn.focus();
      }
      appsBtn.addEventListener("click", (e) => {
        e.stopPropagation();
        const open = appsBtn.getAttribute("aria-expanded") === "true";
        appsBtn.setAttribute("aria-expanded", String(!open));
        appsMenu.hidden = open;
      });
      appsBtn.addEventListener("keydown", (e) => {
        if (e.key === "ArrowDown" && appsMenu.hidden) {
          e.preventDefault();
          appsBtn.setAttribute("aria-expanded", "true");
          appsMenu.hidden = false;
          const first = appsMenu.querySelector("a");
          if (first) first.focus();
        }
      });
      appsMenu.addEventListener("keydown", (e) => {
        if (e.key === "Escape") {
          e.preventDefault();
          closeApps(true);
        }
      });
      document.addEventListener("click", (e) => {
        if (!appsMenu.hidden && !appsMenu.contains(e.target) && e.target !== appsBtn) {
          closeApps(false);
        }
      });
      document.addEventListener("keydown", (e) => {
        if (e.key === "Escape" && !appsMenu.hidden) closeApps(true);
      });
    }

    const mobBtn = document.getElementById("mobile-menu-btn");
    const mobDrawer = document.getElementById("mobile-drawer");
    if (mobBtn && mobDrawer) {
      mobBtn.addEventListener("click", () => {
        const open = mobBtn.getAttribute("aria-expanded") === "true";
        mobBtn.setAttribute("aria-expanded", String(!open));
        mobDrawer.hidden = open;
      });
      document.addEventListener("keydown", (e) => {
        if (e.key === "Escape" && !mobDrawer.hidden) {
          mobBtn.setAttribute("aria-expanded", "false");
          mobDrawer.hidden = true;
          mobBtn.focus();
        }
      });
    }
  }

  function renderAll() {
    renderLanguage();
    renderTheme();
    renderImages();
    renderStage();
    renderJobs();
    renderAppPrimaryDownload();
    renderDownloadsHub();
    syncUrlAndLinks();
    document.documentElement.classList.remove("theme-init");
  }

  const langBtn = document.getElementById("lang-toggle");
  if (langBtn && !fixedLang) {
    langBtn.addEventListener("click", () => {
      state.lang = state.lang === "ar" ? "en" : "ar";
      safeStorageSet("maktab_lang", state.lang);
      renderAll();
    });
  }

  if (langBtn && fixedLang) {
    // The home page opens in the chosen language from now on. See head_script in apps.py.
    const remember = () => safeStorageSet("maktab_lang", fixedLang === "ar" ? "en" : "ar");
    langBtn.addEventListener("click", remember);
    langBtn.addEventListener("auxclick", (e) => { if (e.button === 1) remember(); });
  }

  const themeBtn = document.getElementById("theme-toggle");
  if (themeBtn) {
    themeBtn.addEventListener("click", () => {
      state.theme = state.theme === "dark" ? "light" : "dark";
      state.themeExplicit = true;
      safeStorageSet("maktab_theme", state.theme);
      renderTheme();
      renderImages();
      renderStage();
      renderJobs();
      syncUrlAndLinks();
    });
  }

  if (lightMedia) {
    const onSystemThemeChange = () => {
      if (state.themeExplicit || validTheme(safeStorageGet("maktab_theme"))) return;
      state.theme = systemTheme();
      renderTheme();
      renderImages();
      renderStage();
      renderJobs();
      syncUrlAndLinks();
    };
    if (typeof lightMedia.addEventListener === "function") {
      lightMedia.addEventListener("change", onSystemThemeChange);
    } else if (typeof lightMedia.addListener === "function") {
      lightMedia.addListener(onSystemThemeChange);
    }
  }

  wireTablist(".dock-tab", (tab) => {
    const matched = APP_SLUGS.find((s) => s === tab.getAttribute("data-stage-app"));
    if (matched) {
      state.stageApp = matched;
      renderStage();
    }
  });

  wireTablist(".job-tab", (tab) => {
    const matched = JOB_KEYS.find((j) => j === tab.getAttribute("data-job"));
    if (matched) {
      state.job = matched;
      renderJobs();
    }
  });

  wireTablist(".os-tab", (tab) => {
    const matched = OS_KEYS.find((o) => o === tab.getAttribute("data-os"));
    if (matched) {
      state.os = matched;
      renderDownloadsHub();
    }
  });

  wireMenus();
  renderAll();
})();
