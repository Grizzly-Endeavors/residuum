import { afterEach, beforeEach, describe, expect, it } from "vitest";
import type { RoomDetailResponse } from "../src/lib/generated/RoomDetailResponse";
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
});
