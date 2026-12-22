(function () {
  "use strict";

  const DOWNLOADS = {
  "web": false,
  "setupRepo": null,
  "apps": {
    "Nosos": {
      "tag": "v0.1.9",
      "color": "var(--app-nosos)",
      "btnColor": "var(--btn-nosos)",
      "icon": "img/nosos.svg",
      "arName": "نصوص",
      "enName": "Nosos",
      "arRole": "المستندات",
      "enRole": "Documents",
      "checksums": "https://github.com/Hamza-Labs-Core/Nosos/releases/download/v0.1.9/SHA256SUMS.txt",
      "files": {
        "windows": {
          "url": "https://github.com/Hamza-Labs-Core/Nosos/releases/download/v0.1.9/NososSetup-0.1.9-windows-x64.exe",
          "bytes": 39343024
        },
        "macos": {
          "url": "https://github.com/Hamza-Labs-Core/Nosos/releases/download/v0.1.9/Nosos-0.1.9-macos-arm64.tar.gz",
          "bytes": 17637352
        },
        "linux": {
          "url": "https://github.com/Hamza-Labs-Core/Nosos/releases/download/v0.1.9/Nosos-0.1.9-linux-x64.tar.gz",
          "bytes": 21352837
        }
      }
    },
    "Jadawel": {
      "tag": "v0.1.10",
      "color": "var(--app-jadawel)",
      "btnColor": "var(--btn-jadawel)",
      "icon": "img/jadawel.svg",
      "arName": "جداول",
      "enName": "Jadawel",
      "arRole": "الجداول الحسابية",
      "enRole": "Spreadsheets",
      "checksums": "https://github.com/Hamza-Labs-Core/Jadawel/releases/download/v0.1.10/SHA256SUMS.txt",
      "files": {
        "windows": {
          "url": "https://github.com/Hamza-Labs-Core/Jadawel/releases/download/v0.1.10/JadawelSetup-0.1.10-windows-x64.exe",
          "bytes": 39220152
        },
        "macos": {
          "url": "https://github.com/Hamza-Labs-Core/Jadawel/releases/download/v0.1.10/Jadawel-0.1.10-macos-arm64.tar.gz",
          "bytes": 17054417
        },
        "linux": {
          "url": "https://github.com/Hamza-Labs-Core/Jadawel/releases/download/v0.1.10/Jadawel-0.1.10-linux-x64.tar.gz",
          "bytes": 20369370
        }
      }
    },
    "Shara2e7": {
      "tag": "v0.1.8",
      "color": "var(--app-shara2e7)",
      "btnColor": "var(--btn-shara2e7)",
      "icon": "img/shara2e7.svg",
      "arName": "شرائح",
      "enName": "Shara2e7",
      "arRole": "العروض التقديمية",
      "enRole": "Presentations",
      "checksums": "https://github.com/Hamza-Labs-Core/Shara2e7/releases/download/v0.1.8/SHA256SUMS.txt",
      "files": {
        "windows": {
          "url": "https://github.com/Hamza-Labs-Core/Shara2e7/releases/download/v0.1.8/Shara2e7Setup-0.1.8-windows-x64.exe",
          "bytes": 38842816
        },
        "macos": {
          "url": "https://github.com/Hamza-Labs-Core/Shara2e7/releases/download/v0.1.8/Shara2e7-0.1.8-macos-arm64.tar.gz",
          "bytes": 17159671
        },
        "linux": {
          "url": "https://github.com/Hamza-Labs-Core/Shara2e7/releases/download/v0.1.8/Shara2e7-0.1.8-linux-x64.tar.gz",
          "bytes": 20228642
        }
      }
    },
    "Rosoom": {
      "tag": "v0.1.7",
      "color": "var(--app-rosoom)",
      "btnColor": "var(--btn-rosoom)",
      "icon": "img/rosoom.svg",
      "arName": "رسوم",
      "enName": "Rosoom",
      "arRole": "المخططات",
      "enRole": "Diagrams",
      "checksums": "https://github.com/Hamza-Labs-Core/Rosoom/releases/download/v0.1.7/SHA256SUMS.txt",
      "files": {
        "windows": {
          "url": "https://github.com/Hamza-Labs-Core/Rosoom/releases/download/v0.1.7/RosoomSetup-0.1.7-windows-x64.exe",
          "bytes": 38549944
        },
        "macos": {
          "url": "https://github.com/Hamza-Labs-Core/Rosoom/releases/download/v0.1.7/Rosoom-0.1.7-macos-arm64.tar.gz",
          "bytes": 16791609
        },
        "linux": {
          "url": "https://github.com/Hamza-Labs-Core/Rosoom/releases/download/v0.1.7/Rosoom-0.1.7-linux-x64.tar.gz",
          "bytes": 20544167
        }
      }
    },
    "Wathaeq": {
      "tag": "v0.1.8",
      "color": "var(--app-wathaeq)",
      "btnColor": "var(--btn-wathaeq)",
      "icon": "img/wathaeq.svg",
      "arName": "وثائق",
      "enName": "Wathaeq",
      "arRole": "ملفات PDF",
      "enRole": "PDF Viewer",
      "checksums": "https://github.com/Hamza-Labs-Core/Wathaeq/releases/download/v0.1.8/SHA256SUMS.txt",
      "files": {
        "windows": {
          "url": "https://github.com/Hamza-Labs-Core/Wathaeq/releases/download/v0.1.8/WathaeqSetup-0.1.8-windows-x64.exe",
          "bytes": 37065144
        },
        "macos": {
          "url": "https://github.com/Hamza-Labs-Core/Wathaeq/releases/download/v0.1.8/Wathaeq-0.1.8-macos-arm64.tar.gz",
          "bytes": 15026200
        },
        "linux": {
          "url": "https://github.com/Hamza-Labs-Core/Wathaeq/releases/download/v0.1.8/Wathaeq-0.1.8-linux-x64.tar.gz",
          "bytes": 19412694
        }
      }
    },
    "Bareed": {
      "tag": "v0.6.59",
      "color": "var(--app-bareed)",
      "btnColor": "var(--btn-bareed)",
      "icon": "img/bareed.svg",
      "arName": "بريد",
      "enName": "Bareed",
      "arRole": "البريد والتقويم",
      "enRole": "Mail & Calendar",
      "checksums": "https://github.com/Hamza-Labs-Core/Bareed/releases/download/v0.6.59/SHA256SUMS.txt",
      "files": {
        "windows": {
          "url": "https://github.com/Hamza-Labs-Core/Bareed/releases/download/v0.6.59/BareedSetup-0.6.59-windows-x64.exe",
          "bytes": 59543968
        },
        "macos": {
          "url": "https://github.com/Hamza-Labs-Core/Bareed/releases/download/v0.6.59/BareedSetup-0.6.59-macos-arm64.tar.gz",
          "bytes": 47806175
        },
        "linux": {
          "url": "https://github.com/Hamza-Labs-Core/Bareed/releases/download/v0.6.59/BareedSetup-0.6.59-linux-x64.tar.gz",
          "bytes": 56752036
        }
      }
    }
  }
};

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
      arCap: "مستندات DOCX وODT مع اتجاه مستقل لكل فقرة، ومخطط عناوين وجداول.",
      enCap: "DOCX and ODT documents with independent paragraph direction, outline, and tables.",
      arAlt: "نافذة تطبيق نصوص يعرض تقرير مبيعات دار الخزف",
      enAlt: "Full window of Nosos editing the Loom Yard quarterly report"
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
      arCap: "عمود A على اليمين، تقويم أم القرى، شريط صيغ، تجميد أجزاء، ولوحة أوامر Ctrl+K.",
      enCap: "Column A on the right, Umm al-Qura dates, formula bar, frozen panes, and Ctrl+K command palette.",
      arAlt: "نافذة تطبيق جداول يعرض مبيعات الفروع بالتاريخ الهجري",
      enAlt: "Full window of Jadawel showing branch sales with Hijri dates"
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
      arCap: "عروض عربية من اليمين، بدء العرض بـ F5، وملاحظات المتحدث في نافذة مستقلة.",
      enCap: "Right-to-left decks, F5 presentation mode, and speaker notes in a separate window.",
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
      arCap: "مخططات .drawio بأسهم منحنية وتسميات عربية وإنجليزية وطبقات وتصدير SVG وPNG.",
      enCap: ".drawio workflows with curved connectors, Arabic/English labels, layers, and SVG/PNG export.",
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
      arCap: "قراءة ملفات PDF والبحث بالعربية، مع منظّم صفحات وعلامة مائية وحفظ نسخة مستقلة.",
      enCap: "PDF viewer with Arabic search, page organizer, text watermarks, and separate copy saving.",
      arAlt: "نافذة تطبيق وثائق يعرض ملف PDF مع المصغّرات وشريط البحث",
      enAlt: "Full window of Wathaeq displaying a PDF with page thumbnails and search"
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
  const fixedLang = body.getAttribute("data-fixed-lang");
  const assetPrefix = body.getAttribute("data-asset-prefix") || "";
  const params = getParams();

  const state = {
    lang: fixedLang || (params.get("lang") === "en" ? "en" : (params.get("lang") === "ar" ? "ar" : (safeStorageGet("maktab_lang") || "ar"))),
    theme: params.get("theme") === "light" ? "light" : (params.get("theme") === "dark" ? "dark" : (safeStorageGet("maktab_theme") || "dark")),
    os: detectOS(),
    stageApp: "nosos",
    job: "report"
  };

  function formatMB(bytes, lang) {
    const mb = (bytes / 1000000).toFixed(1);
    return lang === "ar" ? mb + " ميجابايت" : mb + " MB";
  }

  function osShort(os) {
    if (os === "macos") return "macOS";
    if (os === "linux") return "Linux";
    return "Windows";
  }

  function appSiteUrl(slug, lang) {
    if (slug === "bareed") {
      return assetPrefix + "bareed/?lang=" + lang + "&theme=" + state.theme;
    }
    return "https://" + slug + ".hamzalabs.dev/" + (lang === "ar" ? "ar/" : "") + "?theme=" + state.theme;
  }

  function carryParams(rawHref) {
    if (!rawHref) return rawHref;
    if (/^(mailto:|tel:|#)/i.test(rawHref)) return rawHref;
    if (/^https?:\/\//i.test(rawHref)) {
      if (rawHref.includes(".hamzalabs.dev")) {
        try {
          const u = new URL(rawHref);
          if (u.hostname === "bareed.hamzalabs.dev") return rawHref;
          u.searchParams.set("theme", state.theme);
          if (u.hostname === "maktab.hamzalabs.dev") u.searchParams.set("lang", state.lang);
          return u.toString();
        } catch {
          return rawHref;
        }
      }
      return rawHref;
    }
    const parts = rawHref.split("#");
    const hash = parts.length > 1 ? "#" + parts[1] : "";
    const basePart = parts[0].split("?")[0];
    if (fixedLang) {
      return basePart + "?theme=" + state.theme + hash;
    }
    return basePart + "?lang=" + state.lang + "&theme=" + state.theme + hash;
  }

  function syncUrlAndLinks() {
    try {
      const url = new URL(window.location.href);
      if (!fixedLang) url.searchParams.set("lang", state.lang);
      url.searchParams.set("theme", state.theme);
      window.history.replaceState(null, "", url.pathname + url.search + url.hash);
    } catch {}

    document.querySelectorAll("a[href]").forEach((a) => {
      if (!a.dataset.rawHref) {
        a.dataset.rawHref = a.getAttribute("href");
      }
      const raw = a.dataset.rawHref;
      if (a.hasAttribute("data-bareed-site")) {
        a.setAttribute("href", state.lang === "ar" ? "https://bareed.hamzalabs.dev/ar/" : "https://bareed.hamzalabs.dev/");
      } else if (a.hasAttribute("data-app-site")) {
        const slug = a.getAttribute("data-app-site");
        if (slug === "bareed") {
          a.setAttribute("href", carryParams(raw));
        } else {
          a.setAttribute("href", "https://" + slug + ".hamzalabs.dev/" + (state.lang === "ar" ? "ar/" : "") + "?theme=" + state.theme);
        }
      } else {
        a.setAttribute("href", carryParams(raw));
      }
    });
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
    icon.innerHTML = isLight
      ? '<path d="M21 12.79A9 9 0 1 1 11.21 3 7 7 0 0 0 21 12.79z"></path>'
      : '<circle cx="12" cy="12" r="4"></circle><path d="M12 2v2M12 20v2M4.93 4.93l1.41 1.41M17.66 17.66l1.41 1.41M2 12h2M20 12h2M6.34 17.66l-1.41 1.41M19.07 4.93l-1.41 1.41"></path>';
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
      el.setAttribute("aria-label", el.getAttribute(ar ? "data-aria-ar" : "data-aria-en"));
    });

    const langBtn = document.getElementById("lang-toggle");
    const langTxt = document.getElementById("lang-toggle-text");
    if (langBtn && langTxt && !fixedLang) {
      langTxt.textContent = ar ? "English" : "العربية";
      langBtn.setAttribute("aria-label", ar ? "Switch language to English" : "التبديل إلى اللغة العربية");
    }
  }

  function renderImages() {
    document.querySelectorAll("img[data-shot]").forEach((img) => {
      const base = img.getAttribute("data-shot");
      img.src = assetPrefix + "img/" + base + "-" + state.lang + "-" + state.theme + ".webp";
      const altAttr = state.lang === "ar" ? "data-alt-ar" : "data-alt-en";
      const alt = img.getAttribute(altAttr);
      if (alt) img.alt = alt;
    });
  }

  function renderStage() {
    const stage = document.getElementById("hero-stage");
    if (!stage) return;
    const app = STAGE_APPS[state.stageApp];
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
    link.dataset.rawHref = appSiteUrl(app.slug, state.lang);
    link.setAttribute("data-app-site", app.slug);
    link.textContent = state.lang === "ar" ? app.arLink : app.enLink;
    img.src = assetPrefix + "img/" + state.stageApp + "-" + state.lang + "-" + state.theme + ".webp";
    img.alt = state.lang === "ar" ? app.arAlt : app.enAlt;
    cap.textContent = state.lang === "ar" ? app.arCap : app.enCap;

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
      panel.hidden = panel.getAttribute("data-job-panel") !== state.job;
    });
  }

  function renderAppPrimaryDownload() {
    const btn = document.getElementById("app-primary-dl");
    if (!btn) return;
    const appKey = btn.getAttribute("data-app-key");
    const app = DOWNLOADS.apps[appKey];
    if (!app) return;
    const file = app.files[state.os];
    const size = formatMB(file.bytes, state.lang);
    btn.href = file.url;
    btn.textContent = state.lang === "ar"
      ? "تنزيل " + app.arName + " لنظام " + osShort(state.os) + " (" + size + ")"
      : "Download " + app.enName + " for " + osShort(state.os) + " (" + size + ")";
    ["windows", "macos", "linux"].forEach((k) => {
      const card = document.getElementById("card-" + k);
      if (card) card.classList.toggle("recommended", k === state.os);
    });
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

    const setupBanner = document.getElementById("setup-banner");
    const setupNote = document.getElementById("setup-note");
    if (setupBanner) {
      if (DOWNLOADS.setupRepo) {
        setupBanner.hidden = false;
        if (setupNote) setupNote.hidden = true;
        const setupLink = document.getElementById("setup-link");
        if (setupLink) {
          setupLink.href = "https://github.com/Hamza-Labs-Core/" + DOWNLOADS.setupRepo + "/releases/latest/download/MaktabSetup-windows-x64.exe";
        }
      } else {
        setupBanner.hidden = true;
        if (setupNote) setupNote.hidden = false;
      }
    }

    grid.innerHTML = Object.entries(DOWNLOADS.apps).map(([key, app]) => {
      const file = app.files[os];
      const size = formatMB(file.bytes, state.lang);
      const name = state.lang === "ar" ? app.arName : app.enName;
      const sub = state.lang === "ar" ? app.enName + " · " + app.arRole : app.arName + " · " + app.enRole;
      const dlLabel = state.lang === "ar" ? "تنزيل لنظام " + osName : "Download for " + osName;
      const shaLabel = state.lang === "ar" ? "بصمات SHA-256" : "SHA256SUMS.txt";
      const pageLabel = state.lang === "ar" ? "تعرّف على " + app.arName : "Explore " + app.enName;
      const slug = key.toLowerCase();
      const pageHref = appSiteUrl(slug, state.lang);

      return (
        '<article class="dl-card" style="--app-color:' + app.color + '; --app-btn:' + app.btnColor + ';">' +
          '<div class="dl-card-top">' +
            '<div class="dl-app-id">' +
              '<img src="' + assetPrefix + app.icon + '" alt="" width="36" height="36" />' +
              '<div>' +
                '<div class="dl-app-name">' + name + '</div>' +
                '<div class="dl-app-role">' + sub + '</div>' +
              '</div>' +
            '</div>' +
            '<span class="version-pill">' + app.tag + '</span>' +
          '</div>' +
          '<a class="btn btn-app" href="' + file.url + '">' + dlLabel + '</a>' +
          '<div class="dl-meta">' +
            '<span>' + size + '</span>' +
            '<span><a href="' + pageHref + '">' + pageLabel + '</a> · <a href="' + app.checksums + '" rel="noopener noreferrer">' + shaLabel + '</a></span>' +
          '</div>' +
        '</article>'
      );
    }).join("");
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
  }

  const langBtn = document.getElementById("lang-toggle");
  if (langBtn && !fixedLang) {
    langBtn.addEventListener("click", () => {
      state.lang = state.lang === "ar" ? "en" : "ar";
      safeStorageSet("maktab_lang", state.lang);
      renderAll();
    });
  }

  const themeBtn = document.getElementById("theme-toggle");
  if (themeBtn) {
    themeBtn.addEventListener("click", () => {
      state.theme = state.theme === "dark" ? "light" : "dark";
      safeStorageSet("maktab_theme", state.theme);
      renderTheme();
      renderImages();
      renderStage();
      syncUrlAndLinks();
    });
  }

  wireTablist(".dock-tab", (tab) => {
    state.stageApp = tab.getAttribute("data-stage-app");
    renderStage();
  });

  wireTablist(".job-tab", (tab) => {
    state.job = tab.getAttribute("data-job");
    renderJobs();
  });

  wireTablist(".os-tab", (tab) => {
    state.os = tab.getAttribute("data-os");
    renderDownloadsHub();
  });

  wireMenus();
  renderAll();
})();
