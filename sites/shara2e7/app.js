// Keep the platform list as the fallback for mobile and ambiguous hardware.
async function recommend() {
  const ua = navigator.userAgent;
  if (navigator.userAgentData?.mobile || /Android|Mobile|iPad|iPhone|Tablet|CrOS/i.test(ua) ||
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
  const link = document.getElementById(system);
  const primary = document.getElementById("primary");
  primary.href = link.href;
  primary.querySelector("span").textContent = link.textContent.trim().replace(/\s+/g, " ");
}
recommend().catch(() => {});
