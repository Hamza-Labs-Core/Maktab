import assert from "node:assert/strict";
import type { Page } from "playwright";

// Every icon-only control and state icon has an accessible name and a tooltip that
// shows that name (plus any shortcut), on hover and on keyboard focus.
export async function auditIcons(page: Page, lang: string) {
  const report = await page.evaluate(() => {
    // Visible words, not counting decorative (aria-hidden) parts such as key hints.
    const words = (node: Node): string => node.nodeType === Node.TEXT_NODE ? node.textContent ?? ""
      : (node as Element).getAttribute?.("aria-hidden") === "true" || (node as Element).getAttribute?.("role") === "tooltip" ? ""
      : [...node.childNodes].map(words).join("");
    const anchors = [...document.querySelectorAll("button, a[href], [role=img]")].filter(el => {
      const box = (el as HTMLElement).getBoundingClientRect();
      return box.width > 0 && box.height > 0 && (!words(el).trim() || el.querySelector(".tb-action-label"));
    });
    return anchors.map(el => {
      const tipId = el.getAttribute("data-tip");
      const tip = tipId ? document.getElementById(tipId) : null;
      return {
        id: el.id || el.getAttribute("data-app") || el.className,
        label: el.getAttribute("aria-label") ?? "",
        caption: el.querySelector(".tb-action-label")?.textContent,
        title: el.hasAttribute("title"),
        describedBy: el.getAttribute("aria-describedby"),
        tipId,
        tipRole: tip?.getAttribute("role") ?? null,
        tipText: tip?.querySelector(".tip-text")?.textContent ?? null,
        // The name of a handle has the words of a shape in it, whatever language they are in.
        said: tip?.querySelector(".tip-hint")?.textContent ?? tip?.querySelector(".tip-text")?.textContent ?? "",
      };
    });
  });
  assert.ok(report.length >= 8, "expected icon controls, found " + report.length);
  for (const item of report) {
    assert.ok(item.label.trim(), "accessible name missing on " + item.id);
    assert.equal(item.title, false, "bare title attribute on " + item.id);
    assert.ok(item.tipId, "tooltip missing on " + item.id);
    assert.equal(item.describedBy, item.tipId, "aria-describedby must name the tooltip on " + item.id);
    assert.equal(item.tipRole, "tooltip", item.id);
    const accessible = item.caption ? item.caption + " · " + item.tipText : item.tipText;
    if (item.id === "btnSaveTop" && accessible?.startsWith(item.label + " · ")) {
      assert.ok(accessible.length > item.label.length + 3, "Save requires a reason after its caption");
    } else {
      assert.equal(accessible, item.label, "tooltip text must match the accessible name on " + item.id);
    }
    assert.equal(/[\u0600-\u06FF]/.test(item.said), lang === "ar", lang + " label on " + item.id + ": " + item.label);
  }
  return report;
}
