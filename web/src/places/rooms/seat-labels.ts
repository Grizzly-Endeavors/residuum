// How a room seat is named and badged across the rooms UI (PR 3).
//
// A seat id is `agent:<name>` for a local agent, `a2a:<instance>/<agent>` for
// an agent on a sibling hub, or `a2a:<name>` for an external A2A partner. The
// hub's mention parser matches a seat by display name, leaf slug, or full slug
// (`crates/rooms/src/mentions.rs`); these produce the same two slugs so what
// the composer inserts is what the hub resolves.

import type { BadgeTone } from "../../lib/ui/types";
import type { RoomSeatKind } from "../../lib/hub-types";

/** What a seat's kind badge says, or null for a local seat, which wears none. */
export interface SeatBadge {
  label: string;
  tone: BadgeTone;
}

/** `agent:scout` → `scout`; `a2a:ops/planner` → `planner`. */
export function leafSlugOf(seatId: string): string {
  return fullSlugOf(seatId).split("/").pop() ?? "";
}

/** The slug without its `agent:` / `a2a:` scheme: `ops/planner` stays whole. */
export function fullSlugOf(seatId: string): string {
  return seatId.replace(/^(?:agent:|a2a:)/, "");
}

/** The sibling hub an `a2a:<instance>/<agent>` seat lives on, if its id says. */
export function siblingInstanceOf(seatId: string): string | null {
  const slug = fullSlugOf(seatId);
  const slash = slug.indexOf("/");
  return slash <= 0 ? null : slug.slice(0, slash);
}

/**
 * The mention token for a seat: its leaf slug, unless two seats on the roster
 * share one, in which case the full slug keeps `@name` unambiguous.
 */
export function mentionTokenOf(seatId: string, roster: readonly string[]): string {
  const leaf = leafSlugOf(seatId);
  const shared = roster.some(
    (other) => other !== seatId && leafSlugOf(other).toLowerCase() === leaf.toLowerCase(),
  );
  return shared ? fullSlugOf(seatId) : leaf;
}

export function seatBadge(
  kind: RoomSeatKind,
  instance: string | null | undefined,
): SeatBadge | null {
  switch (kind) {
    case "external_a2a":
      return { label: "EXT A2A", tone: "danger" };
    case "sibling_a2a":
      return { label: instance?.trim() || "sibling", tone: "accent" };
    case "local":
      return null;
  }
}
