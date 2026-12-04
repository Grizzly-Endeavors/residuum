import type { Locator, Page } from "@playwright/test";
import { expect, test } from "../support/fixtures";
import { expectPaletteOpen, expectSettingsOpen, expectSetupOpen } from "../support/lazy";

/**
 * The shell: every place from the rail (the drawer on phones) and the phone's
 * bottom bar, the agent accordion, history, the redirects from old URLs, and
 * the hub banner.
 */

/** The rail, opened in its drawer on a phone. */
async function openRail(page: Page, isMobile: boolean): Promise<Locator> {
  if (isMobile) {
    await page
      .getByRole("navigation", { name: "Main" })
      .getByRole("button", { name: "Menu" })
      .click();
    await expect(page.getByRole("dialog", { name: "Agents and places" })).toBeVisible();
  }
  return page.getByRole("navigation", { name: "Places and agents" });
}

/** An agent's name in the rail: a link to its Chat that also opens its places. */
function agentRow(rail: Locator, name: string): Locator {
  return rail.getByRole("link", { name: new RegExp(`^${name}\\b`) });
}

/** The chevron beside an agent's name: it opens and closes the places without navigating. */
function agentChevron(rail: Locator, name: string): Locator {
  return rail.getByRole("button", { name: new RegExp(`^${name} places$`) });
}

/** Open an agent's places in the rail, unless they already are. */
async function expandAgent(rail: Locator, name: string): Promise<void> {
  const chevron = agentChevron(rail, name);
  if ((await chevron.getAttribute("aria-expanded")) !== "true") await chevron.click();
}

/** The rail's page link for `place`: an agent's Chat is its name, the other places are sub-rows. */
function placeLink(rail: Locator, place: { name: string; agent?: string; link: RegExp }): Locator {
  return place.agent !== undefined && place.name === "Chat"
    ? agentRow(rail, place.agent)
    : rail.getByRole("link", { name: place.link });
}

/** Path and query of the page's URL, decoded, so a test can compare them exactly. */
function address(page: Page): string {
  const url = new URL(page.url());
  return decodeURIComponent(`${url.pathname}${url.search}`);
}

interface PlaceCase {
  name: string;
  agent?: string;
  link: RegExp;
  path: string;
  shows: (page: Page) => Locator;
}

const PLACES: readonly PlaceCase[] = [
  {
    name: "Inbox",
    link: /^Inbox/,
    path: "/inbox",
    shows: (page) => page.getByRole("heading", { name: "Inbox", level: 1 }),
  },
  {
    name: "Chat",
    agent: "atlas",
    link: /^Chat$/,
    path: "/agent/atlas",
    shows: (page) => page.getByText("Hi, this is atlas. You are in my conversation, not scout's."),
  },
  {
    name: "Activity",
    agent: "atlas",
    link: /^Activity/,
    path: "/agent/atlas/activity",
    shows: (page) => page.getByRole("heading", { name: /^Running now/ }),
  },
  {
    name: "Schedule",
    agent: "atlas",
    link: /^Schedule$/,
    path: "/agent/atlas/schedule",
    shows: (page) => page.getByText("Pulses", { exact: true }),
  },
  {
    name: "Files",
    agent: "atlas",
    link: /^Files$/,
    path: "/agent/atlas/files",
    shows: (page) => page.getByRole("button", { name: /memory/ }),
  },
  {
    name: "Workbench",
    link: /^Workbench$/,
    path: "/team/workbench",
    shows: (page) => page.getByRole("heading", { name: "Workbench", level: 1 }),
  },
  {
    name: "Shared files",
    link: /^Shared files$/,
    path: "/team/files",
    shows: (page) => page.getByRole("heading", { name: "Shared files", level: 1 }),
  },
  {
    name: "Home",
    link: /^Home/,
    path: "/home",
    shows: (page) => page.getByRole("heading", { name: "Home", level: 1 }),
  },
];

// One test for each place, with its own timeout: opening a place and scanning it runs for seconds on a loaded machine, so all of them in one test overrun it.
test.describe("every place opens from the rail, or the drawer on a phone", () => {
  for (const place of PLACES) {
    test(place.name, async ({ page, isMobile }) => {
      await page.goto("/home");
      await expect(page.getByRole("heading", { name: "Home", level: 1 })).toBeVisible();

      const rail = await openRail(page, isMobile);
      if (place.agent !== undefined) await expandAgent(rail, place.agent);
      await placeLink(rail, place).click();

      await expect.poll(() => address(page), place.name).toBe(place.path);
      await expect(place.shows(page), place.name).toBeVisible();
      await expect(page.getByRole("dialog", { name: "Agents and places" })).toBeHidden();
      // The rail marks the current place with aria-current; an agent's name marks its Chat.
      if (!isMobile) await expect(placeLink(rail, place)).toHaveAttribute("aria-current", "page");
    });
  }
});

test("the drawer opens on the current place, and Esc and Back close it", async ({
  page,
  isMobile,
}) => {
  test.skip(!isMobile, "The drawer is the phone's rail.");
  await page.goto("/agent/atlas/activity");
  const rail = await openRail(page, isMobile);
  await expect(rail.getByRole("link", { name: /^Activity/ })).toBeFocused();

  await page.keyboard.press("Escape");
  await expect(page.getByRole("dialog", { name: "Agents and places" })).toBeHidden();

  await openRail(page, isMobile);
  await page.goBack();
  await expect(page.getByRole("dialog", { name: "Agents and places" })).toBeHidden();
  expect(address(page)).toBe("/agent/atlas/activity");
});

test.describe("the phone's bottom bar", () => {
  test(
    "opens Inbox, Home, Search and Settings",
    { tag: "@critical" },
    async ({ page, isMobile }) => {
      const bar = page.getByRole("navigation", { name: "Main" });
      await page.goto("/agent/atlas");
      if (!isMobile) {
        await expect(bar).toBeHidden();
        return;
      }

      await bar.getByRole("link", { name: /^Inbox/ }).click();
      await expect.poll(() => address(page)).toBe("/inbox");
      await expect(bar.getByRole("link", { name: /^Inbox/ })).toHaveAttribute(
        "aria-current",
        "page",
      );

      await bar.getByRole("link", { name: "Home" }).click();
      await expect.poll(() => address(page)).toBe("/home");

      await bar.getByRole("button", { name: "Search" }).click();
      const palette = await expectPaletteOpen(page);
      await page.keyboard.press("Escape");
      await expect(palette).toBeHidden();

      await bar.getByRole("button", { name: "Settings" }).click();
      await expect.poll(() => address(page)).toBe("/home?settings=_all");
      await expectSettingsOpen(page);
      await page.keyboard.press("Escape");
      await expect.poll(() => address(page)).toBe("/home");
    },
  );
});

test.describe("the agent accordion", () => {
  test("the chevron opens one agent at a time and closes the open one without navigating", async ({
    page,
    isMobile,
  }) => {
    await page.goto("/agent/atlas");
    const rail = await openRail(page, isMobile);

    // The viewed agent starts open, and has no Chat sub-row.
    await expect(agentChevron(rail, "atlas")).toHaveAttribute("aria-expanded", "true");
    await expect(rail.getByRole("link", { name: /^Chat$/ })).toHaveCount(0);
    await expect(rail.getByRole("link", { name: /^Activity/ })).toHaveAttribute(
      "href",
      "/agent/atlas/activity",
    );

    await agentChevron(rail, "scout").click();
    await expect(agentChevron(rail, "scout")).toHaveAttribute("aria-expanded", "true");
    await expect(agentChevron(rail, "atlas")).toHaveAttribute("aria-expanded", "false");
    await expect(rail.getByRole("link", { name: /^Activity/ })).toHaveAttribute(
      "href",
      "/agent/scout/activity",
    );

    await agentChevron(rail, "scout").click();
    await expect(agentChevron(rail, "scout")).toHaveAttribute("aria-expanded", "false");
    await expect(rail.getByRole("link", { name: /^Activity/ })).toBeHidden();

    // Collapsed, the viewed agent keeps its highlight, and the page stays.
    await expect(agentRow(rail, "atlas")).toHaveAttribute("data-viewed");
    expect(address(page)).toBe("/agent/atlas");
  });

  test("an agent's name opens its Chat and its places", async ({ page, isMobile }) => {
    await page.goto("/home");
    const rail = await openRail(page, isMobile);
    await expect(agentChevron(rail, "scout")).toHaveAttribute("aria-expanded", "false");

    await agentRow(rail, "scout").click();
    await expect.poll(() => address(page)).toBe("/agent/scout");
    if (!isMobile) {
      await expect(agentChevron(rail, "scout")).toHaveAttribute("aria-expanded", "true");
      await expect(rail.getByRole("link", { name: /^Activity/ })).toHaveAttribute(
        "href",
        "/agent/scout/activity",
      );
    }
  });

  test("Enter and Space toggle the chevron, and Up and Down move between rows", async ({
    page,
    isMobile,
  }) => {
    await page.goto("/home");
    const rail = await openRail(page, isMobile);
    await agentChevron(rail, "atlas").focus();

    await page.keyboard.press("Enter");
    await expect(agentChevron(rail, "atlas")).toHaveAttribute("aria-expanded", "true");
    await page.keyboard.press(" ");
    await expect(agentChevron(rail, "atlas")).toHaveAttribute("aria-expanded", "false");
    await page.keyboard.press("Enter");
    await expect(agentChevron(rail, "atlas")).toHaveAttribute("aria-expanded", "true");

    // The rows are the links: the name, then its places.
    await agentRow(rail, "atlas").focus();
    await page.keyboard.press("ArrowDown");
    await expect(rail.getByRole("link", { name: /^Activity/ })).toBeFocused();
    await page.keyboard.press("ArrowUp");
    await expect(agentRow(rail, "atlas")).toBeFocused();

    await agentChevron(rail, "atlas").focus();
    await page.keyboard.press("Enter");
    await expect(agentChevron(rail, "atlas")).toHaveAttribute("aria-expanded", "false");
    await agentRow(rail, "atlas").focus();
    await page.keyboard.press("ArrowDown");
    await expect(agentRow(rail, "brittle")).toBeFocused();
    expect(address(page)).toBe("/home");
  });
});

test("Back and Forward move between places", { tag: "@critical" }, async ({ page, isMobile }) => {
  await page.goto("/home");
  let rail = await openRail(page, isMobile);
  await agentRow(rail, "atlas").click();
  await expect.poll(() => address(page)).toBe("/agent/atlas");

  rail = await openRail(page, isMobile);
  await expandAgent(rail, "atlas");
  await rail.getByRole("link", { name: /^Activity/ }).click();
  await expect.poll(() => address(page)).toBe("/agent/atlas/activity");

  await page.goBack();
  await expect.poll(() => address(page)).toBe("/agent/atlas");
  await expect(
    page.getByText("Hi, this is atlas. You are in my conversation, not scout's."),
  ).toBeVisible();
  await page.goBack();
  await expect.poll(() => address(page)).toBe("/home");
  await expect(page.getByRole("heading", { name: "Home", level: 1 })).toBeVisible();
  await page.goForward();
  await expect.poll(() => address(page)).toBe("/agent/atlas");
});

// Old URLs, read with no last-used agent saved: it is the first agent by name, atlas.
const REDIRECTS: readonly (readonly [from: string, to: string])[] = [
  ["/", "/home"],
  ["/team", "/home"],
  ["/agent/atlas/sessions/run-live-research", "/agent/atlas?panel=session:atlas:run-live-research"],
  [
    "/agent/atlas/sessions/run-live-research?workspace",
    "/agent/atlas?panel=session:atlas:run-live-research",
  ],
  ["/agent/atlas/workspace", "/agent/atlas/files"],
  ["/agent/atlas?workspace", "/agent/atlas/files"],
  ["/agent/atlas/scheduled", "/agent/atlas/schedule"],
  ["/agent/atlas/settings", "/agent/atlas?settings=atlas"],
  ["/agent/atlas/settings/providers", "/agent/atlas?settings=atlas/model"],
  ["/agent/atlas/settings/cloud", "/agent/atlas?settings=_all/cloud"],
  ["/team/settings", "/home?settings=_all"],
  ["/team/settings/secrets", "/home?settings=_all/keys"],
  ["/settings/memory", "/agent/atlas?settings=atlas/memory"],
  ["/scheduled", "/agent/atlas/schedule"],
  ["/sessions/run-live-research", "/agent/atlas?panel=session:atlas:run-live-research"],
  ["/workbench", "/team/workbench"],
  ["/workbench/tip-splitter", "/team/workbench/tip-splitter"],
  ["/notification/abc123", "/agent/atlas/files"],
];

// One test for each URL: every one is a full page load, so a single test over all of them spends its timeout on the sum of the loads.
test.describe("old URLs redirect to where they lead now", () => {
  for (const [from, to] of REDIRECTS) {
    test(`${from} leads to ${to}`, async ({ page }) => {
      await page.goto(from);
      await expect.poll(() => address(page), from).toBe(to);
      await expect(page.getByRole("main")).toBeVisible();
    });
  }
});

test("an address the app doesn't have shows Not Found inside the shell, with the way back", async ({
  page,
  isMobile,
}) => {
  await page.goto("/agent/atlas/old-notes");
  await expect(page.getByRole("heading", { name: "Page not found", level: 1 })).toBeVisible();
  await expect(page.getByText("/agent/atlas/old-notes", { exact: true })).toBeVisible();
  expect(address(page)).toBe("/agent/atlas/old-notes");
  await expect(page).toHaveTitle("Page not found · Residuum");
  // The shell's own navigation stays in reach.
  await expect(
    page.getByRole("navigation", { name: isMobile ? "Main" : "Places and agents" }),
  ).toBeVisible();

  await page.getByRole("button", { name: "Go to Home" }).click();
  await expect(page.getByRole("heading", { name: "Home", level: 1 })).toBeVisible();
  expect(address(page)).toBe("/home");
});

test("a redirect replaces the old URL in the history", async ({ page }) => {
  await page.goto("/home");
  await page.goto("/agent/atlas/scheduled");
  await expect.poll(() => address(page)).toBe("/agent/atlas/schedule");
  await page.goBack();
  await expect.poll(() => address(page)).toBe("/home");
});

test(
  "the hub banner shows while the hub can't be reached, and Retry reconnects",
  { tag: "@critical" },
  async ({ page, mock }) => {
    await page.goto("/agent/atlas");
    await expect(page.getByRole("heading", { name: "atlas", level: 1 })).toBeVisible();
    const banner = page.getByRole("status").filter({ hasText: "Can't reach Residuum." });
    await expect(banner).toBeHidden();
    // Manual time holds the socket's own reconnect timer, which would otherwise
    // race the click below once the hub is back, so only Retry can reconnect it.
    await mock.manualTime();

    await mock.post("/api/mock/hub-socket", { data: { online: false } });
    await expect(banner).toBeVisible();

    const retry = banner.getByRole("button", { name: "Retry" });
    await expect(retry).not.toHaveAttribute("aria-busy", "true");
    await mock.post("/api/mock/hub-socket", { data: { online: true } });
    await retry.click();
    await expect(banner).toBeHidden();
  },
);

test("Settings opens on the viewed agent's scope, or All agents, and closes back", async ({
  page,
  isMobile,
}) => {
  await page.goto("/agent/atlas");
  let rail = await openRail(page, isMobile);
  await rail.getByRole("button", { name: "Settings" }).click();
  await expect.poll(() => address(page)).toBe("/agent/atlas?settings=atlas");
  await expectSettingsOpen(page);
  await expect(page.getByRole("dialog", { name: "Agents and places" })).toBeHidden();
  await page.keyboard.press("Escape");
  await expect.poll(() => address(page)).toBe("/agent/atlas");

  rail = await openRail(page, isMobile);
  await rail.getByRole("link", { name: /^Home/ }).click();
  rail = await openRail(page, isMobile);
  await rail.getByRole("button", { name: "Settings" }).click();
  await expect.poll(() => address(page)).toBe("/home?settings=_all");
  await expectSettingsOpen(page);
  await expect(page.getByRole("combobox", { name: "Settings for" })).toHaveValue("_all");
});

test("the help menu opens Recent notifications and the keyboard shortcuts", async ({
  page,
  isMobile,
}) => {
  await page.goto("/home");
  let rail = await openRail(page, isMobile);
  await rail.getByRole("button", { name: "Help" }).click();
  await expect(page.getByRole("menu", { name: "Help" })).toBeVisible();
  await page.getByRole("menuitem", { name: "Recent notifications" }).click();
  const recent = page.getByRole("dialog", { name: "Recent notifications" });
  await expect(recent).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(recent).toBeHidden();

  rail = await openRail(page, isMobile);
  await rail.getByRole("button", { name: "Help" }).click();
  await page.getByRole("menuitem", { name: "Keyboard shortcuts" }).click();
  await expect(page.getByRole("dialog", { name: "Keyboard shortcuts" })).toBeVisible();
});

test("setup mode has no shell, and neither ? nor the palette's keys open anything", async ({
  page,
  mock,
}) => {
  await mock.post("/api/mock/reset", { data: { setup: true } });
  await page.goto("/");
  await expectSetupOpen(page);
  await expect(page.getByRole("navigation", { name: "Places and agents" })).toHaveCount(0);

  await page.locator("body").press("?");
  await page.keyboard.press("ControlOrMeta+k");
  await expect(page.getByRole("dialog", { name: "Keyboard shortcuts" })).toHaveCount(0);
  await expect(page.getByRole("dialog", { name: "Search and commands" })).toHaveCount(0);
});

test.describe("the rail's beside-chat buttons", () => {
  test("open a place beside the agent's Chat", async ({ page, isMobile }) => {
    test.skip(isMobile, "The phone's drawer has no beside-chat buttons; it is covered below.");
    await page.goto("/home");
    const rail = await openRail(page, isMobile);
    await expandAgent(rail, "atlas");

    for (const [label, kind] of [
      ["Activity", "activity"],
      ["Schedule", "schedule"],
      ["Files", "files"],
    ] as const) {
      await rail.getByRole("button", { name: `Open ${label} beside chat` }).click();
      await expect.poll(() => address(page)).toBe(`/agent/atlas?panel=${kind}:atlas`);
      await expect(page.getByRole("complementary", { name: label })).toBeVisible();
      await expect(rail.getByRole("link", { name: new RegExp(`^${label}`) })).toHaveAttribute(
        "aria-current",
        "page",
      );
    }
  });

  test("are absent from the phone's drawer", async ({ page, isMobile }) => {
    test.skip(!isMobile, "The drawer is the phone's rail.");
    await page.goto("/home");
    const rail = await openRail(page, isMobile);
    await expandAgent(rail, "atlas");
    await expect(rail.getByRole("link", { name: /^Activity/ })).toBeVisible();
    await expect(rail.getByRole("button", { name: /beside chat$/ })).toHaveCount(0);
  });
});

test("a tall place scrolls inside its pane without growing the document", async ({
  page,
  isMobile,
}) => {
  test.skip(isMobile, "Desktop shell layout.");
  await page.setViewportSize({ width: 1280, height: 450 });
  await page.goto("/agent/scout/activity");
  await expect(page.getByRole("region", { name: /^Finished/ })).toBeVisible();

  const metrics = await page.evaluate(() => {
    const scroller = document.querySelector<HTMLElement>(".activity-scroll");
    return {
      docScrollHeight: document.documentElement.scrollHeight,
      viewportHeight: window.innerHeight,
      scrollY: window.scrollY,
      paneScrollHeight: scroller?.scrollHeight ?? 0,
      paneClientHeight: scroller?.clientHeight ?? 0,
    };
  });

  expect(metrics.paneScrollHeight).toBeGreaterThan(metrics.paneClientHeight);
  expect(metrics.docScrollHeight).toBeLessThanOrEqual(metrics.viewportHeight);
  expect(metrics.scrollY).toBe(0);
});
