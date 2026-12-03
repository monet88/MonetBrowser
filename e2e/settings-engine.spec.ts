import { expect, test, type Page } from "@playwright/test";
import { openApp, openEditForm, reloadApp, row, waitForIdle } from "./support/app";
import { ADMIN_INVITE, joinTeam } from "./support/team";

type Mock = {
  __shardxMock: {
    state: { settings: Record<string, unknown>; running: Record<string, unknown> };
    calls: Record<string, number>;
  };
};

const storedSetting = (page: Page, key: string) =>
  page.evaluate((k) => (window as unknown as Mock).__shardxMock.state.settings[k], key);
const callCount = (page: Page, cmd: string) =>
  page.evaluate((c) => (window as unknown as Mock).__shardxMock.calls[c] ?? 0, cmd);

const tab = (page: Page, name: string) =>
  page.getByRole("tablist", { name: "Settings sections" }).getByRole("tab", { name, exact: true });
const bar = (page: Page) => page.locator("[data-save-bar]");
const saveBtn = (page: Page) => bar(page).getByRole("button", { name: "Save", exact: true });
const dontSaveBtn = (page: Page) => bar(page).getByRole("button", { name: "Don’t save" });
const guard = (page: Page) => page.getByRole("alertdialog", { name: "Save changes to Settings?" });
const nav = (page: Page, section: string) => page.locator(`aside [data-nav='${section}']`).click();
const engineRow = (page: Page) => page.locator("[data-setting='browser-engine']");
const toast = (page: Page, text: string | RegExp) => page.locator("[data-toast]").filter({ hasText: text });

test("Browser engine row preserves 12-tab Settings, 1-line help, pre-cutover note, and Use default reset", async ({ page }) => {
  await openApp(page, { section: "settings" });
  const tabs = page.getByRole("tablist", { name: "Settings sections" }).getByRole("tab");
  await expect(tabs).toHaveText([
    "General", "Appearance", "Profile defaults", "Templates", "Tags", "Views",
    "API & MCP", "Helper", "Storage", "Sync", "Other", "About",
  ]);

  const rowBox = engineRow(page);
  await expect(rowBox).toBeVisible();
  const helpBox = await rowBox.locator("[data-setting-help]").boundingBox();
  expect(helpBox!.height).toBeLessThanOrEqual(19);

  await expect(rowBox.getByRole("radio", { name: "Chromix", exact: true })).toBeVisible();
  await expect(rowBox.getByRole("radio", { name: "Google Chrome", exact: true })).toBeVisible();
  await expect(rowBox.locator("[data-engine-default-note]")).toHaveText(
    "Using ShardX (default) until you choose Chromix or Google Chrome.",
  );

  // Selecting Chromix shows installed status and Use default reset.
  await rowBox.getByRole("radio", { name: "Chromix", exact: true }).click();
  await expect(bar(page)).toBeVisible();
  await expect(rowBox).toContainText("Chromix 157.0.8103.78 is installed.");
  await expect(rowBox.locator("[data-engine-use-default]")).toBeVisible();

  // Clicking Use default restores the unset pre-cutover default with nothing left dirty.
  await rowBox.locator("[data-engine-use-default]").click();
  await expect(rowBox.locator("[data-engine-default-note]")).toBeVisible();
  await expect(bar(page)).toHaveCount(0);
});

test("post-cutover build shows Chromix (default) and Google Chrome without pre-cutover note", async ({ page }) => {
  await page.addInitScript(() => {
    Object.assign(window, { __shardxMockChromixDefault: true });
  });
  await openApp(page, { section: "settings" });
  const rowBox = engineRow(page);
  await expect(rowBox.getByRole("radio", { name: "Chromix (default)", exact: true })).toHaveAttribute("aria-checked", "true");
  await expect(rowBox.getByRole("radio", { name: "Google Chrome", exact: true })).toBeVisible();
  await expect(rowBox.locator("[data-engine-default-note]")).toHaveCount(0);
  await expect(rowBox.locator("[data-engine-use-default]")).toHaveCount(0);
});

test("Browser engine selection integrates with Save, Don't save, Unsaved guard, and reopening Settings", async ({ page }) => {
  await openApp(page, { section: "settings" });
  const rowBox = engineRow(page);

  // Selecting Google Chrome marks the draft dirty without saving immediately.
  await rowBox.getByRole("radio", { name: "Google Chrome", exact: true }).click();
  await expect(bar(page)).toBeVisible();
  expect(await storedSetting(page, "browser_engine")).toBeNull();

  // Don't save discards the engine choice.
  await dontSaveBtn(page).click();
  await expect(bar(page)).toHaveCount(0);
  await expect(rowBox.locator("[data-engine-default-note]")).toBeVisible();
  expect(await storedSetting(page, "browser_engine")).toBeNull();

  // Leaving Settings while dirty opens the unsaved-changes guard.
  await rowBox.getByRole("radio", { name: "Chromix", exact: true }).click();
  await nav(page, "proxies");
  await expect(guard(page)).toBeVisible();
  await guard(page).getByRole("button", { name: "Cancel" }).click();
  await expect(page.locator("main")).toHaveAttribute("data-section", "settings");

  await nav(page, "proxies");
  await guard(page).getByRole("button", { name: "Save", exact: true }).click();
  await expect(page.locator("main")).toHaveAttribute("data-section", "proxies");
  await expect(toast(page, "Settings saved")).toBeVisible();
  expect(await storedSetting(page, "browser_engine")).toBe("chromix");

  // Reopening Settings and reloading preserves the saved choice.
  await nav(page, "settings");
  await expect(engineRow(page).getByRole("radio", { name: "Chromix", exact: true })).toHaveAttribute("aria-checked", "true");
  await reloadApp(page);
  await expect(engineRow(page).getByRole("radio", { name: "Chromix", exact: true })).toHaveAttribute("aria-checked", "true");
});

test("Google Chrome auto-detect, Browse picker, Use detected reset, and invalid-path inline recovery", async ({ page }) => {
  await page.addInitScript(() => {
    Object.assign(window, { __shardxMockOpenFile: "C:\\Picked\\Google\\Chrome\\chrome.exe" });
  });
  await openApp(page, { section: "settings" });
  const rowBox = engineRow(page);
  await rowBox.getByRole("radio", { name: "Google Chrome", exact: true }).click();

  // Auto-detected path validates and shows ready status.
  await expect(rowBox.locator("[data-chrome-ready]")).toHaveText("Google Chrome 131.0.6778.86 is ready.");
  const pathInput = rowBox.getByRole("textbox", { name: "Google Chrome executable path" });
  await expect(pathInput).toHaveValue("");

  // Typing an invalid path shows inline error alert without crashing.
  await pathInput.fill("C:\\broken\\not-chrome.exe");
  await expect(rowBox.locator("[data-chrome-error]")).toBeVisible();
  await expect(rowBox.locator("[data-chrome-error]")).toContainText(
    /selected Google Chrome executable isn’t valid|not a valid Google Chrome/i,
  );

  // Browse picks a valid Chrome executable via __shardxMockOpenFile and recovers.
  await rowBox.getByRole("button", { name: "Browse", exact: true }).click();
  await expect(pathInput).toHaveValue("C:\\Picked\\Google\\Chrome\\chrome.exe");
  await expect(rowBox.locator("[data-chrome-error]")).toHaveCount(0);
  await expect(rowBox.locator("[data-chrome-ready]")).toHaveText("Google Chrome 131.0.6778.86 is ready.");

  // Save persists custom chrome_path, and Use detected resets back to detected path.
  await saveBtn(page).click();
  await expect(toast(page, "Settings saved")).toBeVisible();
  expect(await storedSetting(page, "browser_engine")).toBe("chrome");
  expect(await storedSetting(page, "chrome_path")).toBe("C:\\Picked\\Google\\Chrome\\chrome.exe");

  await rowBox.getByRole("button", { name: "Use detected", exact: true }).click();
  await expect(pathInput).toHaveValue("");
  await saveBtn(page).click();
  await expect.poll(() => storedSetting(page, "chrome_path")).toBeNull();
});

test("on-demand Download Chromix installs Chromix in pre-cutover build", async ({ page }) => {
  await page.addInitScript(() => {
    Object.assign(window, { __shardxMockChromixInstalled: false, __shardxMockEngineStepMs: 40 });
  });
  await openApp(page, { section: "settings" });
  const rowBox = engineRow(page);
  await rowBox.getByRole("radio", { name: "Chromix", exact: true }).click();

  await expect(rowBox).toContainText("Chromix isn’t downloaded on this computer yet.");
  const btn = rowBox.locator("[data-chromix-download]");
  await expect(btn).toBeVisible();
  await btn.click();

  await expect(rowBox.getByRole("progressbar", { name: "Download Chromix" })).toBeVisible();
  await expect(rowBox).toContainText("Chromix 157.0.8103.78 is installed.", { timeout: 10_000 });
  expect(await callCount(page, "runtime_install_engine")).toBe(1);
});

test("Google Chrome mode shows engine inactivity indicators without clearing saved fingerprint values", async ({ page }) => {
  await openApp(page, { section: "settings" });
  await engineRow(page).getByRole("radio", { name: "Google Chrome", exact: true }).click();
  await saveBtn(page).click();
  await expect(toast(page, "Settings saved")).toBeVisible();

  await tab(page, "Profile defaults").click();
  const profileDefaultsBanner = page.locator("[data-engine-inactive='profile-defaults']");
  await expect(profileDefaultsBanner).toContainText("Some defaults are inactive in Google Chrome mode");
  await expect(profileDefaultsBanner).toContainText(
    "Screen size stays intact for Chromix and ShardX; the other three apply in ShardX.",
  );

  await tab(page, "Helper").click();
  const helperBanner = page.locator("[data-engine-inactive='helper']");
  await expect(helperBanner).toContainText("Inactive in Google Chrome mode");
  await expect(helperBanner).toContainText("Your saved choices stay intact for ShardX.");

  await nav(page, "profiles");
  await row(page, "FB Ads acc-02").locator("[data-cell='name']").click();
  const peek = page.locator("aside[data-peek]");
  await expect(peek.locator("[data-chrome-inactive='peek']")).toContainText(
    "Fingerprint settings are inactive while Google Chrome is the browser engine. Saved values stay intact for Chromix.",
  );
  await expect(peek).toContainText("America/New_York");

  const form = await openEditForm(page, "FB Ads acc-02", "Fingerprint");
  await expect(form.locator("[data-chrome-inactive='fingerprint']")).toContainText("Inactive in Google Chrome mode");
  // Saved fingerprint settings remain intact for the next Chromix start.
  await expect(form.getByRole("combobox", { name: "Timezone" })).toContainText("America/New_York");
});

test("Chromix mode shows ShardX-only banners on Helper and Profile defaults, keeps fingerprints active, and refuses WebRTC block", async ({ page }) => {
  await openApp(page, { section: "settings" });
  await engineRow(page).getByRole("radio", { name: "Chromix", exact: true }).click();
  await saveBtn(page).click();
  await expect(toast(page, "Settings saved")).toBeVisible();

  await tab(page, "Profile defaults").click();
  const profileDefaultsBanner = page.locator("[data-engine-inactive='profile-defaults']");
  await expect(profileDefaultsBanner).toContainText("Some defaults are inactive in Chromix mode");
  await expect(profileDefaultsBanner).toContainText(
    "ShardBrowser camera, profile name in the browser and the “Change IP” shortcut are inactive in Chromix. Your saved choices stay intact for ShardX.",
  );
  await expect(profileDefaultsBanner).not.toContainText("Screen size");

  await tab(page, "Helper").click();
  const helperBanner = page.locator("[data-engine-inactive='helper']");
  await expect(helperBanner).toContainText("Inactive in Chromix mode");
  await expect(helperBanner).toContainText("Your saved choices stay intact for ShardX.");

  await nav(page, "profiles");
  await row(page, "FB Ads acc-02").locator("[data-cell='name']").click();
  const peek = page.locator("aside[data-peek]");
  await expect(peek.locator("[data-chrome-inactive='peek']")).toHaveCount(0);

  const form = await openEditForm(page, "Sandbox", "Fingerprint");
  await expect(form.locator("[data-chrome-inactive='fingerprint']")).toHaveCount(0);
  await form.getByRole("combobox", { name: "WebRTC" }).click();
  await page.getByRole("option", { name: "Block", exact: true }).click();
  await form.getByRole("button", { name: "Save", exact: true }).click();
  await expect(toast(page, "Sandbox saved")).toBeVisible();

  const startRow = async (name: string) => {
    const r = row(page, name);
    await r.hover();
    await r.getByRole("button", { name: "Start", exact: true }).click();
  };

  await startRow("Sandbox");
  await expect(
    toast(page, /Chromix can’t block WebRTC as configured\. Change the WebRTC setting, or switch the browser engine to ShardX in Settings\./),
  ).toBeVisible();

  await nav(page, "settings");
  await tab(page, "General").click();
  await engineRow(page).getByRole("radio", { name: "Google Chrome", exact: true }).click();
  await saveBtn(page).click();
  await expect(toast(page, "Settings saved")).toBeVisible();

  await nav(page, "profiles");
  await startRow("Sandbox");
  await expect(
    toast(page, /Google Chrome can’t block WebRTC as configured\. Change the WebRTC setting, or switch the browser engine to ShardX in Settings\./),
  ).toBeVisible();
});

test("Google Chrome mode refuses missing binary, authenticated proxy, synced profile, and team profile", async ({ page }) => {
  const startRow = async (name: string) => {
    const r = row(page, name);
    await r.hover();
    await r.getByRole("button", { name: "Start", exact: true }).click();
  };

  // 1. Missing Google Chrome executable.
  await page.addInitScript(() => {
    Object.assign(window, { __shardxMockChromePath: null });
  });
  await openApp(page, { section: "settings" });
  await engineRow(page).getByRole("radio", { name: "Google Chrome", exact: true }).click();
  await expect(engineRow(page).locator("[data-chrome-error]")).toContainText("Google Chrome wasn’t found on this computer");
  await saveBtn(page).click();
  await expect(bar(page)).toHaveCount(0);
  await nav(page, "profiles");

  await startRow("Sandbox");
  await expect(toast(page, /Google Chrome wasn’t found on this computer/)).toBeVisible();

  // 2. Valid Chrome, but authenticated proxy ("FB Ads acc-01" uses px-us-1 with username/password).
  await page.addInitScript(() => {
    Object.assign(window, { __shardxMockChromePath: "C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe", __shardxMockSync: "connected" });
  });
  await openApp(page, { section: "settings" });
  await engineRow(page).getByRole("radio", { name: "Google Chrome", exact: true }).click();
  await saveBtn(page).click();
  await expect(bar(page)).toHaveCount(0);
  await nav(page, "profiles");

  await startRow("FB Ads acc-01");
  await expect(toast(page, /Google Chrome can’t use a proxy with a username or password/)).toBeVisible();

  // 3. Synced personal profile (mark "Sandbox" synced, then attempt Start).
  await row(page, "Sandbox").click({ button: "right" });
  await page.getByRole("menu").getByRole("menuitem", { name: "Sync this profile" }).click();
  await expect(row(page, "Sandbox").locator("[data-synced]")).toHaveCount(1);
  await startRow("Sandbox");
  await expect(toast(page, /Google Chrome works only with unsynced personal profiles/)).toBeVisible();

  // 4. Team profile (join ADMIN_INVITE, navigate to Profiles, start "FB Ads 01").
  await joinTeam(page, ADMIN_INVITE);
  await nav(page, "profiles");
  await waitForIdle(page);
  await startRow("FB Ads 01");
  await expect(toast(page, /Google Chrome isn’t available for team profiles/)).toBeVisible();
});
