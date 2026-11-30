import { expectNoAxeViolations } from "../support/axe";
import { expect, test } from "../support/fixtures";
import { expectPaletteOpen, expectSetupOpen } from "../support/lazy";

const OVERLAY = "[data-overlay-host]";

test.describe("top-level places", () => {
  test("Home", async ({ page }) => {
    await page.goto("/home");
    await expect(page.getByRole("heading", { name: "Home", level: 1 })).toBeVisible();
    await expectNoAxeViolations(page);
  });

  test("Chat", async ({ page }) => {
    await page.goto("/agent/atlas");
    await expect(page.getByRole("heading", { name: "atlas", level: 1 })).toBeVisible();
    await expect(
      page.getByText("Hi, this is atlas. You are in my conversation, not scout's."),
    ).toBeVisible();
    await expectNoAxeViolations(page);
  });

  test("Activity", async ({ page }) => {
    await page.goto("/agent/atlas/activity");
    await expect(page.getByRole("heading", { name: /^Running now/ })).toBeVisible();
    await expectNoAxeViolations(page);
  });

  test("Inbox", async ({ page }) => {
    await page.goto("/inbox");
    await expect(page.getByRole("heading", { name: "Inbox", level: 1 })).toBeVisible();
    await expect(
      page
        .getByRole("region", { name: "Conversations", exact: true })
        .getByRole("listitem")
        .first(),
    ).toBeVisible();
    await expectNoAxeViolations(page);
  });

  test("Schedule", async ({ page }) => {
    await page.goto("/agent/atlas/schedule");
    await expect(page.getByRole("region", { name: "Pulses" })).toBeVisible();
    await expectNoAxeViolations(page);
  });

  test("Agent files", async ({ page }) => {
    await page.goto("/agent/atlas/files");
    await expect(page.getByRole("list", { name: "Files" })).toBeVisible();
    await expectNoAxeViolations(page);
  });

  test("Shared files", async ({ page }) => {
    await page.goto("/team/files");
    await expect(page.getByRole("heading", { name: "Shared files", level: 1 })).toBeVisible();
    await expectNoAxeViolations(page);
  });

  test("Workbench", async ({ page }) => {
    await page.goto("/team/workbench");
    await expect(page.getByRole("heading", { name: "Workbench", level: 1 })).toBeVisible();
    await expectNoAxeViolations(page);
  });
});

test.describe("setup wizard and overlays", () => {
  test("Setup wizard", async ({ page, mock }) => {
    await mock.post("/api/mock/reset", { data: { setup: true } });
    await page.goto("/");
    await expectSetupOpen(page);
    await expectNoAxeViolations(page);
  });

  test("Command palette", async ({ page, isMobile }) => {
    await page.goto("/home");
    await expect(page.getByRole("heading", { name: "Home", level: 1 })).toBeVisible();
    if (isMobile) {
      await page
        .getByRole("navigation", { name: "Main" })
        .getByRole("button", { name: "Search" })
        .click();
    } else {
      await page.keyboard.press("ControlOrMeta+k");
    }
    await expectPaletteOpen(page);
    await expectNoAxeViolations(page, { within: OVERLAY });
  });

  test("Settings modal — all agents overview", async ({ page }) => {
    await page.goto("/home?settings=_all");
    await expect(page.getByRole("navigation", { name: "Settings sections" })).toBeVisible();
    await expectNoAxeViolations(page, { within: OVERLAY });
  });

  for (const [label, section] of [
    ["Model", "atlas/model"],
    ["Runtime", "atlas/runtime"],
    ["Connections", "atlas/connections"],
    ["Tools & skills", "atlas/tools"],
  ] as const) {
    test(`Settings modal — ${label}`, async ({ page }) => {
      await page.goto(`/agent/atlas?settings=${section}`);
      await expect(
        page.getByRole("dialog", { name: "Settings" }).getByRole("heading", { level: 2 }).first(),
      ).toBeVisible();
      await expectNoAxeViolations(page, { within: OVERLAY });
    });
  }
});
