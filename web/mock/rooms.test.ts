import { afterEach, beforeEach, describe, expect, it } from "vitest";
import type { RoomCandidatesResponse } from "../src/lib/generated/RoomCandidatesResponse";
import type { RoomDetail } from "../src/lib/generated/RoomDetail";
import type { RoomDetailResponse } from "../src/lib/generated/RoomDetailResponse";
import type { RoomListResponse } from "../src/lib/generated/RoomListResponse";
import { roomsRoutes } from "./rooms";
import { startRouteHarness, type RouteHarness } from "./test-support";

describe("mock room routes", () => {
  let harness: RouteHarness;

  beforeEach(async () => {
    harness = await startRouteHarness(roomsRoutes);
  });

  afterEach(async () => {
    await harness.close();
  });

  it("includes minutes_markdown on GET /api/hub/rooms/{id} before and after capture", async () => {
    const createRes = await fetch(`${harness.baseUrl}/api/hub/rooms`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ name: "Mock Check", seat_ids: ["agent:atlas"] }),
    });
    expect(createRes.status).toBe(201);
    const created = (await createRes.json()) as RoomDetailResponse;
    const id = created.room.id;

    const getBefore = await fetch(`${harness.baseUrl}/api/hub/rooms/${id}`);
    expect(getBefore.status).toBe(200);
    const before = (await getBefore.json()) as RoomDetailResponse;
    expect(before.minutes_markdown).toBeNull();

    const postRes = await fetch(`${harness.baseUrl}/api/hub/rooms/${id}/messages`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ content: "Hello team" }),
    });
    expect(postRes.status).toBe(202);

    const capRes = await fetch(`${harness.baseUrl}/api/hub/rooms/${id}/capture-notes`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ mode: "new" }),
    });
    expect(capRes.status).toBe(200);

    const getAfter = await fetch(`${harness.baseUrl}/api/hub/rooms/${id}`);
    expect(getAfter.status).toBe(200);
    const after = (await getAfter.json()) as RoomDetailResponse;
    expect(typeof after.minutes_markdown).toBe("string");
    expect(after.minutes_markdown).toContain("Mock Check");
  });

  it("keeps `pinned` from create, and flips it through PATCH", async () => {
    const createRes = await fetch(`${harness.baseUrl}/api/hub/rooms`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ name: "Pinned Standup", seat_ids: ["agent:atlas"], pinned: true }),
    });
    expect(createRes.status).toBe(201);
    const created = (await createRes.json()) as RoomDetailResponse;
    expect(created.room.pinned).toBe(true);
    const id = created.room.id;

    const list = (await (
      await fetch(`${harness.baseUrl}/api/hub/rooms`)
    ).json()) as RoomListResponse;
    expect(list.rooms.find((room) => room.id === id)?.pinned).toBe(true);

    const unpinRes = await fetch(`${harness.baseUrl}/api/hub/rooms/${id}`, {
      method: "PATCH",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ pinned: false }),
    });
    expect(unpinRes.status).toBe(200);
    expect(((await unpinRes.json()) as RoomDetail).pinned).toBe(false);

    const pinnedAgain = await fetch(`${harness.baseUrl}/api/hub/rooms/${id}`, {
      method: "PATCH",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ pinned: true }),
    });
    expect(((await pinnedAgain.json()) as RoomDetail).pinned).toBe(true);
  });

  it("defaults `pinned` to false when a create doesn't say", async () => {
    const createRes = await fetch(`${harness.baseUrl}/api/hub/rooms`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ name: "Loose Room", seat_ids: ["agent:atlas"] }),
    });
    const created = (await createRes.json()) as RoomDetailResponse;
    expect(created.room.pinned).toBe(false);
  });

  it("offers sibling and external A2A candidates beside the local agents", async () => {
    const res = await fetch(`${harness.baseUrl}/api/hub/rooms/candidates`);
    expect(res.status).toBe(200);
    const { candidates } = (await res.json()) as RoomCandidatesResponse;
    const local = candidates.filter((candidate) => candidate.kind === "local");
    const siblings = candidates.filter((candidate) => candidate.kind === "sibling_a2a");
    const external = candidates.filter((candidate) => candidate.kind === "external_a2a");
    expect(local.length).toBeGreaterThan(0);
    expect(siblings.length).toBeGreaterThan(0);
    expect(external.length).toBeGreaterThan(0);
    for (const sibling of siblings) {
      expect(sibling.seat_id).toMatch(/^a2a:[a-z0-9-]+\/[a-z0-9-]+$/);
      expect(sibling.instance).toBe(sibling.seat_id.slice("a2a:".length).split("/")[0]);
    }
    for (const candidate of external) {
      expect(candidate.seat_id).toMatch(/^a2a:[a-z0-9-]+$/);
      expect(candidate.instance).toBeUndefined();
    }
    // Both an online and an offline remote seat, so the pickers show each state.
    expect(new Set([...siblings, ...external].map((candidate) => candidate.online))).toEqual(
      new Set([true, false]),
    );
  });

  it("seats sibling and external A2A candidates with their kind and instance", async () => {
    const chosen = (await (
      await fetch(`${harness.baseUrl}/api/hub/rooms/candidates`)
    ).json()) as RoomCandidatesResponse;
    const sibling = chosen.candidates.find((candidate) => candidate.kind === "sibling_a2a");
    const external = chosen.candidates.find((candidate) => candidate.kind === "external_a2a");
    if (sibling === undefined || external === undefined) throw new Error("no A2A candidates");

    const createRes = await fetch(`${harness.baseUrl}/api/hub/rooms`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        name: "Cross-hub Sync",
        seat_ids: ["agent:atlas", sibling.seat_id, external.seat_id],
      }),
    });
    expect(createRes.status).toBe(201);
    const created = (await createRes.json()) as RoomDetailResponse;
    const byId = new Map(created.room.roster.map((seat) => [seat.seat_id, seat]));
    expect(byId.get(sibling.seat_id)).toMatchObject({
      kind: "sibling_a2a",
      instance: sibling.instance,
      display_name: sibling.display_name,
    });
    expect(byId.get(external.seat_id)).toMatchObject({
      kind: "external_a2a",
      display_name: external.display_name,
    });
    expect(byId.get(external.seat_id)?.instance).toBeUndefined();
  });
});
