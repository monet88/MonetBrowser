import { expect, test, type Locator, type Page } from "@playwright/test";
import { openApp, reloadApp } from "./support/app";
import { axeViolations } from "./support/axe";

const row = (page: Page, name: string) => page.locator("[role='row'][data-profile-id]", { hasText: name });
const peek = (page: Page) => page.locator("aside[data-peek]");

// The kit Select as an APG select-only combobox (audit Phase C, Tasks 18 and 19).

test("P then the arrows, a typed name and Enter bind a proxy, all from the keyboard", async ({ page }) => {
  await openApp(page);
  await row(page, "Sandbox").locator("[data-cell='status']").click();
  if (await peek(page).count()) await page.keyboard.press("Escape");
  await row(page, "Sandbox").focus();
  await page.keyboard.press("p");
  // The picker is a search field over the list (Task 18): the field has the keys at once.
  const field = page.getByRole("dialog", { name: /Proxy/ }).getByRole("combobox", { name: "Proxy", exact: true });
  await expect(field).toBeFocused();
  await page.keyboard.press("ArrowDown");
  await expect(page.getByRole("listbox")).toBeVisible();
  // Typing filters the list and highlights the first match.
  await page.keyboard.type("DC To");
  await expect(page.getByRole("option", { name: /DC Tokyo/ })).toHaveAttribute("aria-selected", "true");
  await page.keyboard.press("Enter");
  // The cell names the proxy (F7, Task 17).
  await expect(row(page, "Sandbox").locator("[data-cell='proxy']")).toContainText("DC Tokyo");
});

test("Settings: the language Select works with the arrows and keeps focus", async ({ page }) => {
  await openApp(page, { section: "settings" });
  const field = page.getByRole("combobox", { name: /language/i });
  await field.focus();
  await page.keyboard.press("ArrowDown");
  await expect(page.getByRole("listbox")).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.getByRole("listbox")).toHaveCount(0);
  await expect(field).toBeFocused();
});

test("an open Select passes axe's list rules", async ({ page }) => {
  await openApp(page, { section: "settings" });
  await page.getByRole("combobox", { name: /language/i }).click();
  await expect(page.getByRole("listbox")).toBeVisible();
  const violations = await axeViolations(page, {
    rules: ["aria-required-children", "aria-required-parent", "listitem", "aria-input-field-name", "aria-valid-attr-value", "aria-allowed-role"],
  });
  expect(violations).toEqual([]);
});

// Pair 25 review, Important 2: a searchable Select's search field hands focus
// back to the field by script, which :focus-visible carries over; after a
// mouse pick the field must not draw the keyboard ring, after a keyboard pick
// it must. Bookmarks' Folder select is searchable when there are > 8 folders.
/** The field draws the keyboard focus ring. */
const ringShown = (field: Locator) =>
  field.evaluate((el) => el.matches(":focus-visible") && getComputedStyle(el).outlineStyle !== "none");

test("a searchable Select shows the focus ring after a keyboard pick, never after a mouse pick", async ({ page }) => {
  await openApp(page, { section: "bookmarks" });
  await page.evaluate(() => {
    const m = (window as unknown as { __shardxMock: { state: { folders?: { registry: string[]; meta: Record<string, unknown> } }; save: () => void } }).__shardxMock;
    m.state.folders = {
      registry: [...(m.state.folders?.registry ?? []), "Alpha", "Bravo", "Charlie", "Delta", "Echo", "Foxtrot", "Golf", "Hotel", "India"],
      meta: m.state.folders?.meta ?? {},
    };
    m.save();
  });
  await reloadApp(page);
  await page.getByRole("button", { name: "New bookmark" }).click();
  const field = page.getByRole("dialog", { name: "New bookmark" }).getByRole("combobox", { name: "Folder", exact: true });
  await field.click();
  await page.getByRole("dialog", { name: "Folder", exact: true }).getByRole("option", { name: /^Charlie$/ }).click();
  await expect(field).toBeFocused();
  expect(await ringShown(field), "after a mouse pick").toBe(false);
  await page.keyboard.press("ArrowDown");
  await expect(page.getByRole("dialog", { name: "Folder", exact: true })).toBeVisible();
  await page.keyboard.type("India");
  await page.keyboard.press("Enter");
  await expect(field).toBeFocused();
  await expect(field).toContainText("India");
  expect(await ringShown(field), "after a keyboard pick").toBe(true);
});
