import { describe, expect, it } from "vitest";
import {
  entryAfterPush,
  entryAfterReplace,
  overlayEntryAfter,
  panelAddress,
  readEntry,
  sameEntry,
  stepsToClose,
  withoutOverlay,
} from "./history-entry";
import { HOME, INBOX, locationAt, type AppLocation, type MailFolder } from "./routes";

const plain = locationAt({ kind: "chat", agent: "scout" });
const withSettings: AppLocation = {
  ...plain,
  settings: { scope: "scout", section: "model" },
};
const withPanel: AppLocation = { ...plain, panel: { kind: "size" } };
const withBoth: AppLocation = { ...withPanel, settings: { scope: "scout", section: null } };

describe("reading an entry's state", () => {
  it("reads what the router wrote", () => {
    expect(readEntry({ idx: 3, settings: 2, panel: 1, overlay: "overlay-1" })).toEqual({
      idx: 3,
      settings: 2,
      panel: 1,
      overlay: "overlay-1",
    });
  });

  it("doesn't know state it didn't write", () => {
    expect(readEntry(null)).toBeNull();
    expect(readEntry(undefined)).toBeNull();
    expect(readEntry("x")).toBeNull();
    expect(readEntry({})).toBeNull();
    expect(readEntry({ idx: "3" })).toBeNull();
  });

  it("ignores marks of the wrong type", () => {
    expect(readEntry({ idx: 1, settings: "x", panel: null, overlay: 3 })).toEqual({ idx: 1 });
  });
});

describe("marks on a push", () => {
  it("counts every push one past the entry before it", () => {
    expect(entryAfterPush({ idx: 4 }, plain, HOME_LOCATION).idx).toBe(5);
  });

  it("marks the modal's opener when the push opens it", () => {
    expect(entryAfterPush({ idx: 2 }, plain, withSettings)).toEqual({ idx: 3, settings: 3 });
  });

  it("keeps the opener when the modal was already open and this page pushed its entry", () => {
    expect(entryAfterPush({ idx: 3, settings: 3 }, withSettings, withSettings)).toEqual({
      idx: 4,
      settings: 3,
    });
  });

  it("has no opener when the modal was already open from a link", () => {
    expect(entryAfterPush({ idx: 0 }, withSettings, withSettings)).toEqual({ idx: 1 });
  });

  it("marks the panel and the modal separately", () => {
    expect(entryAfterPush({ idx: 1, panel: 1 }, withPanel, withBoth)).toEqual({
      idx: 2,
      panel: 1,
      settings: 2,
    });
  });

  it("marks the section's opener when the push opens one from the phone's list", () => {
    const list: AppLocation = { ...plain, settings: { scope: "scout", section: null } };
    expect(entryAfterPush({ idx: 1, settings: 1 }, list, withSettings)).toEqual({
      idx: 2,
      settings: 1,
      section: 2,
    });
    expect(
      entryAfterReplace({ idx: 2, settings: 1, section: 2 }, withSettings, withSettings),
    ).toEqual({ idx: 2, settings: 1, section: 2 });
    expect(entryAfterReplace({ idx: 2, settings: 1, section: 2 }, withSettings, list)).toEqual({
      idx: 2,
      settings: 1,
    });
  });

  it("carries no mark for what the new location doesn't have", () => {
    expect(entryAfterPush({ idx: 3, settings: 3, panel: 2 }, withBoth, plain)).toEqual({ idx: 4 });
  });
});

describe("marks when the place changes", () => {
  const files = { ...withSettings, place: { kind: "files", agent: "scout" } } as AppLocation;

  it("has none on a push that opens the modal along with another place", () => {
    expect(entryAfterPush({ idx: 2 }, plain, files)).toEqual({ idx: 3 });
    expect(entryAfterPush({ idx: 2 }, withPanel, { ...files, panel: { kind: "size" } })).toEqual({
      idx: 3,
    });
  });

  it("drops them on a push to another place", () => {
    expect(entryAfterPush({ idx: 3, settings: 3 }, withSettings, files)).toEqual({ idx: 4 });
  });

  it("drops them on a replace to another place", () => {
    expect(entryAfterReplace({ idx: 3, settings: 3 }, withSettings, files)).toEqual({ idx: 3 });
  });
});

describe("the panel a panel replaced", () => {
  const session: AppLocation = {
    ...plain,
    panel: { kind: "session", agent: "scout", runId: "r1" },
  };
  const activity: AppLocation = { ...plain, panel: { kind: "activity", agent: "scout" } };
  const filesActivity = { ...activity, place: { kind: "files", agent: "scout" } } as AppLocation;

  it("is the address of the panel a push replaced, on the same place", () => {
    expect(entryAfterPush({ idx: 1, panel: 1 }, activity, session)).toEqual({
      idx: 2,
      panel: 1,
      backUrl: panelAddress(activity),
    });
  });

  it("is none when the push opened a panel from no panel", () => {
    expect(entryAfterPush({ idx: 1 }, plain, session)).toEqual({ idx: 2, panel: 2 });
  });

  it("is none when the push keeps the panel and opens the modal", () => {
    const modal: AppLocation = { ...activity, settings: { scope: "scout", section: null } };
    expect(entryAfterPush({ idx: 2, panel: 2 }, activity, modal)).toEqual({
      idx: 3,
      panel: 2,
      settings: 3,
    });
  });

  it("is kept by a replace that changes the panel on the same place", () => {
    expect(entryAfterReplace({ idx: 2, panel: 2, backUrl: "/a" }, session, activity)).toEqual({
      idx: 2,
      panel: 2,
      backUrl: "/a",
    });
  });

  it("is dropped by a replace that closes the panel or changes the place", () => {
    expect(entryAfterReplace({ idx: 2, panel: 2, backUrl: "/a" }, session, plain)).toEqual({
      idx: 2,
    });
    expect(entryAfterReplace({ idx: 2, panel: 2, backUrl: "/a" }, session, filesActivity)).toEqual({
      idx: 2,
    });
  });

  it("is read back as a string and ignored when it is another type", () => {
    expect(readEntry({ idx: 2, backUrl: "/a" })).toEqual({ idx: 2, backUrl: "/a" });
    expect(readEntry({ idx: 2, backUrl: 3 })).toEqual({ idx: 2 });
  });
});

describe("marks on a replace", () => {
  it("keeps the opener of what stays open", () => {
    expect(entryAfterReplace({ idx: 3, settings: 3 }, withSettings, withSettings)).toEqual({
      idx: 3,
      settings: 3,
    });
  });

  it("drops the opener of what was closed", () => {
    expect(entryAfterReplace({ idx: 3, settings: 3 }, withSettings, plain)).toEqual({ idx: 3 });
  });

  it("gives what a replace opens no opener, since this page didn't push an entry for it", () => {
    expect(entryAfterReplace({ idx: 3 }, plain, withSettings)).toEqual({ idx: 3 });
  });

  it("keeps the overlay mark", () => {
    expect(entryAfterReplace({ idx: 3, overlay: "overlay-1" }, plain, plain)).toEqual({
      idx: 3,
      overlay: "overlay-1",
    });
  });
});

describe("the open inbox thread's mark", () => {
  const list = locationAt(INBOX);
  const opened = (id: string, folder: MailFolder = "inbox"): AppLocation =>
    locationAt({ ...INBOX, folder, thread: `atlas/user/${id}` });
  const composing = (to: string[] = []): AppLocation => locationAt({ ...INBOX, compose: { to } });

  it("is read back like the others", () => {
    expect(readEntry({ idx: 2, item: 2 })).toEqual({ idx: 2, item: 2 });
  });

  it("is set by the push that opens a thread", () => {
    expect(entryAfterPush({ idx: 1 }, list, opened("a"))).toEqual({ idx: 2, item: 2 });
  });

  it("is set by the push that opens a New message, and it counts as the same open item as a thread", () => {
    expect(entryAfterPush({ idx: 1 }, list, composing(["atlas"]))).toEqual({ idx: 2, item: 2 });
    expect(entryAfterPush({ idx: 2, item: 2 }, opened("a"), composing())).toEqual({
      idx: 3,
      item: 2,
    });
    expect(entryAfterPush({ idx: 2, item: 2 }, composing(), opened("a"))).toEqual({
      idx: 3,
      item: 2,
    });
  });

  it("stays with the entry that opened the first thread while others are switched to", () => {
    expect(entryAfterPush({ idx: 2, item: 2 }, opened("a"), opened("b"))).toEqual({
      idx: 3,
      item: 2,
    });
    expect(entryAfterReplace({ idx: 2, item: 2 }, opened("a"), opened("b"))).toEqual({
      idx: 2,
      item: 2,
    });
    expect(entryAfterReplace({ idx: 2, item: 2 }, opened("a"), composing())).toEqual({
      idx: 2,
      item: 2,
    });
  });

  it("takes another agent filter for another list", () => {
    const filtered = (id: string): AppLocation =>
      locationAt({ ...INBOX, agent: "scout", thread: `atlas/user/${id}` });
    expect(
      entryAfterPush({ idx: 1 }, locationAt({ ...INBOX, agent: "scout" }), filtered("a")),
    ).toEqual({ idx: 2, item: 2 });
    expect(entryAfterPush({ idx: 1 }, list, filtered("a"))).toEqual({ idx: 2 });
  });

  it("isn't set when the thread opens with another list, or appears by replace", () => {
    expect(entryAfterPush({ idx: 1 }, list, opened("a", "archived"))).toEqual({ idx: 2 });
    expect(entryAfterPush({ idx: 1 }, list, opened("a", "sent"))).toEqual({ idx: 2 });
    expect(entryAfterReplace({ idx: 1 }, list, opened("a"))).toEqual({ idx: 1 });
    expect(entryAfterReplace({ idx: 2, item: 2 }, opened("a"), opened("a", "archived"))).toEqual({
      idx: 2,
    });
  });

  it("keeps the room list item mark when opening a room from either active or archived tab", () => {
    const activeList = locationAt({ kind: "rooms", room: null, tab: "active" });
    const archivedList = locationAt({ kind: "rooms", room: null, tab: "archived" });
    const openedRoom = locationAt({
      kind: "rooms",
      room: "room_01jcv8k9m2p4q7",
      tab: "active",
    });

    expect(entryAfterPush({ idx: 1 }, activeList, openedRoom)).toEqual({ idx: 2, item: 2 });
    expect(entryAfterPush({ idx: 1 }, archivedList, openedRoom)).toEqual({ idx: 2, item: 2 });
  });

  it("counts when entries are compared", () => {
    expect(sameEntry({ idx: 1, item: 1 }, { idx: 1 })).toBe(false);
  });
});

describe("overlay entries", () => {
  it("is the next entry, with the marks below it and its own", () => {
    expect(overlayEntryAfter({ idx: 3, settings: 3 }, "overlay-2")).toEqual({
      idx: 4,
      settings: 3,
      overlay: "overlay-2",
    });
  });

  it("drops the mark when the overlay is gone", () => {
    expect(withoutOverlay({ idx: 4, settings: 3, overlay: "overlay-2" })).toEqual({
      idx: 4,
      settings: 3,
    });
  });

  it("compares entries by every mark", () => {
    expect(sameEntry({ idx: 1, panel: 1 }, { idx: 1, panel: 1 })).toBe(true);
    expect(sameEntry({ idx: 1, panel: 1 }, { idx: 1 })).toBe(false);
    expect(sameEntry({ idx: 1, overlay: "a" }, { idx: 1 })).toBe(false);
    expect(sameEntry(null, { idx: 1 })).toBe(false);
  });
});

describe("closing", () => {
  it("goes back to before the opener", () => {
    expect(stepsToClose({ idx: 3 }, 3)).toBe(1);
    expect(stepsToClose({ idx: 5 }, 3)).toBe(3);
  });

  it("replaces when this page didn't push the opener", () => {
    expect(stepsToClose({ idx: 5 }, undefined)).toBeNull();
  });
});

const HOME_LOCATION = locationAt(HOME);
