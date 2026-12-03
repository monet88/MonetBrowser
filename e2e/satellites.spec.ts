import { expect, test } from "@playwright/test";
import { openApp } from "./support/app";

// F39 (Pair 52): the two satellite windows, square, each in both themes.
// Baselines first recorded at merge point 8.
for (const theme of ["dark", "light"] as const) {
  for (const [name, hash] of [["helper", "#/?helperPanel=aed41005"], ["fleet", "#/?fleet=1"]] as const) {
    test(`satellite ${name}, ${theme}`, { tag: "@visual" }, async ({ page }) => {
      await page.setViewportSize({ width: 360, height: name === "fleet" ? 420 : 160 });
      await openApp(page, { hash, theme });
      await expect(page).toHaveScreenshot(`satellite-${name}-${theme}.png`);
    });
  }
}
