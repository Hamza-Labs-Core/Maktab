//! The Maktab suite switcher: the seven apps, their file-type tags, icons and pages.
//!
//! In the browser there are no sibling executables to launch, so every other app links
//! to its page on the Maktab site instead of pretending it is installed here.

use crate::locale::LocaleStrings;

/// Stable identifier for each app in the Maktab suite, in switcher order.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum SuiteApp {
    Maktab,
    Nosos,
    Jadawel,
    Shara2e7,
    Wathaeq,
    Rosoom,
    Bareed,
}

/// Switcher order from the approved design language.
pub const SUITE_APPS: [SuiteApp; 7] = [
    SuiteApp::Maktab,
    SuiteApp::Nosos,
    SuiteApp::Jadawel,
    SuiteApp::Shara2e7,
    SuiteApp::Wathaeq,
    SuiteApp::Rosoom,
    SuiteApp::Bareed,
];

/// Public site that hosts each app's page.
pub const SUITE_SITE: &str = "https://maktab.hamzalabs.dev";

impl SuiteApp {
    /// Lowercase slug used for anchors and `data-suite` attributes.
    pub const fn slug(self) -> &'static str {
        match self {
            Self::Maktab => "maktab",
            Self::Nosos => "nosos",
            Self::Jadawel => "jadawel",
            Self::Shara2e7 => "shara2e7",
            Self::Wathaeq => "wathaeq",
            Self::Rosoom => "rosoom",
            Self::Bareed => "bareed",
        }
    }

    /// File-type tag shown beside the app name (always rendered LTR-isolated).
    pub const fn tag(self) -> &'static str {
        match self {
            Self::Maktab => "HUB",
            Self::Nosos => "DOCX",
            Self::Jadawel => "XLSX",
            Self::Shara2e7 => "PPTX",
            Self::Wathaeq => "PDF",
            Self::Rosoom => "SVG",
            Self::Bareed => "IMAP",
        }
    }

    /// Page for a sibling app on the Maktab site; `None` for this app (Maktab itself).
    pub const fn page_url(self) -> Option<&'static str> {
        match self {
            Self::Maktab => None,
            Self::Nosos => Some("https://maktab.hamzalabs.dev/#app-nosos"),
            Self::Jadawel => Some("https://maktab.hamzalabs.dev/#app-jadawel"),
            Self::Shara2e7 => Some("https://maktab.hamzalabs.dev/#app-shara2e7"),
            Self::Wathaeq => Some("https://maktab.hamzalabs.dev/#app-wathaeq"),
            Self::Rosoom => Some("https://maktab.hamzalabs.dev/#app-rosoom"),
            Self::Bareed => Some("https://maktab.hamzalabs.dev/#app-bareed"),
        }
    }

    /// Localized display name.
    pub fn name(self, strings: &LocaleStrings) -> String {
        match self {
            Self::Maktab => strings.brand.clone(),
            Self::Nosos => strings.app_nosos.clone(),
            Self::Jadawel => strings.app_jadawel.clone(),
            Self::Shara2e7 => strings.app_shara2e7.clone(),
            Self::Wathaeq => strings.app_wathaeq.clone(),
            Self::Rosoom => strings.app_rosoom.clone(),
            Self::Bareed => strings.app_bareed.clone(),
        }
    }

    /// Inline SVG of the app's approved icon (static markup, gradient ids prefixed so
    /// several icons can share one page).
    pub const fn icon_svg(self) -> &'static str {
        match self {
            Self::Maktab => ICON_MAKTAB,
            Self::Nosos => ICON_NOSOS,
            Self::Jadawel => ICON_JADAWEL,
            Self::Shara2e7 => ICON_SHARA2E7,
            Self::Wathaeq => ICON_WATHAEQ,
            Self::Rosoom => ICON_ROSOOM,
            Self::Bareed => ICON_BAREED,
        }
    }
}

// The Maktab icon is `assets/logo-small.svg` unchanged; the others are the approved
// suite icons from the design-language spec.
const ICON_MAKTAB: &str = r##"<svg aria-hidden="true" focusable="false" viewBox="0 0 16 16"><defs><linearGradient id="mk-tile" x2=".25" y2="1"><stop stop-color="#454f65"/><stop offset="1" stop-color="#141824"/></linearGradient></defs><rect width="16" height="16" rx="4" fill="url(#mk-tile)"/><rect x="3.5" y="1.7" width="9" height="1.35" rx=".5" fill="#75a3fa"/><rect x="3.1" y="3.1" width="9.8" height="1.35" rx=".5" fill="#60d697"/><rect x="2.7" y="4.5" width="10.6" height="1.35" rx=".5" fill="#ffa55d"/><rect x="2.4" y="5.9" width="11.2" height="1.35" rx=".5" fill="#f47c84"/><rect x="2.1" y="7.3" width="11.8" height="1.35" rx=".5" fill="#49d4da"/><path fill="#fff" d="M2 8.8H5.5L6.6 10Q8 10.9 9.4 10L10.5 8.8H14V11.6Q14 13.8 11.8 13.8H4.2Q2 13.8 2 11.6Z"/></svg>"##;

const ICON_NOSOS: &str = r##"<svg aria-hidden="true" focusable="false" viewBox="0 0 128 128"><defs><linearGradient id="ns-bg" x1="0" y1="0" x2=".45" y2="1"><stop stop-color="#60a5fa"/><stop offset=".5" stop-color="#2563eb"/><stop offset="1" stop-color="#1e3a8a"/></linearGradient><linearGradient id="ns-sheet" x1="0" y1="0" x2=".2" y2="1"><stop stop-color="#ffffff"/><stop offset="1" stop-color="#dbeafe"/></linearGradient><linearGradient id="ns-nib" x1="0" y1="0" x2=".3" y2="1"><stop stop-color="#1e293b"/><stop offset="1" stop-color="#0b132b"/></linearGradient></defs><path fill="url(#ns-bg)" d="M64 2C90 2 103 2 114 13S126 38 126 64 125 104 114 115 90 126 64 126 25 126 14 115 2 90 2 64 3 24 14 13 38 2 64 2Z"/><path fill="url(#ns-sheet)" d="M24 31Q24 21 34 21H78Q88 21 88 31V96Q88 106 78 106H34Q24 106 24 96Z"/><rect x="44" y="38" width="32" height="7" rx="3.5" fill="#1d4ed8"/><rect x="36" y="53" width="40" height="6" rx="3" fill="#93c5fd"/><rect x="48" y="67" width="28" height="6" rx="3" fill="#93c5fd"/><rect x="36" y="81" width="26" height="6" rx="3" fill="#bfdbfe"/><path fill="url(#ns-nib)" d="M107 40L114 47Q117 50 114 53L80 87L64 91L68 75L101 40Q104 37 107 40Z"/><path fill="#60a5fa" d="M77 84L64 91L71 78Z"/><circle cx="88" cy="66" r="3" fill="#ffffff"/></svg>"##;

const ICON_JADAWEL: &str = r##"<svg aria-hidden="true" focusable="false" viewBox="0 0 128 128"><defs><linearGradient id="jd-bg" x1="0" y1="0" x2=".45" y2="1"><stop stop-color="#6ee7b7"/><stop offset=".5" stop-color="#10b981"/><stop offset="1" stop-color="#065f46"/></linearGradient><linearGradient id="jd-frame" x2="0" y2="1"><stop stop-color="#064e3b"/><stop offset="1" stop-color="#022c22"/></linearGradient><linearGradient id="jd-cell" x2=".2" y2="1"><stop stop-color="#ffffff"/><stop offset="1" stop-color="#d1fae5"/></linearGradient></defs><path fill="url(#jd-bg)" d="M64 2C90 2 103 2 114 13S126 38 126 64 125 104 114 115 90 126 64 126 25 126 14 115 2 90 2 64 3 24 14 13 38 2 64 2Z"/><rect x="20" y="22" width="88" height="84" rx="16" fill="url(#jd-frame)"/><rect x="30" y="32" width="68" height="14" rx="5" fill="#10b981"/><rect x="74" y="36" width="18" height="6" rx="3" fill="#022c22"/><rect x="36" y="36" width="28" height="6" rx="3" fill="#ecfdf5"/><rect x="30" y="53" width="38" height="18" rx="5" fill="url(#jd-cell)"/><rect x="74" y="53" width="24" height="18" rx="5" fill="#34d399"/><rect x="30" y="77" width="38" height="19" rx="5" fill="url(#jd-cell)"/><rect x="74" y="77" width="24" height="19" rx="5" fill="url(#jd-cell)"/><rect x="37" y="88" width="5" height="5" rx="1.5" fill="#059669"/><rect x="45" y="84" width="5" height="9" rx="1.5" fill="#059669"/><rect x="53" y="81" width="5" height="12" rx="1.5" fill="#064e3b"/></svg>"##;

const ICON_SHARA2E7: &str = r##"<svg aria-hidden="true" focusable="false" viewBox="0 0 128 128"><defs><linearGradient id="sh-bg" x1="0" y1="0" x2=".45" y2="1"><stop stop-color="#fdba74"/><stop offset=".5" stop-color="#f97316"/><stop offset="1" stop-color="#9a3412"/></linearGradient><linearGradient id="sh-deck" x2="0" y2="1"><stop stop-color="#ffffff"/><stop offset="1" stop-color="#ffedd5"/></linearGradient><linearGradient id="sh-ink" x2="0" y2="1"><stop stop-color="#431407"/><stop offset="1" stop-color="#270b04"/></linearGradient></defs><path fill="url(#sh-bg)" d="M64 2C90 2 103 2 114 13S126 38 126 64 125 104 114 115 90 126 64 126 25 126 14 115 2 90 2 64 3 24 14 13 38 2 64 2Z"/><rect x="34" y="20" width="60" height="40" rx="9" fill="#fed7aa" opacity=".65"/><rect x="26" y="30" width="76" height="48" rx="10" fill="#ffedd5" opacity=".88"/><rect x="19" y="41" width="90" height="62" rx="12" fill="url(#sh-ink)"/><rect x="27" y="49" width="74" height="46" rx="7" fill="url(#sh-deck)"/><path fill="#f97316" d="M27 83Q48 70 68 80T101 77V88Q101 95 94 95H34Q27 95 27 88Z"/><circle cx="82" cy="64" r="9" fill="#fb923c"/><path fill="url(#sh-ink)" d="M40 58H62Q65 58 65 61T62 64H40Q37 64 37 61T40 58Z"/></svg>"##;

const ICON_WATHAEQ: &str = r##"<svg aria-hidden="true" focusable="false" viewBox="0 0 128 128"><defs><linearGradient id="wq-bg" x1="0" y1="0" x2=".45" y2="1"><stop stop-color="#fda4af"/><stop offset=".5" stop-color="#e11d48"/><stop offset="1" stop-color="#881337"/></linearGradient><linearGradient id="wq-sheet" x2=".2" y2="1"><stop stop-color="#ffffff"/><stop offset="1" stop-color="#ffe4e6"/></linearGradient><linearGradient id="wq-seal" x2="0" y2="1"><stop stop-color="#4c0519"/><stop offset="1" stop-color="#2a030f"/></linearGradient></defs><path fill="url(#wq-bg)" d="M64 2C90 2 103 2 114 13S126 38 126 64 125 104 114 115 90 126 64 126 25 126 14 115 2 90 2 64 3 24 14 13 38 2 64 2Z"/><path fill="url(#wq-sheet)" d="M24 31Q24 20 35 20H72L96 44V93Q96 104 85 104H35Q24 104 24 93Z"/><path fill="#f43f5e" d="M72 20L96 44H81Q72 44 72 35Z"/><rect x="36" y="40" width="26" height="6.5" rx="3.2" fill="#9f1239"/><rect x="36" y="54" width="44" height="6" rx="3" fill="#fda4af"/><rect x="36" y="67" width="30" height="6" rx="3" fill="#fecdd3"/><circle cx="84" cy="84" r="24" fill="url(#wq-seal)"/><circle cx="84" cy="84" r="18" fill="none" stroke="#fda4af" stroke-width="2.5" stroke-dasharray="4 3"/><path fill="none" stroke="#ffffff" stroke-width="5.5" stroke-linecap="round" stroke-linejoin="round" d="M75 84.5L81.5 91L94 77.5"/></svg>"##;

const ICON_ROSOOM: &str = r##"<svg aria-hidden="true" focusable="false" viewBox="0 0 128 128"><defs><linearGradient id="rs-bg" x1="0" y1="0" x2=".45" y2="1"><stop stop-color="#67e8f9"/><stop offset=".5" stop-color="#06b6d4"/><stop offset="1" stop-color="#155e75"/></linearGradient><linearGradient id="rs-ink" x2="0" y2="1"><stop stop-color="#083344"/><stop offset="1" stop-color="#041f2a"/></linearGradient></defs><path fill="url(#rs-bg)" d="M64 2C90 2 103 2 114 13S126 38 126 64 125 104 114 115 90 126 64 126 25 126 14 115 2 90 2 64 3 24 14 13 38 2 64 2Z"/><path fill="none" stroke="url(#rs-ink)" stroke-width="11" stroke-linecap="round" d="M36 40C72 40 56 88 92 88"/><line x1="36" y1="40" x2="88" y2="40" stroke="#ffffff" stroke-width="3.5" stroke-linecap="round" opacity=".8"/><circle cx="88" cy="40" r="6" fill="#ffffff"/><rect x="20" y="24" width="32" height="32" rx="10" fill="url(#rs-ink)"/><rect x="29" y="33" width="14" height="14" rx="4.5" fill="#ffffff"/><path fill="url(#rs-ink)" d="M88 64Q92 60 96 64L112 80Q116 84 112 88L96 104Q92 108 88 104L72 88Q68 84 72 80Z"/><path fill="#ffffff" d="M90 75Q92 73 94 75L101 82Q103 84 101 86L94 93Q92 95 90 93L83 86Q81 84 83 82Z"/></svg>"##;

const ICON_BAREED: &str = r##"<svg aria-hidden="true" focusable="false" viewBox="0 0 128 128"><defs><linearGradient id="br-bg" x1="0" y1="0" x2=".45" y2="1"><stop stop-color="#c4b5fd"/><stop offset=".5" stop-color="#7c3aed"/><stop offset="1" stop-color="#4c1d95"/></linearGradient><linearGradient id="br-ink" x2="0" y2="1"><stop stop-color="#2e1065"/><stop offset="1" stop-color="#170733"/></linearGradient><linearGradient id="br-paper" x2=".2" y2="1"><stop stop-color="#ffffff"/><stop offset="1" stop-color="#ede9fe"/></linearGradient></defs><path fill="url(#br-bg)" d="M64 2C90 2 103 2 114 13S126 38 126 64 125 104 114 115 90 126 64 126 25 126 14 115 2 90 2 64 3 24 14 13 38 2 64 2Z"/><path fill="url(#br-paper)" d="M30 27Q30 21 36 21H92Q98 21 98 27V44L64 64L30 44Z"/><rect x="44" y="31" width="40" height="5.5" rx="2.75" fill="#7c3aed"/><rect x="52" y="41" width="24" height="5" rx="2.5" fill="#c4b5fd"/><path fill="url(#br-ink)" d="M19 42Q19 37 23 39.5L56 60Q64 65 72 60L105 39.5Q109 37 109 42V58C109 78 96 86 75 86H53C32 86 19 78 19 58Z"/><path fill="#ffffff" d="M61 93Q64 90 67 93L73 99Q76 102 73 105L67 111Q64 114 61 111L55 105Q52 102 55 99Z"/></svg>"##;
