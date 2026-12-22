const root = document.documentElement;
const systemLight = matchMedia("(prefers-color-scheme: light)");
const theme = document.getElementById("theme");
function followSystem() {
  root.dataset.theme = systemLight.matches ? "light" : "dark";
}
followSystem();
systemLight.addEventListener("change", followSystem);
theme.hidden = false;
theme.onclick = () => {
  systemLight.removeEventListener("change", followSystem);
  root.dataset.theme = root.dataset.theme === "dark" ? "light" : "dark";
};

const language = document.getElementById("language");
if (language) {
  const arabicTitle = document.title;
  function localize(lang) {
    root.lang = lang;
    root.dir = lang === "ar" ? "rtl" : "ltr";
    document.title = lang === "ar" ? arabicTitle : "Maktab — Arabic and English office apps";
  }
  if (new URLSearchParams(location.search).get("lang") === "en") localize("en");
  language.hidden = false;
  language.onclick = () => localize(root.lang === "ar" ? "en" : "ar");

  const choosers = document.querySelectorAll(".packages");
  for (const details of choosers) details.open = false;
  function reveal(id) {
    const details = document.getElementById(id.slice(1))?.querySelector(".packages");
    if (details) details.open = true;
  }
  reveal(location.hash);
  addEventListener("hashchange", () => reveal(location.hash));
  const actions = document.querySelectorAll("#choices .btn");
  for (const action of actions) action.onclick = () => reveal(action.hash);
  const tabs = [...document.querySelectorAll('[role="tab"]')];
  document.querySelector('[role="tablist"]').hidden = false;
  function select(active) {
    for (const tab of tabs) {
      tab.tabIndex = tab === active ? 0 : -1;
      tab.setAttribute("aria-selected", tab === active);
      document.getElementById(tab.getAttribute("aria-controls")).hidden = tab !== active;
    }
    actions.forEach((a, i) => a.hidden = tabs[i] !== active);
    active.focus();
  }
  tabs.forEach((tab, i) => {
    tab.onclick = () => select(tab);
    tab.onkeydown = event => {
      const step = root.dir === "rtl" ? -1 : 1;
      const next = {ArrowRight:i + step, ArrowLeft:i - step, Home:0, End:tabs.length - 1}[event.key];
      if (next === undefined) return;
      event.preventDefault();
      select(tabs[(next + tabs.length) % tabs.length]);
    };
  });
} else {
  recommend().catch(() => {});
}


// Keep the platform list as the fallback for mobile and ambiguous hardware.
async function recommend() {
  const ua = navigator.userAgent;
  if (matchMedia("(max-width: 640px)").matches || navigator.userAgentData?.mobile || /Android|Mobile|iPad|iPhone|Tablet|CrOS/i.test(ua) ||
      (navigator.platform === "MacIntel" && navigator.maxTouchPoints > 1)) return;
  let system;
  if (/Linux x86_64/.test(ua)) system = "linux";
  if (/Windows.*(Win64|WOW64)/.test(ua)) system = "windows";
  const hints = await navigator.userAgentData?.getHighEntropyValues(["architecture", "bitness"]);
  if (hints?.bitness === "32") return;
  if (hints?.architecture === "arm" && /Macintosh/.test(ua) && !navigator.maxTouchPoints) {
    system = hints.platform === "macOS" ? "macos" : null;
  }
  if (hints?.architecture === "arm" && system !== "macos") return;
  if (!system) return;
  const link = document.querySelector(`[data-system="${system}"]`);
  const primary = document.getElementById("primary");
  primary.href = link.href;
  primary.replaceChildren(link.querySelector(".sr").textContent + " · ", link.querySelector("strong").cloneNode(true));
}
